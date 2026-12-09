//! Platform-neutral core of Anything-Trainer.
//!
//! Phase 1 contents: game identification ([`identify`]), engine detection
//! ([`engine`]) and the PvP guard ([`guard`]), fed by a single walk over the
//! game folder ([`scan`]) and the bundled reference data ([`data`]). Nothing
//! here touches a live process, so all of it is testable on any OS.

pub mod data;
pub mod engine;
pub mod guard;
pub mod identify;
pub mod pe;
pub mod scan;
pub mod steam;

use std::path::{Path, PathBuf};

use serde::Serialize;

use engine::EngineInfo;
use guard::{Assessment, LocalEvidence};
use identify::GameIdentity;
use steam::{SteamClient, SteamLookup};

/// Version of the core crate, shown on the app's About page.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the folder holds, learned without the network.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderFindings {
    pub picked: PathBuf,
    pub identity: GameIdentity,
    pub engine: EngineInfo,
    pub local: LocalEvidence,
}

/// Everything shown for a game: who it is, its engine and the guard's verdict.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameReport {
    #[serde(flatten)]
    pub findings: FolderFindings,
    pub steam: SteamLookup,
    pub assessment: Assessment,
}

/// Walk the folder, identify the game and its engine, and collect local
/// guard evidence. Blocking file I/O: run it off the UI thread.
pub fn inspect_folder(
    picked: &Path,
    epic_manifest_dir: Option<&Path>,
) -> Result<FolderFindings, String> {
    if !picked.is_dir() {
        return Err(format!("{} is not a folder.", picked.display()));
    }
    let root = identify::resolve_root(picked);
    let scan = scan::FolderScan::new(&root);
    let identity = identify::identify(&root, &scan, epic_manifest_dir);
    let engine = engine::detect_engine(&scan, identity.main_exe.as_deref());
    if identity.main_exe.is_none() && engine.kind == engine::EngineKind::Native {
        return Err(format!(
            "No game executable was found in {}. Pick the folder the game is installed in.",
            root.display()
        ));
    }
    let local = guard::gather_local(&identity, &scan, engine.kind);
    Ok(FolderFindings {
        picked: picked.to_path_buf(),
        identity,
        engine,
        local,
    })
}

/// Add store data and apply the guard rules.
pub async fn assess(findings: FolderFindings, steam: &SteamClient) -> GameReport {
    let lookup = steam.lookup(findings.identity.steam_app_id()).await;
    let assessment = guard::evaluate(&findings.identity, &findings.local, &lookup);
    GameReport {
        findings,
        steam: lookup,
        assessment,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
