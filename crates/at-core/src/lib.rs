//! Platform-neutral core of Anything-Trainer.
//!
//! Game identification ([`identify`]), engine detection ([`engine`]) and the
//! PvP guard ([`guard`]), fed by one walk over the game folder ([`scan`]) and
//! the bundled reference data ([`data`]); and the memory tools that work on
//! any [`memory::MemorySource`]: value scans ([`scanner`]), byte patterns
//! ([`pattern`]) and the patch journal ([`patch`]). Nothing here touches a
//! live process, so all of it is testable on any OS.

pub mod code;
pub mod ct;
pub mod data;
pub mod engine;
pub mod exports;
pub mod guard;
pub mod identify;
pub mod memory;
pub mod patch;
pub mod pattern;
pub mod pe;
pub mod pick;
pub mod profile;
pub mod repair;
pub mod saves;
pub mod scan;
pub mod scanner;
pub mod steam;
pub mod symbols;
pub mod unity;
pub mod unreal;
pub mod value;

use std::path::{Path, PathBuf};

use serde::Serialize;

use engine::EngineInfo;
use guard::{Assessment, GuardToken, LocalEvidence};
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

/// Check `folder` again from scratch and, unless the game is blocked, issue
/// the token that attaching requires. Every attach goes through here, so a
/// verdict is never reused from an earlier check.
pub async fn authorize(
    folder: &Path,
    epic_manifest_dir: Option<&Path>,
    steam: &SteamClient,
) -> Result<(GameReport, Option<GuardToken>), String> {
    let folder = folder.to_path_buf();
    let epic = epic_manifest_dir.map(Path::to_path_buf);
    // The walk is blocking I/O; keep it off the async executor.
    let findings = std::thread::spawn(move || inspect_folder(&folder, epic.as_deref()))
        .join()
        .map_err(|_| "The folder check stopped unexpectedly.".to_string())??;
    let report = assess(findings, steam).await;
    let token = GuardToken::issue(
        &report.findings.identity,
        &report.findings.local,
        &report.assessment,
    );
    Ok((report, token))
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
