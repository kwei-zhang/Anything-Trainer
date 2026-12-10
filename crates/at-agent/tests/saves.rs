//! The save-file tools and engine-aware scans against a pretend RPG Maker
//! game: find a save, see what changed, edit it with a backup, and save
//! the edit and a find-again value as cheats.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_agent::llm::BoxFuture;
use at_agent::tools::{Emitter, SaveAccess, specs_for};
use at_agent::{Ask, Cancel, GameAccess, GameInfo, Reply, Tools, UserPort};
use at_core::memory::{FakeMemory, MemorySource, Module};
use at_core::profile::{Implementation, Profile, ProfileGame, ProfileStore};
use at_core::saves::locate::{Places, Root};
use at_core::saves::{Save, Scalar};
use at_core::scanner::Encoding;
use at_mem::Writer;
use serde_json::{Value, json};

const HEAP: u64 = 0x2000_0000;

struct ScriptGame {
    mem: FakeMemory,
    saves: SaveAccess,
}

impl GameAccess for ScriptGame {
    fn info(&self) -> GameInfo {
        GameInfo {
            name: "Hero Quest".into(),
            exe: "Game.exe".into(),
            arch: "x64".into(),
            engine: "Godot".into(),
            verdict: "Allowed".into(),
        }
    }
    fn memory(&self) -> &dyn MemorySource {
        &self.mem
    }
    fn modules(&self) -> Result<Vec<Module>, String> {
        Ok(Vec::new())
    }
    fn apply_patch(&self, _: u64, _: &[u8], _: &str) -> Result<u32, String> {
        Err("no patches here".into())
    }
    fn revert_patch(&self, _: u32) -> Result<(), String> {
        Ok(())
    }
    fn find_writers(
        &self,
        _: u64,
        _: usize,
        _: Duration,
        _: &AtomicBool,
    ) -> Result<Vec<Writer>, String> {
        Ok(Vec::new())
    }
    fn saves(&self) -> Option<SaveAccess> {
        Some(self.saves.clone())
    }
}

struct Player {
    asked: Mutex<Vec<String>>,
}

impl UserPort for Player {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply> {
        Box::pin(async move {
            let reply = match &ask {
                Ask::SaveCheat { .. } | Ask::Consent { .. } => Reply::Yes,
                _ => Reply::Done,
            };
            self.asked.lock().unwrap().push(format!("{ask:?}"));
            reply
        })
    }
}

/// An RPG Maker MV save, as the game writes it.
fn mv_save(gold: i64) -> String {
    let json = format!(
        r#"{{"party":{{"_gold":{gold},"_steps":120}},"actors":{{"_data":[null,{{"_name":"Harold","_level":3}}]}}}}"#
    );
    at_core::saves::rpg_maker_mv(&json)
}

#[tokio::test]
async fn save_tools_find_change_and_save_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let game_dir = tmp.path().join("Hero Quest");
    let save_dir = game_dir.join("www").join("save");
    std::fs::create_dir_all(&save_dir).unwrap();
    let file = save_dir.join("file1.rpgsave");
    std::fs::write(&file, mv_save(500)).unwrap();

    // A Godot-style int 500 in memory, and an untagged 500.
    let mem = FakeMemory::new();
    let mut heap = vec![0u8; 0x1000];
    heap[0x100..0x104].copy_from_slice(&2u32.to_le_bytes());
    heap[0x108..0x110].copy_from_slice(&500i64.to_le_bytes());
    heap[0x200..0x208].copy_from_slice(&500i64.to_le_bytes());
    mem.add_region(HEAP, heap, true, false);

    let game = Arc::new(ScriptGame {
        mem,
        saves: SaveAccess {
            places: Places {
                game_dir: game_dir.clone(),
                names: vec!["Hero Quest".into()],
                ..Places::default()
            },
            backups: tmp.path().join("backups"),
        },
    });
    let player = Arc::new(Player {
        asked: Mutex::new(Vec::new()),
    });
    let store_dir = tmp.path().join("profiles");
    let profile = Profile::new(
        ProfileGame {
            name: "Hero Quest".into(),
            steam_app_id: None,
            exe: "Game.exe".into(),
            exe_size: None,
            engine: Some("Godot".into()),
        },
        None,
    );
    let emit: Emitter = Arc::new(|_| {});
    let tools = Tools::new(
        game.clone(),
        player.clone(),
        ProfileStore::new(&store_dir),
        profile,
        emit,
    );
    let cancel = Cancel::default();
    let call = |name: &'static str, input: Value| {
        let tools = &tools;
        let cancel = &cancel;
        async move {
            let out = tools.call(name, &input, cancel).await;
            assert!(!out.is_error, "{name}: {}", out.content);
            out.content
        }
    };

    let found = call("find_saves", json!({})).await;
    assert!(
        found.contains("1. [game folder] www/save/file1.rpgsave"),
        "{found}"
    );

    let read = call("read_save", json!({"file": "1", "query": "gold"})).await;
    assert!(read.contains("RPG Maker MV save"), "{read}");
    assert!(read.contains("party._gold = 500 (int)"), "{read}");
    assert!(!read.contains("_steps"), "{read}");

    // The player spends gold and saves.
    std::fs::write(&file, mv_save(450)).unwrap();
    let changed = call("save_changes", json!({"file": "1"})).await;
    assert!(changed.contains("party._gold: 500 → 450"), "{changed}");

    let edited = call(
        "edit_save",
        json!({"file": "1", "changes": [{"path": "party._gold", "value": "99999"}]}),
    )
    .await;
    assert!(edited.contains("backup"), "{edited}");
    let gold = |f: &std::path::Path| {
        Save::open(&std::fs::read(f).unwrap())
            .unwrap()
            .leaf("party._gold")
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(gold(&file), Scalar::Int(99999));
    assert!(
        player.asked.lock().unwrap()[0].contains("save file"),
        "save edits ask once"
    );

    call("restore_save", json!({"file": "1"})).await;
    assert_eq!(gold(&file), Scalar::Int(450));

    call(
        "save_save_edit",
        json!({"name": "99999 Gold", "file": file.to_string_lossy(),
               "changes": [{"path": "party._gold", "value": "99999"}]}),
    )
    .await;
    let p = tools.profile();
    match &p.cheats[0].implementation {
        Implementation::SaveEdit {
            root, dir, pattern, ..
        } => {
            assert_eq!(*root, Root::Game);
            assert_eq!(dir, "www/save");
            assert_eq!(pattern, "file*.rpgsave");
        }
        other => panic!("{other:?}"),
    }

    // Engine-aware scans find only the tagged value.
    let scan = call(
        "scan_start",
        json!({"value_type": "i64", "kind": "exact", "value": "500", "encoding": "godot_variant"}),
    )
    .await;
    assert!(scan.starts_with("1 result"), "{scan}");
    call(
        "save_find_value",
        json!({"name": "Infinite Gold", "value_type": "i64", "encoding": "godot_variant",
               "ask": "your gold", "value": "9999", "address": "0x20000108"}),
    )
    .await;
    let p = tools.profile();
    let cheat = &p.cheats[1];
    assert!(matches!(
        cheat.implementation,
        Implementation::FindValue {
            encoding: Encoding::GodotVariant,
            ..
        }
    ));
    assert_eq!(tools.found_values().get(&cheat.id), Some(&0x2000_0108));

    // Files outside the save folders are refused.
    let out = tools
        .call("read_save", &json!({"file": "/etc/hosts"}), &cancel)
        .await;
    assert!(out.is_error, "{}", out.content);
    let out = tools
        .call(
            "save_find_value",
            &json!({"name": "x", "value_type": "i64", "encoding": "godot_variant", "ask": "x", "address": "0x20000200"}),
            &cancel,
        )
        .await;
    assert!(out.content.contains("doesn't hold"), "{}", out.content);
}

#[test]
fn every_game_gets_the_save_tools() {
    let info = GameInfo {
        name: "x".into(),
        exe: "x.exe".into(),
        arch: "x64".into(),
        engine: "GameMaker".into(),
        verdict: "Allowed".into(),
    };
    let names: Vec<&str> = specs_for(&info).iter().map(|s| s.name).collect();
    for t in [
        "find_saves",
        "read_save",
        "edit_save",
        "save_save_edit",
        "save_find_value",
    ] {
        assert!(names.contains(&t), "{t}");
    }
}
