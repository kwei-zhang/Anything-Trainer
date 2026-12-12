//! Tauri shell of Anything-Trainer: wires the Rust crates to the React UI.

mod ai;
mod buildlog;
mod overlay;
mod trainer;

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
pub(crate) fn epic_manifest_dir() -> Option<PathBuf> {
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
    let shortcuts = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, shortcut, event| trainer::on_hotkey(app, shortcut, event.state()))
        .build();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(shortcuts)
        .manage(trainer::TrainerState::default())
        .setup(|app| {
            let cache = app.path().app_cache_dir().ok().map(|dir| dir.join("steam"));
            app.manage(SteamClient::new(cache));
            let config = app.path().app_config_dir()?;
            let data = app.path().app_data_dir()?;
            app.manage(overlay::OverlayState::load(config.clone()));
            overlay::start(app.handle());
            app.manage(ai::AiState::load(config, data));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            analyze_game_folder,
            trainer::list_game_processes,
            trainer::find_game_process,
            ai::ai_pick_process,
            trainer::attach_to_process,
            trainer::detach_session,
            trainer::session_state,
            trainer::scan_first,
            trainer::scan_next,
            trainer::scan_reset,
            trainer::scan_results,
            trainer::read_values,
            trainer::write_value,
            trainer::read_bytes,
            trainer::table_list,
            trainer::table_add_value,
            trainer::table_add_patch,
            trainer::table_rename,
            trainer::table_remove,
            trainer::table_set_active,
            trainer::table_set_hotkey,
            trainer::pending_list,
            trainer::save_edit_apply,
            trainer::save_edit_undo,
            trainer::find_value_scan,
            trainer::find_value_reset,
            trainer::list_modules,
            trainer::pattern_scan,
            trainer::offline_lock_status,
            trainer::set_offline_lock,
            ai::ai_settings,
            ai::ai_save_provider,
            ai::ai_set_key,
            ai::ai_delete_key,
            ai::ai_list_models,
            ai::ai_test_model,
            ai::agent_start,
            ai::agent_send,
            ai::agent_answer,
            ai::agent_stop,
            ai::agent_reset,
            ai::agent_state,
            ai::profiles_list,
            ai::profile_apply,
            ai::repair_broken,
            ai::repair_keep,
            ai::ct_read,
            ai::ct_add,
            ai::ct_export,
            ai::profile_delete,
            overlay::overlay_settings,
            overlay::overlay_set,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Anything-Trainer")
        .run(|app, event| match event {
            // Undo every patch before the process ends.
            tauri::RunEvent::Exit => trainer::shutdown(app),
            // The overlay window alone doesn't keep the app running.
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } if label == "main" => app.exit(0),
            _ => {}
        });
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
