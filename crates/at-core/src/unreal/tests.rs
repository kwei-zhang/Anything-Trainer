use super::fake::{FakeUnreal, Flavor, Type, WORLD_SLOT};
use super::*;
use crate::memory::FakeMemory;
use crate::value::ValueType;

/// A small game: a world, its game instance, a local player and its
/// controller, which possesses a blueprint hero.
struct Game {
    f: FakeUnreal,
    pawn_class: u64,
    hero: u64,
    controller: u64,
    pawn: u64,
}

fn game(flavor: Flavor) -> Game {
    let mut f = FakeUnreal::new(flavor);
    let actor = f.class("/Script/Engine", "Actor", None, &[]);
    let pawn_class = f.class(
        "/Script/Engine",
        "Pawn",
        Some(actor),
        &[("bCanBeDamaged", Type::Bit(0x4), 0x60)],
    );
    let attribute = f.script_struct(
        "/Script/MyGame",
        "HeroAttribute",
        &[
            ("BaseValue", Type::Float, 0x8),
            ("CurrentValue", Type::Float, 0xC),
        ],
    );
    let hero_class = f.class(
        "/Script/MyGame",
        "HeroCharacter",
        Some(pawn_class),
        &[
            ("Health", Type::Float, 0x100),
            ("Gold", Type::Int, 0x104),
            ("bGodMode", Type::Bool, 0x108),
            ("Stamina", Type::Struct(attribute, 0x10), 0x110),
            ("Name", Type::Str, 0x120),
        ],
    );
    let bpgc = f.class(
        "/Script/Engine",
        "BlueprintGeneratedClass",
        Some(f.class_class),
        &[],
    );
    let hero = f.class_with(
        bpgc,
        "/Game/Blueprints/BP_Hero",
        "BP_Hero_C",
        Some(hero_class),
        &[(
            "Potions_4_0123456789ABCDEF0123456789ABCDEF",
            Type::Int,
            0x200,
        )],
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
    f.wf32(pawn + 0x11C, 50.0);
    f.set_world(world);
    // Not live: the class default object.
    let cdo = f.spawn(hero, "Default__BP_Hero_C");
    f.set_flags(cdo, 0x10);
    Game {
        f,
        pawn_class,
        hero,
        controller,
        pawn,
    }
}

fn path(p: &str) -> Vec<String> {
    p.split('.').map(String::from).collect()
}

const TO_PAWN: &str = "OwningGameInstance.LocalPlayers[0].PlayerController.Pawn";

#[test]
fn works_out_the_layout_of_each_engine_version() {
    for flavor in Flavor::ALL {
        let g = game(flavor);
        let ue = Unreal::new(&g.f.mem, &g.f.modules())
            .unwrap_or_else(|e| panic!("{}: {e}", flavor.label));
        let l = ue.layout();
        let label = flavor.label;
        assert_eq!(l.module, "Game-Win64-Shipping.exe");
        assert_eq!(
            matches!(l.names, NameStore::Pool { .. }),
            flavor.pool,
            "{label}"
        );
        assert_eq!(l.fields, flavor.fields, "{label}");
        assert_eq!(l.super_struct, flavor.super_struct, "{label}");
        assert_eq!(l.children, flavor.children, "{label}");
        assert_eq!(l.prop_name, flavor.prop_name, "{label}");
        assert_eq!(l.prop_next, flavor.prop_next, "{label}");
        assert_eq!(l.prop_offset, flavor.prop_offset, "{label}");
        assert_eq!(l.element_size, flavor.element_size, "{label}");
        assert_eq!(l.prop_size, flavor.prop_size, "{label}");
        assert_eq!(l.doubles, flavor.doubles, "{label}");
        assert_eq!(l.objects.item_size, flavor.item_size, "{label}");
        assert_eq!(l.world, Some(WORLD_SLOT), "{label}");
        // A saved layout works the same.
        let again = Unreal::with_layout(&g.f.mem, l.clone());
        assert_eq!(again.find_class(None, "Pawn").unwrap().ptr, g.pawn_class);
    }
    assert_eq!(
        Unreal::new(&FakeMemory::new(), &[]).err().unwrap(),
        "The game's executable isn't among its modules."
    );
}

#[test]
fn the_index_holds_the_games_own_classes() {
    for flavor in Flavor::ALL {
        let g = game(flavor);
        let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
        let index = ue.index(false).unwrap();
        let names: Vec<&str> = index.classes.iter().map(|c| c.info.name.as_str()).collect();
        assert!(names.contains(&"HeroCharacter"), "{names:?}");
        assert!(names.contains(&"BP_Hero_C"));
        assert!(names.contains(&"HeroAttribute"));
        assert!(!names.contains(&"Pawn"));
        assert!(!names.contains(&"Vector"));
        let lines: Vec<String> = index.search("gold", 10).iter().map(Hit::line).collect();
        assert_eq!(lines, ["field HeroCharacter.Gold: int32"]);
        let potions: Vec<String> = index.search("potions", 10).iter().map(Hit::line).collect();
        assert_eq!(potions, ["field BP_Hero_C.Potions: int32"]);
        let everything = ue.index(true).unwrap();
        assert!(everything.classes_named("Pawn").len() == 1);

        let hero = ue.find_class(None, "BP_Hero_C").unwrap();
        assert_eq!(hero.image, "/Game/Blueprints/BP_Hero");
        let lineage: Vec<String> = ue
            .lineage(hero.ptr)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(
            lineage,
            ["BP_Hero_C", "HeroCharacter", "Pawn", "Actor", "Object"]
        );
        let fields = ue.all_fields(hero.ptr).unwrap();
        let stamina = fields.iter().find(|(_, f)| f.name == "Stamina").unwrap();
        assert_eq!(stamina.0.name, "HeroCharacter");
        assert_eq!(stamina.1.type_name, "HeroAttribute");
        assert_eq!(stamina.1.offset, Some(0x110));
    }
}

#[test]
fn classes_are_found_by_their_usual_names() {
    let g = game(Flavor::UE4_27);
    let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
    assert_eq!(ue.find_class(None, "APawn").unwrap().ptr, g.pawn_class);
    assert_eq!(ue.find_class(None, "BP_Hero").unwrap().ptr, g.hero);
    assert_eq!(
        ue.find_class(Some("BP_Hero"), "bp_hero_c").unwrap().ptr,
        g.hero
    );
    assert!(
        ue.find_class(Some("/Script/MyGame"), "BP_Hero")
            .unwrap_err()
            .contains("No class")
    );
    assert_eq!(ue.object_name(g.pawn).unwrap(), "BP_Hero_C");
    assert_eq!(ue.class_of(g.pawn).unwrap().name, "BP_Hero_C");
}

#[test]
fn world_paths_follow_the_player_through_changes() {
    for flavor in Flavor::ALL {
        let mut g = game(flavor);
        let gold = {
            let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
            let found = ue
                .locate(Root::World, None, None, &path(&format!("{TO_PAWN}.Gold")))
                .unwrap();
            assert_eq!(found.value_type, Some(ValueType::I32));
            assert_eq!(found.class.name, "World");
            assert_eq!(found.field.type_name, "int32");
            assert_eq!(found.locator.resolve(&g.f.mem).unwrap(), g.pawn + 0x104);

            // Into a struct, and its own field.
            let stamina = ue
                .locate(
                    Root::World,
                    None,
                    None,
                    &path(&format!("{TO_PAWN}.Stamina.CurrentValue")),
                )
                .unwrap();
            assert_eq!(stamina.value_type, Some(ValueType::F32));
            assert_eq!(stamina.locator.resolve(&g.f.mem).unwrap(), g.pawn + 0x11C);
            found.locator
        };

        // The player respawns as a new hero: the chain finds it.
        let pawn2 = g.f.spawn(g.hero, "BP_Hero_C");
        g.f.w64(g.controller + 0x50, pawn2);
        assert_eq!(gold.resolve(&g.f.mem).unwrap(), pawn2 + 0x104);
        // Something else is possessed: the chain stops there.
        let other = g.f.spawn(g.pawn_class, "Pawn");
        g.f.w64(g.controller + 0x50, other);
        assert!(gold.resolve(&g.f.mem).unwrap_err().contains("different"));
        g.f.w64(g.controller + 0x50, 0);
        assert!(gold.resolve(&g.f.mem).unwrap_err().contains("empty"));
    }
}

#[test]
fn instance_roots_take_the_only_live_object() {
    for flavor in Flavor::ALL {
        let mut g = game(flavor);
        let health = path("Health");
        {
            let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
            // The class default object doesn't count; subclasses do.
            let found = ue
                .locate(Root::Instance(None), None, Some("HeroCharacter"), &health)
                .unwrap();
            assert_eq!(found.locator.resolve(&g.f.mem).unwrap(), g.pawn + 0x100);
            assert_eq!(found.class.name, "HeroCharacter");
            assert_eq!(found.value_type, Some(ValueType::F32));
            let pick = ue
                .locate(
                    Root::Instance(Some(g.pawn)),
                    None,
                    Some("BP_Hero"),
                    &path("Potions"),
                )
                .unwrap();
            assert_eq!(pick.locator.resolve(&g.f.mem).unwrap(), g.pawn + 0x200);
        }
        let second = g.f.spawn(g.hero, "BP_Hero_C");
        {
            let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
            let err = ue
                .locate(Root::Instance(None), None, Some("HeroCharacter"), &health)
                .unwrap_err();
            assert!(err.contains("2 HeroCharacter objects"), "{err}");
        }
        // A destroyed object doesn't count either.
        g.f.set_flags(second, 0x8000);
        let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
        let hero = ue.find_class(None, "HeroCharacter").unwrap();
        assert_eq!(ue.instances(&hero).unwrap(), [g.pawn]);
    }
}

#[test]
fn paths_explain_what_went_wrong() {
    let g = game(Flavor::UE5_3);
    let ue = Unreal::new(&g.f.mem, &g.f.modules()).unwrap();
    let at = |p: &str| ue.locate(Root::World, None, None, &path(p));

    let god = at(&format!("{TO_PAWN}.bGodMode")).unwrap();
    assert_eq!(god.value_type, Some(ValueType::U8));
    let bit = at(&format!("{TO_PAWN}.bCanBeDamaged")).unwrap();
    assert_eq!(bit.value_type, None);
    assert_eq!(bit.field.type_name, "bitfield bool (mask 0x04)");
    let name = at(&format!("{TO_PAWN}.Name")).unwrap();
    assert_eq!(
        (name.value_type, name.field.type_name.as_str()),
        (None, "FString")
    );

    let err = at(&format!("{TO_PAWN}.Mana")).unwrap_err();
    assert!(
        err.starts_with("BP_Hero_C has no property called Mana."),
        "{err}"
    );
    assert!(
        at(&format!("{TO_PAWN}.Gold.X"))
            .unwrap_err()
            .contains("int32")
    );
    assert!(
        at("OwningGameInstance.LocalPlayers.PlayerController")
            .unwrap_err()
            .contains("LocalPlayers[0]")
    );
    assert!(
        at("OwningGameInstance.LocalPlayers[1].PlayerController")
            .unwrap_err()
            .contains("1 items")
    );
    assert!(
        ue.locate(Root::Instance(None), None, None, &path("Health"))
            .is_err()
    );
}

#[test]
fn game_packages_leave_out_the_engine() {
    assert!(is_game_package("/Script/MyGame"));
    assert!(is_game_package("/Game/Blueprints/BP_Hero"));
    assert!(is_game_package("/MyContentPlugin/Items"));
    assert!(!is_game_package("/Script/Engine"));
    assert!(!is_game_package("/Script/OnlineSubsystemUtils"));
    assert!(!is_game_package("/Engine/EngineMaterials"));
}
