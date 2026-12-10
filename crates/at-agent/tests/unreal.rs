//! The Unreal tools against a pretend UE5 game: search, read a path from
//! the world, and save a cheat that finds its property by name.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_agent::llm::BoxFuture;
use at_agent::tools::{Emitter, specs_for};
use at_agent::{Ask, Cancel, GameAccess, GameInfo, Reply, Tools, UserPort};
use at_core::memory::{MemorySource, Module};
use at_core::patch::Journal;
use at_core::profile::{
    Engines, Implementation, Profile, ProfileGame, ProfileStore, Resolved, UnrealRoot,
};
use at_core::unreal::Unreal;
use at_core::unreal::fake::{FakeUnreal, Flavor, Type};
use at_mem::Writer;
use serde_json::{Value, json};

struct UnrealGame {
    f: FakeUnreal,
    journal: Mutex<Journal>,
    pawn: u64,
}

impl UnrealGame {
    fn new() -> UnrealGame {
        let mut f = FakeUnreal::new(Flavor::UE5_3);
        let actor = f.class("/Script/Engine", "Actor", None, &[]);
        let pawn_class = f.class("/Script/Engine", "Pawn", Some(actor), &[]);
        let hero_class = f.class(
            "/Script/MyGame",
            "HeroCharacter",
            Some(pawn_class),
            &[("Health", Type::Float, 0x100), ("Gold", Type::Int, 0x104)],
        );
        let hero = f.class(
            "/Game/Blueprints/BP_Hero",
            "BP_Hero_C",
            Some(hero_class),
            &[("Potions", Type::Int, 0x200)],
        );
        let controller_class = f.class(
            "/Script/Engine",
            "PlayerController",
            Some(actor),
            &[("Pawn", Type::Object(pawn_class), 0x50)],
        );
        let player_class = f.class(
            "/Script/Engine",
            "LocalPlayer",
            None,
            &[("PlayerController", Type::Object(controller_class), 0x30)],
        );
        let instance_class = f.class(
            "/Script/Engine",
            "GameInstance",
            None,
            &[(
                "LocalPlayers",
                Type::Array(Box::new(Type::Object(player_class))),
                0x38,
            )],
        );
        let world_class = f.class(
            "/Script/Engine",
            "World",
            None,
            &[("OwningGameInstance", Type::Object(instance_class), 0x40)],
        );
        let world = f.spawn(world_class, "Level1");
        let instance = f.spawn(instance_class, "GameInstance");
        let player = f.spawn(player_class, "LocalPlayer");
        let controller = f.spawn(controller_class, "PlayerController");
        let pawn = f.spawn(hero, "BP_Hero_C");
        f.w64(world + 0x40, instance);
        let players = f.tarray(instance + 0x38, 8, 1);
        f.w64(players, player);
        f.w64(player + 0x30, controller);
        f.w64(controller + 0x50, pawn);
        f.wf32(pawn + 0x100, 75.0);
        f.w32(pawn + 0x104, 1234);
        f.set_world(world);
        UnrealGame {
            f,
            journal: Mutex::new(Journal::new()),
            pawn,
        }
    }
}

impl GameAccess for UnrealGame {
    fn info(&self) -> GameInfo {
        GameInfo {
            name: "Hero".into(),
            exe: "Game-Win64-Shipping.exe".into(),
            arch: "x64".into(),
            engine: "Unreal Engine".into(),
            verdict: "Allowed".into(),
        }
    }
    fn memory(&self) -> &dyn MemorySource {
        &self.f.mem
    }
    fn modules(&self) -> Result<Vec<Module>, String> {
        Ok(self.f.modules())
    }
    fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Result<u32, String> {
        self.journal
            .lock()
            .unwrap()
            .apply(&self.f.mem, addr, bytes, label)
    }
    fn revert_patch(&self, id: u32) -> Result<(), String> {
        self.journal.lock().unwrap().revert(&self.f.mem, id)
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
}

struct Player {
    saves: AtomicUsize,
}

impl UserPort for Player {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply> {
        Box::pin(async move {
            match ask {
                Ask::SaveCheat { .. } => {
                    self.saves.fetch_add(1, Ordering::SeqCst);
                    Reply::Yes
                }
                Ask::Consent { .. } => Reply::Yes,
                _ => Reply::Done,
            }
        })
    }
}

const TO_PAWN: &str = "OwningGameInstance.LocalPlayers[0].PlayerController.Pawn";

#[tokio::test]
async fn unreal_tools_find_values_by_name_and_save_them() {
    let game = Arc::new(UnrealGame::new());
    let player = Arc::new(Player {
        saves: AtomicUsize::new(0),
    });
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path());
    let profile = Profile::new(
        ProfileGame {
            name: "Hero".into(),
            steam_app_id: None,
            exe: "Game-Win64-Shipping.exe".into(),
            exe_size: None,
            engine: Some("Unreal Engine".into()),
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

    let found = call("ue_search", json!({"query": "gold coins"})).await;
    assert!(found.contains("field HeroCharacter.Gold: int32"), "{found}");
    assert!(found.contains("game's own"), "{found}");
    let engine = call("ue_search", json!({"query": "pawn", "engine": true})).await;
    assert!(engine.contains("class Pawn [/Script/Engine]"), "{engine}");

    let class = call("ue_class", json!({"class": "BP_Hero"})).await;
    assert!(
        class.starts_with(
            "BP_Hero_C [/Game/Blueprints/BP_Hero] : HeroCharacter : Pawn : Actor : Object"
        ),
        "{class}"
    );
    assert!(class.contains("Potions: int32 at +0x200"), "{class}");
    assert!(
        class.contains("Properties from HeroCharacter:\n  Health: float at +0x100"),
        "{class}"
    );

    let objects = call("ue_objects", json!({"class": "AHeroCharacter"})).await;
    assert!(objects.contains("1 live HeroCharacter object"), "{objects}");
    assert!(
        objects.contains("BP_Hero_C (BP_Hero_C): Potions=0, Health=75, Gold=1234"),
        "{objects}"
    );

    let pawn = call("ue_field", json!({"root": "world", "path": TO_PAWN})).await;
    assert!(pawn.contains("It points to a BP_Hero_C object"), "{pawn}");
    let gold = call(
        "ue_field",
        json!({"root": "world", "path": format!("{TO_PAWN}.Gold")}),
    )
    .await;
    assert!(gold.contains("= 1234 (Int32)"), "{gold}");
    assert!(
        gold.contains(&format!("0x{:X}", game.pawn + 0x104)),
        "{gold}"
    );
    let health = call(
        "ue_field",
        json!({"root": "instance", "class": "HeroCharacter", "path": ["Health"]}),
    )
    .await;
    assert!(health.contains("HeroCharacter.Health = 75"), "{health}");

    call(
        "save_ue_field",
        json!({"name": "Infinite Gold", "root": "world",
               "path": format!("{TO_PAWN}.Gold"), "value": "99999"}),
    )
    .await;
    assert_eq!(player.saves.load(Ordering::SeqCst), 1);

    // A path that ends on an object isn't a value to hold.
    let out = tools
        .call(
            "save_ue_field",
            &json!({"name": "x", "root": "world", "path": TO_PAWN}),
            &cancel,
        )
        .await;
    assert!(
        out.is_error && out.content.contains("not a number"),
        "{}",
        out.content
    );

    // The saved trainer finds the cheat again by name.
    let saved = store.list();
    let cheats = &saved[0].cheats;
    assert_eq!(cheats.len(), 1);
    let Implementation::UnrealField {
        root, class, path, ..
    } = &cheats[0].implementation
    else {
        panic!("{:?}", cheats[0]);
    };
    assert_eq!((*root, class), (UnrealRoot::World, &None));
    assert_eq!(path.join("."), format!("{TO_PAWN}.Gold"));
    let modules = game.f.modules();
    let ue = Unreal::new(&game.f.mem, &modules).unwrap();
    match cheats[0]
        .resolve(&game.f.mem, &modules, &Engines::unreal(&ue))
        .unwrap()
    {
        Resolved::Value { address, hold, .. } => {
            assert_eq!(address, game.pawn + 0x104);
            assert_eq!(hold, Some(99999i32.to_le_bytes().to_vec()));
        }
        other => panic!("{other:?}"),
    }
    assert!(
        cheats[0]
            .resolve(&game.f.mem, &modules, &Engines::default())
            .is_err()
    );
}

#[test]
fn only_unreal_games_get_the_unreal_tools() {
    let mut info = GameInfo {
        name: "x".into(),
        exe: "x.exe".into(),
        arch: "x64".into(),
        engine: "Unreal Engine".into(),
        verdict: "Allowed".into(),
    };
    let names =
        |info: &GameInfo| -> Vec<&'static str> { specs_for(info).iter().map(|s| s.name).collect() };
    assert!(names(&info).contains(&"save_ue_field"));
    assert!(!names(&info).contains(&"unity_search"));
    info.engine = "Unity (Mono) 2021.3".into();
    assert!(!names(&info).contains(&"ue_search"));
}
