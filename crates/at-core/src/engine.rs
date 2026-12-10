//! Engine fingerprinting and main-executable selection.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::pe::read_exe_info;
use crate::scan::FolderScan;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EngineKind {
    UnityMono,
    UnityIl2cpp,
    /// Unity, but neither scripting backend could be confirmed.
    Unity,
    Unreal,
    Godot,
    GameMaker,
    RpgMakerMvMz,
    RpgMakerRgss,
    RenPy,
    /// XNA, FNA or MonoGame: .NET games with readable managed code.
    DotNetXna,
    /// Nothing recognised: treated as a native (C/C++) game.
    Native,
}

impl EngineKind {
    pub fn label(self) -> &'static str {
        match self {
            EngineKind::UnityMono => "Unity (Mono)",
            EngineKind::UnityIl2cpp => "Unity (IL2CPP)",
            EngineKind::Unity => "Unity",
            EngineKind::Unreal => "Unreal Engine",
            EngineKind::Godot => "Godot",
            EngineKind::GameMaker => "GameMaker",
            EngineKind::RpgMakerMvMz => "RPG Maker MV / MZ",
            EngineKind::RpgMakerRgss => "RPG Maker XP / VX / VX Ace",
            EngineKind::RenPy => "Ren'Py",
            EngineKind::DotNetXna => "XNA / FNA / MonoGame",
            EngineKind::Native => "Custom engine (native code)",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    pub kind: EngineKind,
    pub label: &'static str,
    /// Engine version, when the files state it.
    pub version: Option<String>,
    /// Files that identified the engine, relative to the game folder.
    pub evidence: Vec<String>,
}

/// Executables that ship with games but are not the game.
const NOT_GAME_EXES: &[&str] = &[
    "unitycrashhandler64.exe",
    "unitycrashhandler32.exe",
    "crashreportclient.exe",
    "crashpad_handler.exe",
    "start_protected_game.exe",
    "beservice.exe",
    "beservice_x64.exe",
    "dxsetup.exe",
    "dxwebsetup.exe",
    "notification_helper.exe",
    "ue4prereqsetup_x64.exe",
    "ueprereqsetup_x64.exe",
    "cefprocess.exe",
    "unitycrashhandler.exe",
    "nwjc.exe",
    "notification_helper64.exe",
    "python.exe",
    "pythonw.exe",
    "zsync.exe",
    "zsyncmake.exe",
];
const NOT_GAME_WORDS: &[&str] = &[
    "setup", "redist", "unins", "install", "crash", "updater", "report", "helper",
];
const NOT_GAME_DIRS: &[&str] = &[
    "_commonredist",
    "redist",
    "redistributables",
    "directx",
    "easyanticheat",
    "easyanticheat_eos",
    "battleye",
    "eaanticheat",
    "extras",
    "thirdparty",
    "support",
];

/// The executable most likely to be the game itself, relative to the game folder.
pub fn find_main_exe(scan: &FolderScan) -> Option<PathBuf> {
    scan.files_where(|n| n.ends_with(".exe"))
        .filter(|f| is_game_exe_candidate(&f.path))
        .max_by_key(|f| {
            (
                exe_score(scan, &f.path),
                f.size,
                std::cmp::Reverse(f.path.clone()),
            )
        })
        .map(|f| f.path.clone())
}

/// False for executables that ship with games but are not the game: crash
/// handlers, installers, redistributables, anti-cheat services.
pub fn is_game_exe_candidate(path: &Path) -> bool {
    let name = file_name_lower(path);
    if NOT_GAME_EXES.contains(&name.as_str()) || NOT_GAME_WORDS.iter().any(|w| name.contains(w)) {
        return false;
    }
    !path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .any(|c| {
            let c = c.as_os_str().to_string_lossy().to_lowercase();
            NOT_GAME_DIRS.contains(&c.as_str())
        })
}

fn exe_score(scan: &FolderScan, path: &Path) -> i64 {
    let name = file_name_lower(path);
    let stem = name.trim_end_matches(".exe");
    let parent = path.parent().unwrap_or(Path::new(""));
    let mut score = 0i64;
    if name.ends_with("-win64-shipping.exe") || name.ends_with("-wingdk-shipping.exe") {
        score += 100;
    }
    let data_dir = format!("{stem}_data");
    if scan
        .dirs_named(&data_dir)
        .iter()
        .any(|d| d.parent() == Some(parent))
    {
        score += 100;
    }
    if scan
        .files_named(&format!("{stem}.pck"))
        .iter()
        .any(|f| f.path.parent() == Some(parent))
    {
        score += 80;
    }
    if name.contains("launcher") {
        score -= 30;
    }
    score -= 10 * path.components().count() as i64;
    score
}

fn file_name_lower(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn rel(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Work out the engine from the files in the folder.
pub fn detect_engine(scan: &FolderScan, main_exe: Option<&Path>) -> EngineInfo {
    let (kind, version, evidence) = detect(scan, main_exe);
    EngineInfo {
        kind,
        label: kind.label(),
        version,
        evidence,
    }
}

fn first(scan: &FolderScan, name: &str) -> Option<String> {
    scan.files_named(name).first().map(|f| rel(&f.path))
}

fn detect(scan: &FolderScan, main_exe: Option<&Path>) -> (EngineKind, Option<String>, Vec<String>) {
    // Unity
    let unity_player = first(scan, "UnityPlayer.dll");
    let unity_data = scan
        .files_where(|n| n == "globalgamemanagers" || n == "data.unity3d" || n == "maindata")
        .next()
        .map(|f| rel(&f.path));
    if unity_player.is_some() || unity_data.is_some() {
        let mut evidence: Vec<String> = unity_player.iter().chain(&unity_data).cloned().collect();
        let version = scan
            .files_named("UnityPlayer.dll")
            .first()
            .and_then(|f| read_exe_info(&scan.abs(&f.path)))
            .and_then(|i| i.version.product_version.or(i.version.file_version))
            .map(|v| v.split_whitespace().next().unwrap_or_default().to_string())
            .or_else(|| unity_version_from_data(scan));
        let il2cpp = first(scan, "GameAssembly.dll").zip(first(scan, "global-metadata.dat"));
        let mono = first(scan, "Assembly-CSharp.dll")
            .or_else(|| scan.dirs_named("MonoBleedingEdge").first().map(|d| rel(d)));
        let kind = if let Some((asm, meta)) = il2cpp {
            evidence.extend([asm, meta]);
            EngineKind::UnityIl2cpp
        } else if let Some(m) = mono {
            evidence.push(m);
            EngineKind::UnityMono
        } else {
            EngineKind::Unity
        };
        return (kind, version, evidence);
    }

    // Unreal
    let shipping = scan
        .files_where(|n| n.ends_with("-shipping.exe"))
        .next()
        .map(|f| rel(&f.path));
    let paks = scan
        .files_where(|n| n.ends_with(".pak") || n.ends_with(".utoc"))
        .find(|f| rel(&f.path).to_lowercase().contains("content/paks"))
        .map(|f| rel(&f.path));
    if shipping.is_some() || paks.is_some() {
        return (
            EngineKind::Unreal,
            None,
            shipping.into_iter().chain(paks).collect(),
        );
    }

    // Godot: a .pck beside the exe, or embedded at the end of it
    let pck = scan
        .files_where(|n| n.ends_with(".pck"))
        .next()
        .map(|f| rel(&f.path));
    if let Some(pck) = pck {
        return (EngineKind::Godot, None, vec![pck]);
    }
    if let Some(exe) = main_exe
        && has_embedded_godot_pck(&scan.abs(exe))
    {
        return (
            EngineKind::Godot,
            None,
            vec![format!("{} (embedded pack)", rel(exe))],
        );
    }

    // GameMaker
    if let Some(win) = first(scan, "data.win") {
        return (EngineKind::GameMaker, None, vec![win]);
    }

    // RPG Maker
    if let Some(core) = first(scan, "rmmz_core.js") {
        return (EngineKind::RpgMakerMvMz, Some("MZ".into()), vec![core]);
    }
    if let Some(core) = first(scan, "rpg_core.js") {
        return (EngineKind::RpgMakerMvMz, Some("MV".into()), vec![core]);
    }
    let rgss = scan
        .files_where(|n| {
            (n.starts_with("rgss") && n.ends_with(".dll"))
                || n.ends_with(".rgssad")
                || n.ends_with(".rgss2a")
                || n.ends_with(".rgss3a")
        })
        .map(|f| rel(&f.path))
        .min();
    if let Some(file) = rgss {
        let lower = file.to_lowercase();
        let version = if lower.contains("rgss3") {
            "VX Ace"
        } else if lower.contains("rgss2") {
            "VX"
        } else {
            "XP"
        };
        return (EngineKind::RpgMakerRgss, Some(version.into()), vec![file]);
    }

    // Ren'Py
    if !scan.dirs_named("renpy").is_empty()
        && let Some(f) = scan
            .files_where(|n| n.ends_with(".rpa") || n.ends_with(".rpyc"))
            .next()
    {
        return (EngineKind::RenPy, None, vec!["renpy/".into(), rel(&f.path)]);
    }

    // XNA / FNA / MonoGame
    let xna = [
        "MonoGame.Framework.dll",
        "FNA.dll",
        "Microsoft.Xna.Framework.dll",
    ]
    .iter()
    .find_map(|n| first(scan, n));
    if let Some(f) = xna {
        return (EngineKind::DotNetXna, None, vec![f]);
    }

    (
        EngineKind::Native,
        None,
        main_exe.map(rel).into_iter().collect(),
    )
}

/// Godot exports with an embedded pack end with the magic "GDPC".
fn has_embedded_godot_pck(exe: &Path) -> bool {
    let Ok(mut f) = File::open(exe) else {
        return false;
    };
    let mut tail = [0u8; 4];
    f.seek(SeekFrom::End(-4)).is_ok() && f.read_exact(&mut tail).is_ok() && &tail == b"GDPC"
}

/// The Unity version string near the start of `globalgamemanagers`, e.g. "2021.3.16f1".
fn unity_version_from_data(scan: &FolderScan) -> Option<String> {
    let file = scan.files_named("globalgamemanagers").first()?;
    let mut buf = [0u8; 128];
    let n = File::open(scan.abs(&file.path)).ok()?.read(&mut buf).ok()?;
    let text: String = buf[..n]
        .split(|&b| b == 0)
        .filter_map(|s| std::str::from_utf8(s).ok())
        .find(|s| {
            s.len() >= 6
                && s.as_bytes()[0].is_ascii_digit()
                && s.contains('.')
                && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
        })?
        .to_string();
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folder(files: &[&str]) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for f in files {
            let p = tmp.path().join(f);
            if f.ends_with('/') {
                fs::create_dir_all(p).unwrap();
            } else {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, b"x").unwrap();
            }
        }
        tmp
    }

    fn detect_in(files: &[&str]) -> (EngineInfo, Option<PathBuf>) {
        let tmp = folder(files);
        let scan = FolderScan::new(tmp.path());
        let exe = find_main_exe(&scan);
        (detect_engine(&scan, exe.as_deref()), exe)
    }

    #[test]
    fn unity_mono() {
        let (e, exe) = detect_in(&[
            "Valley.exe",
            "UnityCrashHandler64.exe",
            "UnityPlayer.dll",
            "Valley_Data/globalgamemanagers",
            "Valley_Data/Managed/Assembly-CSharp.dll",
            "MonoBleedingEdge/",
        ]);
        assert_eq!(e.kind, EngineKind::UnityMono);
        assert_eq!(exe.unwrap(), Path::new("Valley.exe"));
    }

    #[test]
    fn unity_il2cpp() {
        let (e, _) = detect_in(&[
            "Game.exe",
            "UnityPlayer.dll",
            "GameAssembly.dll",
            "Game_Data/il2cpp_data/Metadata/global-metadata.dat",
        ]);
        assert_eq!(e.kind, EngineKind::UnityIl2cpp);
    }

    #[test]
    fn unreal_prefers_the_shipping_exe() {
        let (e, exe) = detect_in(&[
            "Odyssey.exe",
            "Engine/Binaries/ThirdParty/CrashReportClient.exe",
            "Odyssey/Binaries/Win64/Odyssey-Win64-Shipping.exe",
            "Odyssey/Content/Paks/Odyssey-Windows.pak",
        ]);
        assert_eq!(e.kind, EngineKind::Unreal);
        assert_eq!(
            exe.unwrap(),
            Path::new("Odyssey/Binaries/Win64/Odyssey-Win64-Shipping.exe")
        );
    }

    #[test]
    fn godot_gamemaker_rpgmaker_renpy() {
        assert_eq!(
            detect_in(&["Dome.exe", "Dome.pck"]).0.kind,
            EngineKind::Godot
        );
        assert_eq!(
            detect_in(&["Hero.exe", "data.win"]).0.kind,
            EngineKind::GameMaker
        );
        let mz = detect_in(&["Game.exe", "js/rmmz_core.js"]).0;
        assert_eq!(
            (mz.kind, mz.version.as_deref()),
            (EngineKind::RpgMakerMvMz, Some("MZ"))
        );
        let ace = detect_in(&["Game.exe", "Game.rgss3a", "System/RGSS301.dll"]).0;
        assert_eq!(
            (ace.kind, ace.version.as_deref()),
            (EngineKind::RpgMakerRgss, Some("VX Ace"))
        );
        assert_eq!(
            detect_in(&["Story.exe", "renpy/", "game/archive.rpa"])
                .0
                .kind,
            EngineKind::RenPy
        );
    }

    #[test]
    fn unknown_is_native_and_installers_are_skipped() {
        let (e, exe) = detect_in(&[
            "Quake.exe",
            "unins000.exe",
            "_CommonRedist/vcredist/vc_redist.x64.exe",
        ]);
        assert_eq!(e.kind, EngineKind::Native);
        assert_eq!(exe.unwrap(), Path::new("Quake.exe"));
    }
}
