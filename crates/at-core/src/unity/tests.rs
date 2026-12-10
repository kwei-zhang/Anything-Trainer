use super::fake::{FakeClass, FakeField, FakeMethod, FakeRuntime, static_data};
use super::*;
use crate::memory::MemorySource;

const TAKE_DAMAGE: u64 = 0x1_4000_0100;
const GET_GOLD: u64 = 0x1_4000_0200;

const OBJECT: usize = 0;
const STATS: usize = 2;
const PLAYER: usize = 3;
const MANAGER: usize = 4;
const INVENTORY: usize = 5;

/// A small game: a GameManager singleton that holds the Player, whose stats
/// are a struct and whose inventory is another object.
fn game(backend: Backend, static_data_export: bool) -> FakeRuntime {
    let mut object = FakeClass::new(2, "UnityEngine", "Object");
    object.fields = vec![FakeField::new("m_CachedPtr", "System.IntPtr", 0x10)];
    let mut behaviour = FakeClass::new(2, "UnityEngine", "MonoBehaviour");
    behaviour.parent = Some(OBJECT);
    let mut stats = FakeClass::new(1, "Game", "Stats");
    stats.valuetype = true;
    stats.fields = vec![
        FakeField::new("hp", "System.Single", 0x10),
        FakeField::new("maxHp", "System.Single", 0x14),
    ];
    let mut player = FakeClass::new(1, "Game", "Player");
    player.parent = Some(1);
    player.fields = vec![
        FakeField::new("<Gold>k__BackingField", "System.Int32", 0x18),
        FakeField::new("stats", "Game.Stats", 0x20).of_class(STATS),
        FakeField::new("inventory", "Game.Inventory", 0x30).of_class(INVENTORY),
    ];
    player.methods = vec![
        FakeMethod {
            name: "TakeDamage".into(),
            params: 1,
            returns: "System.Void".into(),
            code: TAKE_DAMAGE,
            is_static: false,
        },
        FakeMethod {
            name: "get_Gold".into(),
            params: 0,
            returns: "System.Int32".into(),
            code: GET_GOLD,
            is_static: false,
        },
    ];
    let mut manager = FakeClass::new(1, "Game", "GameManager");
    manager.fields = vec![
        FakeField::new("Instance", "Game.GameManager", 0x8)
            .of_class(MANAGER)
            .statik(),
        FakeField::new("player", "Game.Player", 0x18).of_class(PLAYER),
    ];
    let mut inventory = FakeClass::new(1, "Game", "Inventory");
    inventory.fields = vec![FakeField::new("potions", "System.Int32", 0x10)];
    let mut buff = FakeClass::new(1, "", "Buff");
    buff.declaring = Some(PLAYER);
    let mut string = FakeClass::new(0, "System", "String");
    string.fields = vec![FakeField::new("m_stringLength", "System.Int32", 0x10)];
    FakeRuntime::new(
        backend,
        &["mscorlib", "Assembly-CSharp", "UnityEngine.CoreModule"],
        vec![
            object, behaviour, stats, player, manager, inventory, buff, string,
        ],
        static_data_export,
    )
}

struct World {
    rt: FakeRuntime,
    manager: u64,
    player: u64,
    inventory: u64,
}

fn world(backend: Backend, static_data_export: bool) -> World {
    let rt = game(backend, static_data_export);
    let inventory = rt.object(INVENTORY, 0x20, &[(0x10, 3i32.to_le_bytes().to_vec())]);
    let player = rt.object(
        PLAYER,
        0x40,
        &[
            (0x10, 0xABCDu64.to_le_bytes().to_vec()), // m_CachedPtr: alive
            (0x18, 500i32.to_le_bytes().to_vec()),
            (0x20, 75f32.to_le_bytes().to_vec()),
            (0x24, 100f32.to_le_bytes().to_vec()),
            (0x30, inventory.to_le_bytes().to_vec()),
        ],
    );
    // A destroyed player the garbage collector hasn't freed yet.
    rt.object(PLAYER, 0x40, &[(0x18, 1i32.to_le_bytes().to_vec())]);
    let manager = rt.object(MANAGER, 0x20, &[(0x18, player.to_le_bytes().to_vec())]);
    rt.mem
        .poke(static_data(MANAGER) + 8, &manager.to_le_bytes());
    World {
        rt,
        manager,
        player,
        inventory,
    }
}

fn both(test: impl Fn(Backend)) {
    test(Backend::Mono);
    test(Backend::Il2cpp);
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

#[test]
fn detects_the_backend_from_modules() {
    let rt = game(Backend::Mono, true);
    assert_eq!(detect(&rt.modules()).unwrap().0, Backend::Mono);
    let rt = game(Backend::Il2cpp, true);
    assert_eq!(detect(&rt.modules()).unwrap().0, Backend::Il2cpp);
    assert!(detect(&rt.modules()[..1]).is_none());
    assert!(is_game_assembly("Assembly-CSharp"));
    assert!(!is_game_assembly("UnityEngine.CoreModule"));
}

#[test]
fn indexes_the_games_own_classes() {
    both(|backend| {
        let w = world(backend, true);
        let modules = w.rt.modules();
        let rt = Runtime::new(&w.rt, &modules).unwrap();
        let index = rt.index().unwrap();
        let names: Vec<String> = index.classes.iter().map(|c| c.info.full_name()).collect();
        assert_eq!(
            names,
            [
                "Game.Stats",
                "Game.Player",
                "Game.GameManager",
                "Game.Inventory",
                "Game.Player+Buff"
            ],
            "{backend:?}"
        );
        let player = &index.classes_named("Player")[0];
        assert_eq!(player.info.image, "Assembly-CSharp");
        let gold = &player.fields[0];
        assert_eq!(
            (gold.display_name(), gold.offset, gold.value_type()),
            ("Gold", Some(0x18), Some(ValueType::I32))
        );
        assert!(!gold.is_static);
        assert_eq!(player.methods[0].name, "TakeDamage");
        assert_eq!(player.methods[0].params, 1);
        assert_eq!(player.methods[1].returns, "System.Int32");
        let manager = &index.classes_named("Game.GameManager")[0];
        assert!(manager.fields[0].is_static);
        let hits = index.search("gold", 5);
        assert_eq!(hits[0].line(), "field Game.Player.Gold: System.Int32");
        // Type names the runtime allocated are handed back.
        assert!(w.rt.frees.load(std::sync::atomic::Ordering::SeqCst) > 0);
    });
}

#[test]
fn locates_fields_from_a_static_singleton() {
    both(|backend| {
        let w = world(backend, true);
        let modules = w.rt.modules();
        let rt = Runtime::new(&w.rt, &modules).unwrap();
        let gold = rt
            .locate(
                Some("Assembly-CSharp"),
                "GameManager",
                Root::Static,
                &path(&["Instance", "player", "Gold"]),
            )
            .unwrap();
        assert_eq!(gold.value_type, Some(ValueType::I32));
        assert_eq!(gold.locator.hops, vec![0x18, 0x18]);
        assert_eq!(gold.locator.resolve(&w.rt).unwrap(), w.player + 0x18);

        // Into a struct: no pointer to follow, the offset is inline.
        let hp = rt
            .locate(
                None,
                "Game.GameManager",
                Root::Static,
                &path(&["Instance", "player", "stats", "hp"]),
            )
            .unwrap();
        assert_eq!(hp.locator.resolve(&w.rt).unwrap(), w.player + 0x20);
        assert_eq!(hp.value_type, Some(ValueType::F32));

        let potions = rt
            .locate(
                None,
                "GameManager",
                Root::Static,
                &path(&["Instance", "player", "inventory", "potions"]),
            )
            .unwrap();
        assert_eq!(potions.locator.resolve(&w.rt).unwrap(), w.inventory + 0x10);

        // A new player object: the locator follows it.
        let other =
            w.rt.object(PLAYER, 0x40, &[(0x10, 1u64.to_le_bytes().to_vec())]);
        w.rt.mem.poke(w.manager + 0x18, &other.to_le_bytes());
        assert_eq!(gold.locator.resolve(&w.rt).unwrap(), other + 0x18);

        let err = rt
            .locate(None, "GameManager", Root::Static, &path(&["player"]))
            .unwrap_err();
        assert!(err.contains("isn't static"), "{err}");
        let err = rt
            .locate(
                None,
                "GameManager",
                Root::Static,
                &path(&["Instance", "mana"]),
            )
            .unwrap_err();
        assert!(err.contains("no field called mana"), "{err}");
    });
}

#[test]
fn finds_the_only_live_object_of_a_class() {
    both(|backend| {
        let w = world(backend, true);
        let modules = w.rt.modules();
        let rt = Runtime::new(&w.rt, &modules).unwrap();
        let player = rt.find_class(None, "Player").unwrap();
        // The destroyed player is left out.
        assert_eq!(rt.instances(&player).unwrap(), vec![w.player]);
        let max = rt
            .locate(
                None,
                "Player",
                Root::Instance(None),
                &path(&["stats", "maxHp"]),
            )
            .unwrap();
        assert_eq!(max.locator.base, w.player + 0x24);
        assert!(max.locator.hops.is_empty());
        let mut v = [0u8; 4];
        w.rt.read(max.locator.resolve(&w.rt).unwrap(), &mut v)
            .unwrap();
        assert_eq!(f32::from_le_bytes(v), 100.0);
        // Once the object is gone, the guard stops writes to its memory.
        w.rt.mem.poke(w.player, &0u64.to_le_bytes());
        assert!(max.locator.resolve(&w.rt).is_err());
    });
}

#[test]
fn il2cpp_without_static_data_starts_from_the_current_object() {
    let w = world(Backend::Il2cpp, false);
    let modules = w.rt.modules();
    let rt = Runtime::new(&w.rt, &modules).unwrap();
    let gold = rt
        .locate(
            None,
            "GameManager",
            Root::Static,
            &path(&["Instance", "player", "Gold"]),
        )
        .unwrap();
    assert_eq!(gold.locator.base, w.manager + 0x18);
    assert_eq!(gold.locator.hops, vec![0x18]);
    assert_eq!(gold.locator.guard.unwrap().0, w.manager);
    assert_eq!(gold.locator.resolve(&w.rt).unwrap(), w.player + 0x18);
}

#[test]
fn finds_methods_and_their_code() {
    both(|backend| {
        let w = world(backend, true);
        let modules = w.rt.modules();
        let rt = Runtime::new(&w.rt, &modules).unwrap();
        let player = rt
            .find_class(Some("Assembly-CSharp.dll"), "Game.Player")
            .unwrap();
        let (owner, m) = rt.find_method(&player, "takedamage", None).unwrap();
        assert_eq!(owner.full_name(), "Game.Player");
        assert_eq!(rt.method_code(&m).unwrap(), TAKE_DAMAGE);
        assert!(rt.find_method(&player, "TakeDamage", Some(2)).is_err());
        assert!(rt.find_method(&player, "Fly", None).is_err());
    });
}

#[test]
fn unknown_classes_and_assemblies_are_explained() {
    let w = world(Backend::Mono, true);
    let modules = w.rt.modules();
    let rt = Runtime::new(&w.rt, &modules).unwrap();
    assert!(
        rt.find_class(None, "Dragon")
            .unwrap_err()
            .contains("no class")
    );
    let err = rt.find_class(Some("Game.dll"), "Player").unwrap_err();
    assert!(err.contains("Assembly-CSharp"), "{err}");
}
