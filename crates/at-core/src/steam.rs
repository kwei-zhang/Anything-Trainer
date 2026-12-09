//! Steam store categories for a game, fetched from the public `appdetails`
//! endpoint and cached on disk.
//!
//! Category IDs were checked against live responses on 2026-12-09
//! (Counter-Strike 2, Elden Ring, Hades, Stardew Valley, Rust, Path of Exile).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const CAT_MULTI_PLAYER: u32 = 1;
pub const CAT_SINGLE_PLAYER: u32 = 2;
pub const CAT_VAC: u32 = 8;
pub const CAT_CO_OP: u32 = 9;
pub const CAT_MMO: u32 = 20;
pub const CAT_CROSS_PLATFORM_MP: u32 = 27;
pub const CAT_ONLINE_PVP: u32 = 36;
pub const CAT_SPLIT_SCREEN_PVP: u32 = 37;
pub const CAT_ONLINE_CO_OP: u32 = 38;
pub const CAT_LAN_PVP: u32 = 47;
pub const CAT_LAN_CO_OP: u32 = 48;
pub const CAT_PVP: u32 = 49;

/// Cached entries younger than this are used without asking Steam again.
pub const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Category {
    pub id: u32,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreInfo {
    pub app_id: u32,
    pub name: String,
    /// "game", "dlc", "demo", ...
    pub app_type: String,
    pub categories: Vec<Category>,
    /// Unix seconds when Steam was asked.
    pub fetched_at: u64,
}

impl StoreInfo {
    pub fn has(&self, id: u32) -> bool {
        self.categories.iter().any(|c| c.id == id)
    }
}

/// What the Steam lookup produced.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum SteamLookup {
    /// The game has no Steam app ID.
    NotSteam,
    Found {
        info: StoreInfo,
        /// True when Steam could not be reached and an older cached copy was used.
        stale: bool,
    },
    /// Steam could not be reached (or does not list the app) and nothing is cached.
    Unavailable { reason: String },
}

impl SteamLookup {
    pub fn info(&self) -> Option<&StoreInfo> {
        match self {
            SteamLookup::Found { info, .. } => Some(info),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct AppDetailsEntry {
    success: bool,
    data: Option<AppDetailsData>,
}

#[derive(Deserialize)]
struct AppDetailsData {
    #[serde(rename = "type", default)]
    app_type: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    categories: Vec<Category>,
}

/// Parse an `appdetails` response body for one app.
pub fn parse_appdetails(app_id: u32, body: &str, fetched_at: u64) -> Result<StoreInfo, String> {
    let map: std::collections::HashMap<String, AppDetailsEntry> =
        serde_json::from_str(body).map_err(|e| format!("unexpected Steam response: {e}"))?;
    let entry = map
        .get(&app_id.to_string())
        .ok_or("Steam response did not include this app")?;
    match (&entry.success, &entry.data) {
        (true, Some(data)) => Ok(StoreInfo {
            app_id,
            name: data.name.clone(),
            app_type: data.app_type.clone(),
            categories: data.categories.clone(),
            fetched_at,
        }),
        _ => Err("Steam does not list this app in its store".into()),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Looks up Steam categories, using `cache_dir` to avoid repeat requests.
pub struct SteamClient {
    http: reqwest::Client,
    cache_dir: Option<PathBuf>,
    base_url: String,
}

impl SteamClient {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("Anything-Trainer/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default();
        SteamClient {
            http,
            cache_dir,
            base_url: "https://store.steampowered.com".into(),
        }
    }

    fn cache_path(&self, app_id: u32) -> Option<PathBuf> {
        self.cache_dir
            .as_ref()
            .map(|d| d.join(format!("steam-appdetails-{app_id}.json")))
    }

    fn read_cache(&self, app_id: u32) -> Option<StoreInfo> {
        let text = std::fs::read_to_string(self.cache_path(app_id)?).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn write_cache(&self, info: &StoreInfo) {
        if let Some(path) = self.cache_path(info.app_id) {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(text) = serde_json::to_string(info) {
                let _ = std::fs::write(path, text);
            }
        }
    }

    pub async fn lookup(&self, app_id: Option<u32>) -> SteamLookup {
        let Some(app_id) = app_id else {
            return SteamLookup::NotSteam;
        };
        let cached = self.read_cache(app_id);
        if let Some(info) = &cached
            && now().saturating_sub(info.fetched_at) < CACHE_TTL.as_secs()
        {
            return SteamLookup::Found {
                info: info.clone(),
                stale: false,
            };
        }
        match self.fetch(app_id).await {
            Ok(info) => {
                self.write_cache(&info);
                SteamLookup::Found { info, stale: false }
            }
            Err(reason) => match cached {
                Some(info) => SteamLookup::Found { info, stale: true },
                None => SteamLookup::Unavailable { reason },
            },
        }
    }

    async fn fetch(&self, app_id: u32) -> Result<StoreInfo, String> {
        let url = format!(
            "{}/api/appdetails?appids={app_id}&filters=basic,categories&l=english",
            self.base_url
        );
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|e| format!("could not reach the Steam store ({e})"))?;
        if !response.status().is_success() {
            return Err(format!("the Steam store answered {}", response.status()));
        }
        let body = response
            .text()
            .await
            .map_err(|e| format!("could not read the Steam response ({e})"))?;
        parse_appdetails(app_id, &body, now())
    }
}

/// Default cache folder under an app data directory.
pub fn cache_dir_in(app_data: &Path) -> PathBuf {
    app_data.join("cache").join("steam")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ELDEN_RING: &str = r#"{"1245620":{"success":true,"data":{"type":"game","name":"ELDEN RING","steam_appid":1245620,"categories":[{"id":2,"description":"Single-player"},{"id":1,"description":"Multi-player"},{"id":49,"description":"PvP"},{"id":36,"description":"Online PvP"},{"id":9,"description":"Co-op"},{"id":38,"description":"Online Co-op"}]}}}"#;

    #[test]
    fn parses_categories() {
        let info = parse_appdetails(1245620, ELDEN_RING, 1).unwrap();
        assert_eq!(info.name, "ELDEN RING");
        assert!(info.has(CAT_SINGLE_PLAYER));
        assert!(info.has(CAT_ONLINE_PVP));
        assert!(!info.has(CAT_MMO));
    }

    #[test]
    fn unlisted_app_is_an_error() {
        let body = r#"{"999":{"success":false}}"#;
        assert!(parse_appdetails(999, body, 1).is_err());
        assert!(parse_appdetails(1, body, 1).is_err());
    }

    #[test]
    fn uses_a_fresh_cache_without_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = SteamClient::new(Some(tmp.path().to_path_buf()));
        // An unreachable address proves no request is made.
        client.base_url = "http://127.0.0.1:9".into();
        let mut info = parse_appdetails(1245620, ELDEN_RING, now()).unwrap();
        client.write_cache(&info);

        let rt = tokio_test_runtime();
        let found = rt.block_on(client.lookup(Some(1245620)));
        assert!(matches!(found, SteamLookup::Found { stale: false, .. }));

        // An expired entry is still used, marked stale, when Steam is unreachable.
        info.fetched_at = 0;
        client.write_cache(&info);
        let found = rt.block_on(client.lookup(Some(1245620)));
        assert!(matches!(found, SteamLookup::Found { stale: true, .. }));

        let missing = rt.block_on(client.lookup(Some(42)));
        assert!(matches!(missing, SteamLookup::Unavailable { .. }));
        assert!(matches!(
            rt.block_on(client.lookup(None)),
            SteamLookup::NotSteam
        ));
    }

    /// Talks to the real Steam store: `cargo test -p at-core -- --ignored`.
    #[test]
    #[ignore = "needs the network"]
    fn live_lookup() {
        let client = SteamClient::new(None);
        let found = tokio_test_runtime().block_on(client.lookup(Some(1245620)));
        let info = found.info().expect("Steam answered");
        assert!(info.has(CAT_SINGLE_PLAYER) && info.has(CAT_ONLINE_PVP));
    }

    fn tokio_test_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }
}
