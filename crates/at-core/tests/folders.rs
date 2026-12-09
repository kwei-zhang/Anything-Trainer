//! End-to-end checks on fake game folders, using the bundled reference data.

use std::fs;
use std::path::Path;

use at_core::engine::EngineKind;
use at_core::guard::{Verdict, evaluate};
use at_core::identify::Store;
use at_core::inspect_folder;
use at_core::steam::SteamLookup;

fn make(root: &Path, files: &[&str]) {
    for f in files {
        let p = root.join(f);
        if f.ends_with('/') {
            fs::create_dir_all(p).unwrap();
        } else {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"x").unwrap();
        }
    }
}

fn steam_manifest(steamapps: &Path, app_id: u32, name: &str, dir: &str) {
    fs::create_dir_all(steamapps).unwrap();
    fs::write(
        steamapps.join(format!("appmanifest_{app_id}.acf")),
        format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"{app_id}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{dir}\"\n}}\n"),
    )
    .unwrap();
}

#[test]
fn deny_listed_steam_game_is_blocked_by_app_id() {
    let tmp = tempfile::tempdir().unwrap();
    let steamapps = tmp.path().join("steamapps");
    steam_manifest(
        &steamapps,
        730,
        "Counter-Strike 2",
        "Counter-Strike Global Offensive",
    );
    let game = steamapps.join("common/Counter-Strike Global Offensive");
    make(&game, &["game/bin/win64/cs2.exe"]);

    let f = inspect_folder(&game.join("game/bin/win64"), None).unwrap();
    assert_eq!(f.identity.store, Store::Steam { app_id: 730 });
    assert!(f.local.deny.is_some());
    let a = evaluate(&f.identity, &f.local, &SteamLookup::NotSteam);
    assert_eq!(a.verdict, Verdict::Blocked);
}

#[test]
fn deny_listed_exe_is_blocked_without_a_store() {
    let tmp = tempfile::tempdir().unwrap();
    make(tmp.path(), &["Riot/VALORANT.exe"]);
    let f = inspect_folder(&tmp.path().join("Riot"), None).unwrap();
    let a = evaluate(&f.identity, &f.local, &SteamLookup::NotSteam);
    assert_eq!(a.verdict, Verdict::Blocked);
}

#[test]
fn unidentified_game_with_easy_anticheat_is_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Shooter");
    make(
        &root,
        &[
            "Shooter.exe",
            "EasyAntiCheat/EasyAntiCheat_EOS_Setup.exe",
            "EasyAntiCheat/Settings.json",
        ],
    );
    let f = inspect_folder(&root, None).unwrap();
    assert_eq!(f.local.anticheat_files[0].anticheat, "Easy Anti-Cheat");
    assert_eq!(
        f.identity.main_exe.as_deref(),
        Some(Path::new("Shooter.exe"))
    );
    let a = evaluate(&f.identity, &f.local, &SteamLookup::NotSteam);
    assert_eq!(a.verdict, Verdict::Blocked);
}

#[test]
fn plain_single_player_game_is_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Dungeon");
    make(
        &root,
        &[
            "Dungeon.exe",
            "UnityPlayer.dll",
            "Dungeon_Data/globalgamemanagers",
            "Dungeon_Data/Managed/Assembly-CSharp.dll",
        ],
    );
    let f = inspect_folder(&root, None).unwrap();
    assert_eq!(f.engine.kind, EngineKind::UnityMono);
    assert_eq!(f.identity.name, "Dungeon");
    let a = evaluate(&f.identity, &f.local, &SteamLookup::NotSteam);
    assert_eq!(a.verdict, Verdict::Allowed);
}

#[test]
fn il2cpp_networking_is_found_in_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Party");
    make(&root, &["Party.exe", "UnityPlayer.dll", "GameAssembly.dll"]);
    let meta = root.join("Party_Data/il2cpp_data/Metadata/global-metadata.dat");
    fs::create_dir_all(meta.parent().unwrap()).unwrap();
    fs::write(
        &meta,
        b"\xAF\x1B\xB1\xFA....Assembly-CSharp.dll\0Mirror.dll\0",
    )
    .unwrap();

    let f = inspect_folder(&root, None).unwrap();
    assert_eq!(f.engine.kind, EngineKind::UnityIl2cpp);
    assert_eq!(f.local.online_markers[0].library, "Mirror");
    let a = evaluate(&f.identity, &f.local, &SteamLookup::NotSteam);
    assert_eq!(a.verdict, Verdict::OfflineOnly);
}

#[test]
fn a_folder_without_a_game_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    make(tmp.path(), &["notes.txt"]);
    assert!(inspect_folder(tmp.path(), None).is_err());
    assert!(inspect_folder(&tmp.path().join("missing"), None).is_err());
}
