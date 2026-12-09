//! The PvP guard: fixed rules that decide whether a game may get a trainer.
//!
//! The verdict comes only from the evidence below, never from an AI model.
//! The deny list always wins.

use serde::Serialize;

use crate::data::{ANTICHEAT_GAMES, DENY_LIST, ONLINE_MARKERS, SIGNATURES, normalize_name};
use crate::engine::EngineKind;
use crate::identify::{GameIdentity, NameSource, Store};
use crate::scan::FolderScan;
use crate::steam::{self, SteamLookup};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    Allowed,
    OfflineOnly,
    Blocked,
}

/// How a reason affected the verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Effect {
    Blocks,
    RequiresOffline,
    /// Context that did not change the verdict.
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    pub effect: Effect,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AntiCheatFile {
    pub anticheat: String,
    pub kernel: bool,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatasetMatch {
    pub name: String,
    pub anticheats: Vec<String>,
    /// "Steam app ID", "Epic namespace" or "name".
    pub matched_by: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DenyMatch {
    pub name: String,
    pub matched_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineMarkerHit {
    pub library: String,
    pub path: String,
}

/// Everything learned from the folder itself, without the network.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEvidence {
    pub deny: Option<DenyMatch>,
    pub anticheat_files: Vec<AntiCheatFile>,
    pub dataset: Option<DatasetMatch>,
    pub online_markers: Vec<OnlineMarkerHit>,
    pub scan_truncated: bool,
}

pub fn gather_local(id: &GameIdentity, scan: &FolderScan, engine: EngineKind) -> LocalEvidence {
    LocalEvidence {
        deny: deny_match(id, scan),
        anticheat_files: anticheat_files(scan),
        dataset: dataset_match(id),
        online_markers: online_markers(scan, engine),
        scan_truncated: scan.truncated,
    }
}

/// Names from a store manifest or the exe's version info are trusted for
/// name matching; a folder name is not.
fn trusted_name(id: &GameIdentity) -> Option<&str> {
    (id.name_source != NameSource::FolderName).then_some(id.name.as_str())
}

fn deny_match(id: &GameIdentity, scan: &FolderScan) -> Option<DenyMatch> {
    if let Some(app_id) = id.steam_app_id()
        && let Some(game) = DENY_LIST.iter().find(|g| g.steam.contains(&app_id))
    {
        return Some(DenyMatch {
            name: game.name.clone(),
            matched_by: format!("Steam app ID {app_id}"),
        });
    }
    for game in DENY_LIST.iter() {
        if let Some(exe) = game.exes.iter().find(|e| !scan.files_named(e).is_empty()) {
            return Some(DenyMatch {
                name: game.name.clone(),
                matched_by: format!("executable {exe}"),
            });
        }
    }
    let name = normalize_name(trusted_name(id)?);
    DENY_LIST
        .iter()
        .find(|g| normalize_name(&g.name) == name)
        .map(|g| DenyMatch {
            name: g.name.clone(),
            matched_by: "game name".into(),
        })
}

fn anticheat_files(scan: &FolderScan) -> Vec<AntiCheatFile> {
    let mut found = Vec::new();
    for sig in SIGNATURES.iter() {
        let dir = sig
            .dirs
            .iter()
            .find_map(|d| scan.dirs_named(d).first())
            .map(|p| format!("{}/", p.to_string_lossy().replace('\\', "/")));
        let file = || {
            sig.files
                .iter()
                .find_map(|f| scan.files_named(f).first())
                .map(|e| e.path.to_string_lossy().replace('\\', "/"))
        };
        if let Some(path) = dir.or_else(file) {
            found.push(AntiCheatFile {
                anticheat: sig.name.clone(),
                kernel: sig.kernel,
                path,
            });
        }
    }
    found
}

fn dataset_match(id: &GameIdentity) -> Option<DatasetMatch> {
    let (game, matched_by) = match &id.store {
        Store::Steam { app_id } => ANTICHEAT_GAMES
            .by_steam(*app_id)
            .map(|g| (g, "Steam app ID")),
        Store::Epic { namespace, .. } => ANTICHEAT_GAMES
            .by_epic(namespace)
            .map(|g| (g, "Epic namespace")),
        _ => None,
    }
    .or_else(|| {
        trusted_name(id)
            .and_then(|n| ANTICHEAT_GAMES.by_name(n))
            .map(|g| (g, "name"))
    })?;
    Some(DatasetMatch {
        name: game.name.clone(),
        anticheats: game.anticheats.clone(),
        matched_by,
    })
}

/// Largest metadata file searched for networking assembly names.
const MAX_METADATA: u64 = 256 * 1024 * 1024;

fn online_markers(scan: &FolderScan, engine: EngineKind) -> Vec<OnlineMarkerHit> {
    let mut hits = Vec::new();
    for marker in ONLINE_MARKERS.iter() {
        if let Some(entry) = marker
            .files
            .iter()
            .find_map(|f| scan.files_named(f).first())
        {
            hits.push(OnlineMarkerHit {
                library: marker.name.clone(),
                path: entry.path.to_string_lossy().replace('\\', "/"),
            });
        }
    }
    // IL2CPP games compile assemblies away; their names survive in the metadata.
    if engine == EngineKind::UnityIl2cpp
        && let Some(meta) = scan.files_named("global-metadata.dat").first()
        && meta.size <= MAX_METADATA
        && let Ok(bytes) = std::fs::read(scan.abs(&meta.path))
    {
        let meta_path = meta.path.to_string_lossy().replace('\\', "/");
        for marker in ONLINE_MARKERS.iter() {
            if hits.iter().any(|h| h.library == marker.name) {
                continue;
            }
            let hit = marker
                .files
                .iter()
                .find(|f| memchr::memmem::find(&bytes, f.as_bytes()).is_some());
            if let Some(file) = hit {
                hits.push(OnlineMarkerHit {
                    library: marker.name.clone(),
                    path: format!("{meta_path} (mentions {file})"),
                });
            }
        }
    }
    hits
}

/// Proof that the guard approved a game folder moments ago. Only
/// [`crate::authorize`] creates one, after checking the folder again, and
/// attaching to a process requires it.
#[derive(Debug, Clone)]
pub struct GuardToken {
    root: std::path::PathBuf,
    game: String,
    verdict: Verdict,
    anticheats: Vec<String>,
}

impl GuardToken {
    /// `None` for a blocked game.
    pub(crate) fn issue(
        id: &GameIdentity,
        local: &LocalEvidence,
        assessment: &Assessment,
    ) -> Option<GuardToken> {
        if assessment.verdict == Verdict::Blocked {
            return None;
        }
        let mut anticheats: Vec<String> = local
            .anticheat_files
            .iter()
            .map(|a| a.anticheat.clone())
            .collect();
        if let Some(ds) = &local.dataset {
            anticheats.extend(ds.anticheats.iter().cloned());
        }
        anticheats.sort();
        anticheats.dedup();
        Some(GuardToken {
            root: id.root.clone(),
            game: id.name.clone(),
            verdict: assessment.verdict,
            anticheats,
        })
    }

    /// The game's install folder. Only processes started from it may be attached.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    pub fn game(&self) -> &str {
        &self.game
    }

    pub fn verdict(&self) -> Verdict {
        self.verdict
    }

    /// Anti-cheats known to ship with the game.
    pub fn anticheats(&self) -> &[String] {
        &self.anticheats
    }
}

/// The guard's decision.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    pub verdict: Verdict,
    pub reasons: Vec<Reason>,
}

struct Builder {
    verdict: Verdict,
    reasons: Vec<Reason>,
}

impl Builder {
    fn block(&mut self, text: impl Into<String>) {
        self.verdict = Verdict::Blocked;
        self.reasons.push(Reason {
            effect: Effect::Blocks,
            text: text.into(),
        });
    }
    fn offline(&mut self, text: impl Into<String>) {
        self.verdict = self.verdict.max(Verdict::OfflineOnly);
        self.reasons.push(Reason {
            effect: Effect::RequiresOffline,
            text: text.into(),
        });
    }
    fn note(&mut self, text: impl Into<String>) {
        self.reasons.push(Reason {
            effect: Effect::Note,
            text: text.into(),
        });
    }
}

fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Apply the rules. Order: deny list, store categories, anti-cheat, online libraries.
pub fn evaluate(id: &GameIdentity, local: &LocalEvidence, steam: &SteamLookup) -> Assessment {
    let mut b = Builder {
        verdict: Verdict::Allowed,
        reasons: Vec::new(),
    };

    if let Some(deny) = &local.deny {
        b.block(format!(
            "{} is on the list of competitive and live-service games (matched by {}).",
            deny.name, deny.matched_by
        ));
        return Assessment {
            verdict: b.verdict,
            reasons: b.reasons,
        };
    }

    // Anti-cheat from files and from the dataset, merged.
    let mut anticheats: Vec<String> = local
        .anticheat_files
        .iter()
        .map(|a| a.anticheat.clone())
        .collect();
    if let Some(ds) = &local.dataset {
        for a in &ds.anticheats {
            if !anticheats.contains(a) {
                anticheats.push(a.clone());
            }
        }
    }

    // Store categories. `single_player` is None when unknown.
    let store = steam.info();
    let single_player = store.map(|s| s.has(steam::CAT_SINGLE_PLAYER));
    match steam {
        SteamLookup::Found { info, stale } => {
            if *stale {
                b.note("The Steam store could not be reached, so saved store data was used.");
            }
            if info.has(steam::CAT_MMO) {
                b.block("Steam lists it as a massively multiplayer game.");
            }
            let online_pvp = info.has(steam::CAT_ONLINE_PVP) || info.has(steam::CAT_LAN_PVP);
            let online_any = info.has(steam::CAT_MULTI_PLAYER)
                || online_pvp
                || info.has(steam::CAT_ONLINE_CO_OP)
                || info.has(steam::CAT_LAN_CO_OP)
                || info.has(steam::CAT_CROSS_PLATFORM_MP);
            if single_player == Some(false) && online_pvp {
                b.block("Steam lists online PvP and no single-player mode.");
            } else if single_player == Some(false) && online_any {
                b.block("Steam lists online multiplayer and no single-player mode, so there is no offline game to train.");
            } else if online_pvp {
                b.offline("Steam lists online PvP alongside single-player. Trainers work only in offline single-player.");
            } else if online_any {
                b.offline("Steam lists online multiplayer alongside single-player. Trainers work only in offline single-player.");
            }
            if info.has(steam::CAT_VAC) {
                b.offline("Steam lists Valve Anti-Cheat for this game.");
            }
        }
        SteamLookup::Unavailable { reason } => {
            b.note(format!(
                "Steam store data is unavailable ({reason}); the verdict uses only the game's files."
            ));
        }
        SteamLookup::NotSteam => {
            if id.has_store_id() {
                b.note("Not a Steam game, so the verdict uses the game's files and the anti-cheat list.");
            }
        }
    }

    if !anticheats.is_empty() {
        let names = list(&anticheats);
        if !id.has_store_id() {
            b.block(format!(
                "Anti-cheat ({names}) ships with a game that could not be identified."
            ));
        } else if single_player != Some(true) {
            b.block(format!(
                "Anti-cheat ({names}) ships with this game and no single-player mode could be confirmed."
            ));
        } else if single_player == Some(true) {
            b.offline(format!(
                "Anti-cheat ({names}) ships with this game. It must not be running while the trainer is attached."
            ));
        }
    }

    if !local.online_markers.is_empty() {
        let libs: Vec<String> = local
            .online_markers
            .iter()
            .map(|m| m.library.clone())
            .collect();
        let text = format!("The game includes online networking ({}).", list(&libs));
        if store.is_some() {
            // Store categories already decided online play; the library is context.
            b.note(text);
        } else {
            b.offline(format!("{text} Trainers work only while it is offline."));
        }
    }

    if local.scan_truncated {
        b.note("The folder is very large; only part of it was checked for anti-cheat files.");
    }

    if b.verdict == Verdict::Allowed {
        let basis = if store.is_some() {
            "Steam lists no online modes, and no anti-cheat or online networking was found."
        } else {
            "No anti-cheat or online networking was found in the game's files."
        };
        b.reasons.insert(
            0,
            Reason {
                effect: Effect::Note,
                text: basis.into(),
            },
        );
    }

    // Blocking reasons first, then offline, then notes.
    b.reasons.sort_by_key(|r| match r.effect {
        Effect::Blocks => 0,
        Effect::RequiresOffline => 1,
        Effect::Note => 2,
    });
    Assessment {
        verdict: b.verdict,
        reasons: b.reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steam::{Category, StoreInfo};
    use std::path::PathBuf;

    fn steam_game(app_id: u32, name: &str) -> GameIdentity {
        GameIdentity {
            name: name.into(),
            name_source: NameSource::SteamManifest,
            root: PathBuf::from("C:/Games/x"),
            store: Store::Steam { app_id },
            main_exe: None,
            exe_info: None,
        }
    }

    fn unknown_game() -> GameIdentity {
        GameIdentity {
            name: "Some Folder".into(),
            name_source: NameSource::FolderName,
            root: PathBuf::from("C:/Games/x"),
            store: Store::Unknown,
            main_exe: None,
            exe_info: None,
        }
    }

    fn store(app_id: u32, cats: &[u32]) -> SteamLookup {
        SteamLookup::Found {
            info: StoreInfo {
                app_id,
                name: "x".into(),
                app_type: "game".into(),
                categories: cats
                    .iter()
                    .map(|&id| Category {
                        id,
                        description: String::new(),
                    })
                    .collect(),
                fetched_at: 0,
            },
            stale: false,
        }
    }

    fn nothing() -> LocalEvidence {
        LocalEvidence {
            deny: None,
            anticheat_files: vec![],
            dataset: None,
            online_markers: vec![],
            scan_truncated: false,
        }
    }

    fn eac() -> AntiCheatFile {
        AntiCheatFile {
            anticheat: "Easy Anti-Cheat".into(),
            kernel: true,
            path: "EasyAntiCheat/".into(),
        }
    }

    #[test]
    fn single_player_only_is_allowed() {
        let a = evaluate(
            &steam_game(1145360, "Hades"),
            &nothing(),
            &store(1145360, &[2, 22]),
        );
        assert_eq!(a.verdict, Verdict::Allowed);
    }

    #[test]
    fn deny_list_wins_over_everything() {
        let mut local = nothing();
        local.deny = Some(DenyMatch {
            name: "Counter-Strike 2".into(),
            matched_by: "Steam app ID 730".into(),
        });
        let a = evaluate(&steam_game(730, "CS2"), &local, &store(730, &[2]));
        assert_eq!(a.verdict, Verdict::Blocked);
    }

    #[test]
    fn mixed_single_and_online_pvp_is_offline_only() {
        // Elden Ring's real categories.
        let a = evaluate(
            &steam_game(1245620, "ELDEN RING"),
            &nothing(),
            &store(1245620, &[2, 1, 49, 36, 9, 38]),
        );
        assert_eq!(a.verdict, Verdict::OfflineOnly);
    }

    #[test]
    fn online_only_and_mmo_are_blocked() {
        let pvp_only = evaluate(&steam_game(1, "x"), &nothing(), &store(1, &[1, 49, 36]));
        assert_eq!(pvp_only.verdict, Verdict::Blocked);
        let coop_only = evaluate(&steam_game(1, "x"), &nothing(), &store(1, &[1, 9, 38]));
        assert_eq!(coop_only.verdict, Verdict::Blocked);
        let mmo = evaluate(&steam_game(1, "x"), &nothing(), &store(1, &[2, 1, 20]));
        assert_eq!(mmo.verdict, Verdict::Blocked);
    }

    #[test]
    fn anticheat_with_single_player_is_offline_only() {
        let mut local = nothing();
        local.anticheat_files.push(eac());
        let a = evaluate(&steam_game(1, "x"), &local, &store(1, &[2]));
        assert_eq!(a.verdict, Verdict::OfflineOnly);
    }

    #[test]
    fn anticheat_in_an_unidentified_game_is_blocked() {
        let mut local = nothing();
        local.anticheat_files.push(eac());
        let a = evaluate(&unknown_game(), &local, &SteamLookup::NotSteam);
        assert_eq!(a.verdict, Verdict::Blocked);
    }

    #[test]
    fn anticheat_without_store_data_is_blocked() {
        let mut local = nothing();
        local.anticheat_files.push(eac());
        let lookup = SteamLookup::Unavailable {
            reason: "offline".into(),
        };
        let a = evaluate(&steam_game(1, "x"), &local, &lookup);
        assert_eq!(a.verdict, Verdict::Blocked);
    }

    #[test]
    fn networking_library_without_store_data_is_offline_only() {
        let mut local = nothing();
        local.online_markers.push(OnlineMarkerHit {
            library: "Mirror".into(),
            path: "Game_Data/Managed/Mirror.dll".into(),
        });
        let a = evaluate(&unknown_game(), &local, &SteamLookup::NotSteam);
        assert_eq!(a.verdict, Verdict::OfflineOnly);
        // With store data saying single-player only, the library is only a note.
        let a = evaluate(&steam_game(1, "x"), &local, &store(1, &[2]));
        assert_eq!(a.verdict, Verdict::Allowed);
    }

    #[test]
    fn reasons_put_blocking_first() {
        let mut local = nothing();
        local.anticheat_files.push(eac());
        local.scan_truncated = true;
        let a = evaluate(&unknown_game(), &local, &SteamLookup::NotSteam);
        assert_eq!(a.reasons[0].effect, Effect::Blocks);
        assert_eq!(a.reasons.last().unwrap().effect, Effect::Note);
    }

    #[test]
    fn lists_read_naturally() {
        assert_eq!(list(&["A".into()]), "A");
        assert_eq!(list(&["A".into(), "B".into(), "C".into()]), "A, B and C");
    }
}
