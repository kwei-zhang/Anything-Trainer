//! Tauri shell of Anything-Trainer: wires the Rust crates to the React UI.

use serde::Serialize;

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

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![get_app_info])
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
