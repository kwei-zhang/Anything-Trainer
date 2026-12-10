//! The Unity tools against a pretend Mono game: search, read, patch a
//! method and save cheats that find their fields and methods by name.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_agent::llm::BoxFuture;
use at_agent::tools::{Emitter, specs_for};
use at_agent::{Ask, Cancel, GameAccess, GameInfo, Reply, Tools, UserPort};
use at_core::memory::{MemorySource, Module};
use at_core::patch::Journal;
use at_core::profile::{
    Engines, FieldRoot, Implementation, Profile, ProfileGame, ProfileStore, Resolved,
};
use at_core::unity::batch::Executor;
use at_core::unity::fake::{FakeClass, FakeField, FakeMethod, FakeRuntime, static_data};
use at_core::unity::{Backend, Runtime};
use at_mem::Writer;
use serde_json::{Value, json};

const TAKE_DAMAGE: u64 = 0x1_5000_0000;

struct UnityGame {
    rt: FakeRuntime,
    journal: Mutex<Journal>,
    player: u64,
}

impl UnityGame {
    fn new() -> UnityGame {
        let mut player = FakeClass::new(0, "Game", "Player");
        player.fields = vec![
            FakeField::new("<Gold>k__BackingField", "System.Int32", 0x18),
            FakeField::new("hp", "System.Single", 0x1C),
        ];
        player.methods = vec![FakeMethod {
            name: "TakeDamage".into(),
            params: 1,
            returns: "System.Void".into(),
            code: TAKE_DAMAGE,
            is_static: false,
        }];
        let mut manager = FakeClass::new(0, "Game", "GameManager");
        manager.fields = vec![
            FakeField::new("Instance", "Game.GameManager", 0)
                .of_class(1)
                .statik(),
            FakeField::new("player", "Game.Player", 0x10).of_class(0),
        ];
        let rt = FakeRuntime::new(
            Backend::Mono,
            &["Assembly-CSharp", "mscorlib"],
            vec![player, manager],
            true,
        );
        rt.mem.add_region(
            TAKE_DAMAGE,
            vec![0x55, 0x48, 0x8B, 0xEC, 0x48, 0x83, 0xEC, 0x20],
            false,
            true,
        );
        let player = rt.object(
            0,
            0x20,
            &[
                (0x18, 500i32.to_le_bytes().to_vec()),
                (0x1C, 80f32.to_le_bytes().to_vec()),
            ],
        );
        let manager = rt.object(1, 0x20, &[(0x10, player.to_le_bytes().to_vec())]);
        rt.mem.poke(static_data(1), &manager.to_le_bytes());
        UnityGame {
            rt,
            journal: Mutex::new(Journal::new()),
            player,
        }
    }
}

impl GameAccess for UnityGame {
    fn info(&self) -> GameInfo {
        GameInfo {
            name: "Valley".into(),
            exe: "Game.exe".into(),
            arch: "x64".into(),
            engine: "Unity (Mono) 2021.3".into(),
            verdict: "Allowed".into(),
        }
    }
    fn memory(&self) -> &dyn MemorySource {
        &self.rt
    }
    fn modules(&self) -> Result<Vec<Module>, String> {
        Ok(self.rt.modules())
    }
    fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Result<u32, String> {
        self.journal
            .lock()
            .unwrap()
            .apply(&self.rt, addr, bytes, label)
    }
    fn revert_patch(&self, id: u32) -> Result<(), String> {
        self.journal.lock().unwrap().revert(&self.rt, id)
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
    fn executor(&self) -> Option<&dyn Executor> {
        Some(&self.rt)
    }
}

struct Player {
    consents: AtomicUsize,
    saves: AtomicUsize,
}

impl UserPort for Player {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply> {
        Box::pin(async move {
            match ask {
                Ask::Consent { .. } => {
                    self.consents.fetch_add(1, Ordering::SeqCst);
                    Reply::Yes
                }
                Ask::SaveCheat { .. } => {
                    self.saves.fetch_add(1, Ordering::SeqCst);
                    Reply::Yes
                }
                _ => Reply::Done,
            }
        })
    }
}

fn byte_at(game: &UnityGame, addr: u64) -> u8 {
    let mut b = [0u8; 1];
    game.rt.read(addr, &mut b).unwrap();
    b[0]
}

#[tokio::test]
async fn unity_tools_build_and_save_cheats_by_name() {
    let game = Arc::new(UnityGame::new());
    let player = Arc::new(Player {
        consents: AtomicUsize::new(0),
        saves: AtomicUsize::new(0),
    });
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let profile = Profile::new(
        ProfileGame {
            name: "Valley".into(),
            steam_app_id: None,
            exe: "Game.exe".into(),
            exe_size: None,
            engine: Some("Unity (Mono)".into()),
        },
        None,
    );
    let emit: Emitter = Arc::new(|_| {});
    let tools = Tools::new(
        game.clone(),
        player.clone(),
        ProfileStore::new(dir.path()),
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

    let found = call("unity_search", json!({"query": "gold coins"})).await;
    assert!(
        found.contains("field Game.Player.Gold: System.Int32"),
        "{found}"
    );

    let class = call("unity_class", json!({"class": "Player"})).await;
    assert!(class.contains("Gold: System.Int32 at +0x18"), "{class}");
    assert!(
        class.contains("TakeDamage(1 params) -> System.Void"),
        "{class}"
    );
    let manager = call("unity_class", json!({"class": "GameManager"})).await;
    assert!(
        manager.contains("Instance: Game.GameManager (static, now 0x"),
        "{manager}"
    );

    let objects = call("unity_objects", json!({"class": "Game.Player"})).await;
    assert!(objects.contains("1 live Game.Player object"), "{objects}");
    assert!(objects.contains("Gold=500, hp=80"), "{objects}");

    let gold = call(
        "unity_field",
        json!({"class": "GameManager", "root": "static", "path": "Instance.player.Gold"}),
    )
    .await;
    assert!(gold.contains("= 500 (Int32)"), "{gold}");
    assert!(
        gold.contains(&format!("0x{:X}", game.player + 0x18)),
        "{gold}"
    );

    // Test a method patch, then save it: the test patch is undone first.
    let patched = call(
        "patch_method",
        json!({"class": "Player", "method": "TakeDamage", "action": "skip"}),
    )
    .await;
    assert!(patched.contains("55 -> C3"), "{patched}");
    assert_eq!(byte_at(&game, TAKE_DAMAGE), 0xC3);
    assert_eq!(player.consents.load(Ordering::SeqCst), 1);
    call(
        "save_unity_method",
        json!({"name": "No Damage", "class": "Player", "method": "TakeDamage", "action": "skip"}),
    )
    .await;
    assert_eq!(byte_at(&game, TAKE_DAMAGE), 0x55);

    call(
        "save_unity_field",
        json!({"name": "Infinite Gold", "class": "GameManager", "root": "static",
               "path": ["Instance", "player", "Gold"], "value": "99999"}),
    )
    .await;
    assert_eq!(player.saves.load(Ordering::SeqCst), 2);

    // A path that ends on an object isn't a value to hold.
    let out = tools
        .call(
            "save_unity_field",
            &json!({"name": "x", "class": "GameManager", "root": "static", "path": ["Instance"]}),
            &cancel,
        )
        .await;
    assert!(
        out.is_error && out.content.contains("not a number"),
        "{}",
        out.content
    );

    // The saved trainer finds both cheats again by name.
    let saved = store.list();
    assert_eq!(saved.len(), 1);
    let cheats = &saved[0].cheats;
    assert_eq!(cheats.len(), 2);
    let Implementation::UnityField {
        assembly,
        class,
        root,
        path,
        ..
    } = &cheats[1].implementation
    else {
        panic!("{:?}", cheats[1]);
    };
    assert_eq!(
        (assembly.as_str(), class.as_str(), *root),
        ("Assembly-CSharp", "Game.GameManager", FieldRoot::Static)
    );
    assert_eq!(path, &["Instance", "player", "Gold"]);
    let modules = game.rt.modules();
    let rt = Runtime::new(&game.rt, &modules).unwrap();
    match cheats[1]
        .resolve(&game.rt, &modules, &Engines::unity(&rt))
        .unwrap()
    {
        Resolved::Value { address, hold, .. } => {
            assert_eq!(address, game.player + 0x18);
            assert_eq!(hold, Some(99999i32.to_le_bytes().to_vec()));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        cheats[0]
            .resolve(&game.rt, &modules, &Engines::unity(&rt))
            .unwrap(),
        Resolved::Patch {
            address: TAKE_DAMAGE,
            original: vec![0x55],
            patched: vec![0xC3],
        }
    );
}

#[test]
fn only_unity_games_get_the_unity_tools() {
    let mut info = GameInfo {
        name: "x".into(),
        exe: "x.exe".into(),
        arch: "x64".into(),
        engine: "Unity (IL2CPP) 2022.3".into(),
        verdict: "Allowed".into(),
    };
    let names =
        |info: &GameInfo| -> Vec<&'static str> { specs_for(info).iter().map(|s| s.name).collect() };
    assert!(names(&info).contains(&"unity_search"));
    info.engine = "Godot 4.2".into();
    assert!(!names(&info).contains(&"unity_search"));
    assert!(names(&info).contains(&"scan_start"));
}
