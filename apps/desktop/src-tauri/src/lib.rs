//! Tauri shell of Anything-Trainer: wires the Rust crates to the React UI.

use std::path::PathBuf;

use at_core::steam::SteamClient;
use at_core::{GameReport, inspect_folder};
use serde::Serialize;
use tauri::Manager;

/// Build facts shown on the About page.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: &'static str,
    pub core_version: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub memory_backend: &'static str,
}

pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        core_version: at_core::VERSION,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        memory_backend: at_mem::backend_name(),
    }
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    app_info()
}

/// Where the Epic Games launcher keeps its install manifests.
fn epic_manifest_dir() -> Option<PathBuf> {
    let program_data = std::env::var_os("ProgramData")?;
    let dir = PathBuf::from(program_data).join(r"Epic\EpicGamesLauncher\Data\Manifests");
    dir.is_dir().then_some(dir)
}

/// Identify the game in `path`, detect its engine and run the PvP guard.
#[tauri::command]
async fn analyze_game_folder(
    path: PathBuf,
    steam: tauri::State<'_, SteamClient>,
) -> Result<GameReport, String> {
    let findings = tauri::async_runtime::spawn_blocking(move || {
        inspect_folder(&path, epic_manifest_dir().as_deref())
    })
    .await
    .map_err(|e| format!("The folder check stopped unexpectedly: {e}"))??;
    Ok(at_core::assess(findings, &steam).await)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let cache = app.path().app_cache_dir().ok().map(|dir| dir.join("steam"));
            app.manage(SteamClient::new(cache));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_app_info, analyze_game_folder])
        .run(tauri::generate_context!())
        .expect("error while running Anything-Trainer");
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_info_serializes_in_camel_case() {
        let json = serde_json::to_value(super::app_info()).unwrap();
        assert_eq!(json["coreVersion"], at_core::VERSION);
        assert!(json["memoryBackend"].is_string());
    }
}
