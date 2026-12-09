//! Working out which game a folder holds: store IDs, name and main executable.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pe::{ExeInfo, read_exe_info};
use crate::scan::FolderScan;

/// Where the game was bought or installed from, with its ID there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Store {
    #[serde(rename_all = "camelCase")]
    Steam { app_id: u32 },
    #[serde(rename_all = "camelCase")]
    Epic {
        namespace: String,
        item_id: Option<String>,
        app_name: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Gog { game_id: String },
    /// No store manifest found.
    Unknown,
}

/// What the game's displayed name was taken from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NameSource {
    SteamManifest,
    EpicManifest,
    GogInfo,
    Executable,
    FolderName,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameIdentity {
    pub name: String,
    pub name_source: NameSource,
    /// The game's install folder (may be above the folder the user picked).
    pub root: PathBuf,
    pub store: Store,
    /// Main executable, relative to `root`.
    pub main_exe: Option<PathBuf>,
    pub exe_info: Option<ExeInfo>,
}

impl GameIdentity {
    pub fn steam_app_id(&self) -> Option<u32> {
        match self.store {
            Store::Steam { app_id } => Some(app_id),
            _ => None,
        }
    }

    /// True when a store manifest names the game, not just its files.
    pub fn has_store_id(&self) -> bool {
        !matches!(self.store, Store::Unknown)
    }
}

/// The game folder for a path the user picked. Inside a Steam library,
/// `steamapps/common/<Game>/Binaries/Win64` resolves to `steamapps/common/<Game>`.
pub fn resolve_root(picked: &Path) -> PathBuf {
    for ancestor in picked.ancestors() {
        let parent_is_common = ancestor
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n.eq_ignore_ascii_case("common"));
        let grandparent_is_steamapps = ancestor
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"));
        if parent_is_common && grandparent_is_steamapps {
            return ancestor.to_path_buf();
        }
    }
    picked.to_path_buf()
}

/// Identify the game in `root`. `epic_manifest_dir` is the Epic launcher's
/// manifest folder (`%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests`),
/// used only to look up an Epic game's display name.
pub fn identify(root: &Path, scan: &FolderScan, epic_manifest_dir: Option<&Path>) -> GameIdentity {
    let main_exe = crate::engine::find_main_exe(scan);
    let exe_info = main_exe.as_ref().and_then(|p| read_exe_info(&root.join(p)));

    let (store, store_name) = steam_manifest(root)
        .map(|(id, name)| (Store::Steam { app_id: id }, name))
        .or_else(|| gog_info(root).map(|(id, name)| (Store::Gog { game_id: id }, name)))
        .or_else(|| {
            epic_egstore(root).map(|epic| {
                let name = epic_manifest_dir.and_then(|dir| epic_display_name(dir, root, &epic));
                let store = Store::Epic {
                    namespace: epic.catalog_namespace,
                    item_id: epic.catalog_item_id,
                    app_name: epic.app_name,
                };
                (store, name)
            })
        })
        .or_else(|| steam_appid_txt(root).map(|id| (Store::Steam { app_id: id }, None)))
        .unwrap_or((Store::Unknown, None));

    let name_source_for_store = match store {
        Store::Steam { .. } => NameSource::SteamManifest,
        Store::Epic { .. } => NameSource::EpicManifest,
        Store::Gog { .. } => NameSource::GogInfo,
        Store::Unknown => NameSource::FolderName,
    };
    let exe_name = exe_info
        .as_ref()
        .and_then(|i| i.version.product_name.clone())
        .filter(|n| !is_generic_product_name(n));
    let folder_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());

    let (name, name_source) = match (store_name, exe_name) {
        (Some(n), _) => (n, name_source_for_store),
        (None, Some(n)) => (n, NameSource::Executable),
        (None, None) => (folder_name, NameSource::FolderName),
    };

    GameIdentity {
        name,
        name_source,
        root: root.to_path_buf(),
        store,
        main_exe,
        exe_info,
    }
}

/// Product names that engines put in every game's executable.
fn is_generic_product_name(name: &str) -> bool {
    let n = crate::data::normalize_name(name);
    matches!(
        n.as_str(),
        "" | "unity" | "unityplayer" | "unrealengine" | "godotengine" | "game" | "mygame"
    )
}

// ---------- Steam ----------

/// Find `steamapps/appmanifest_<id>.acf` whose `installdir` is this folder.
fn steam_manifest(root: &Path) -> Option<(u32, Option<String>)> {
    let install_dir = root.file_name()?.to_string_lossy().into_owned();
    let steamapps = root.parent()?.parent()?;
    if !steamapps
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
    {
        return None;
    }
    for entry in fs::read_dir(steamapps).ok()?.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if !(file_name.starts_with("appmanifest_") && file_name.ends_with(".acf")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let fields = parse_acf(&text);
        let dir_matches = fields.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("installdir") && v.eq_ignore_ascii_case(&install_dir)
        });
        if !dir_matches {
            continue;
        }
        let get = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v.clone())
        };
        let app_id = get("appid")?.parse().ok()?;
        return Some((app_id, get("name")));
    }
    None
}

/// Top-level `"key" "value"` pairs of a Steam KeyValues (.acf) file.
/// Nested blocks are skipped: only the AppState fields matter here.
pub(crate) fn parse_acf(text: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut depth = 0i32;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('{') {
            depth += 1;
            continue;
        }
        if line.starts_with('}') {
            depth -= 1;
            continue;
        }
        if depth != 1 {
            continue;
        }
        let tokens: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
        if let [key, value] = tokens.as_slice() {
            pairs.push((key.to_string(), value.replace("\\\\", "\\")));
        }
    }
    pairs
}

fn steam_appid_txt(root: &Path) -> Option<u32> {
    fs::read_to_string(root.join("steam_appid.txt"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

// ---------- GOG ----------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GogInfo {
    game_id: Option<String>,
    root_game_id: Option<String>,
    name: Option<String>,
}

/// `goggame-<id>.info` in the game folder. Prefers the base game over DLC files.
fn gog_info(root: &Path) -> Option<(String, Option<String>)> {
    let mut best: Option<(String, Option<String>)> = None;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !(name.starts_with("goggame-") && name.ends_with(".info")) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(info) = serde_json::from_str::<GogInfo>(&text) else {
            continue;
        };
        let Some(id) = info.game_id.clone() else {
            continue;
        };
        let is_base = info.root_game_id.as_deref().is_none_or(|r| r == id);
        if is_base || best.is_none() {
            best = Some((id, info.name));
            if is_base {
                break;
            }
        }
    }
    best
}

// ---------- Epic ----------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EpicMancpn {
    catalog_namespace: String,
    catalog_item_id: Option<String>,
    app_name: Option<String>,
}

/// `.egstore/*.mancpn` in the game folder: Epic's catalog IDs for the install.
fn epic_egstore(root: &Path) -> Option<EpicMancpn> {
    let egstore = root.join(".egstore");
    for entry in fs::read_dir(egstore).ok()?.flatten() {
        if entry
            .path()
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mancpn"))
            && let Ok(text) = fs::read_to_string(entry.path())
            && let Ok(m) = serde_json::from_str::<EpicMancpn>(&text)
        {
            return Some(m);
        }
    }
    None
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EpicItem {
    display_name: Option<String>,
    install_location: Option<String>,
    catalog_item_id: Option<String>,
}

/// The display name from the Epic launcher's `.item` manifest for this install.
fn epic_display_name(manifest_dir: &Path, root: &Path, epic: &EpicMancpn) -> Option<String> {
    for entry in fs::read_dir(manifest_dir).ok()?.flatten() {
        if !entry
            .path()
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("item"))
        {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(item) = serde_json::from_str::<EpicItem>(&text) else {
            continue;
        };
        let same_item =
            item.catalog_item_id.is_some() && item.catalog_item_id == epic.catalog_item_id;
        let same_place = item
            .install_location
            .as_deref()
            .is_some_and(|loc| same_path(Path::new(loc), root));
        if same_item || same_place {
            return item.display_name;
        }
    }
    None
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn parses_acf_top_level_fields() {
        let acf = r#""AppState"
{
	"appid"		"1145360"
	"name"		"Hades"
	"installdir"		"Hades"
	"UserConfig"
	{
		"language"		"english"
	}
}"#;
        let fields = parse_acf(acf);
        assert!(fields.contains(&("appid".into(), "1145360".into())));
        assert!(fields.contains(&("installdir".into(), "Hades".into())));
        assert!(!fields.iter().any(|(k, _)| k == "language"));
    }

    #[test]
    fn identifies_a_steam_game_from_a_subfolder() {
        let tmp = tempfile::tempdir().unwrap();
        let steamapps = tmp.path().join("SteamLibrary/steamapps");
        write(
            &steamapps.join("appmanifest_1145360.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"1145360\"\n\t\"name\"\t\t\"Hades\"\n\t\"installdir\"\t\t\"Hades\"\n}\n",
        );
        let game = steamapps.join("common/Hades");
        write(&game.join("x64/Hades.exe"), "MZ");

        let root = resolve_root(&game.join("x64"));
        assert_eq!(root, game);
        let id = identify(&root, &FolderScan::new(&root), None);
        assert_eq!(id.store, Store::Steam { app_id: 1145360 });
        assert_eq!(id.name, "Hades");
        assert_eq!(id.name_source, NameSource::SteamManifest);
    }

    #[test]
    fn identifies_a_gog_game() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Witcher");
        write(
            &root.join("goggame-1207664663.info"),
            r#"{"gameId":"1207664663","rootGameId":"1207664663","name":"The Witcher 3: Wild Hunt"}"#,
        );
        write(
            &root.join("goggame-1207664643.info"),
            r#"{"gameId":"1207664643","rootGameId":"1207664663","name":"Hearts of Stone"}"#,
        );
        let id = identify(&root, &FolderScan::new(&root), None);
        assert_eq!(
            id.store,
            Store::Gog {
                game_id: "1207664663".into()
            }
        );
        assert_eq!(id.name, "The Witcher 3: Wild Hunt");
    }

    #[test]
    fn identifies_an_epic_game_with_its_launcher_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Games/SomeGame");
        write(
            &root.join(".egstore/ABC.mancpn"),
            r#"{"FormatVersion":0,"AppName":"Fig","CatalogNamespace":"ns1","CatalogItemId":"item1"}"#,
        );
        let manifests = tmp.path().join("Manifests");
        write(
            &manifests.join("X.item"),
            r#"{"DisplayName":"Some Game","InstallLocation":"C:\\Games\\SomeGame","CatalogItemId":"item1"}"#,
        );
        let id = identify(&root, &FolderScan::new(&root), Some(&manifests));
        assert_eq!(id.name, "Some Game");
        assert!(matches!(id.store, Store::Epic { ref namespace, .. } if namespace == "ns1"));
    }

    #[test]
    fn store_serializes_for_the_ui() {
        let json = serde_json::to_value(Store::Steam { app_id: 7 }).unwrap();
        assert_eq!(json, serde_json::json!({"kind": "steam", "appId": 7}));
        let json = serde_json::to_value(Store::Gog {
            game_id: "1".into(),
        })
        .unwrap();
        assert_eq!(json, serde_json::json!({"kind": "gog", "gameId": "1"}));
    }

    #[test]
    fn falls_back_to_the_folder_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("Mystery Game");
        write(&root.join("readme.txt"), "hi");
        let id = identify(&root, &FolderScan::new(&root), None);
        assert_eq!(id.name, "Mystery Game");
        assert_eq!(id.store, Store::Unknown);
        assert!(!id.has_store_id());
    }
}
