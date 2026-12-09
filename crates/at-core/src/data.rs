//! Reference data bundled from the repository's `data/` folder.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct AntiCheatSignature {
    pub name: String,
    pub kernel: bool,
    pub dirs: Vec<String>,
    pub files: Vec<String>,
    /// The anti-cheat's own process names.
    #[serde(default)]
    pub processes: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct OnlineMarker {
    pub name: String,
    pub files: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct DeniedGame {
    pub name: String,
    pub steam: Vec<u32>,
    pub exes: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct AntiCheatGame {
    pub name: String,
    #[serde(default)]
    pub steam: Option<u32>,
    #[serde(default)]
    pub epic: Option<String>,
    pub anticheats: Vec<String>,
}

#[derive(Deserialize)]
struct SignatureFile {
    anticheats: Vec<AntiCheatSignature>,
}

#[derive(Deserialize)]
struct MarkerFile {
    markers: Vec<OnlineMarker>,
}

#[derive(Deserialize)]
struct DenyFile {
    games: Vec<DeniedGame>,
}

#[derive(Deserialize)]
struct AntiCheatGamesFile {
    games: Vec<AntiCheatGame>,
}

pub static SIGNATURES: LazyLock<Vec<AntiCheatSignature>> = LazyLock::new(|| {
    serde_json::from_str::<SignatureFile>(include_str!("../../../data/anticheat-signatures.json"))
        .expect("data/anticheat-signatures.json is valid")
        .anticheats
});

pub static ONLINE_MARKERS: LazyLock<Vec<OnlineMarker>> = LazyLock::new(|| {
    serde_json::from_str::<MarkerFile>(include_str!("../../../data/online-markers.json"))
        .expect("data/online-markers.json is valid")
        .markers
});

pub static DENY_LIST: LazyLock<Vec<DeniedGame>> = LazyLock::new(|| {
    serde_json::from_str::<DenyFile>(include_str!("../../../data/deny-list.json"))
        .expect("data/deny-list.json is valid")
        .games
});

/// The AreWeAntiCheatYet snapshot, indexed for lookup.
pub struct AntiCheatIndex {
    games: Vec<AntiCheatGame>,
    by_steam: HashMap<u32, usize>,
    by_epic: HashMap<String, usize>,
    by_name: HashMap<String, usize>,
}

impl AntiCheatIndex {
    pub fn by_steam(&self, app_id: u32) -> Option<&AntiCheatGame> {
        self.by_steam.get(&app_id).map(|&i| &self.games[i])
    }

    pub fn by_epic(&self, namespace: &str) -> Option<&AntiCheatGame> {
        self.by_epic.get(namespace).map(|&i| &self.games[i])
    }

    pub fn by_name(&self, name: &str) -> Option<&AntiCheatGame> {
        self.by_name
            .get(&normalize_name(name))
            .map(|&i| &self.games[i])
    }

    pub fn len(&self) -> usize {
        self.games.len()
    }

    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }
}

pub static ANTICHEAT_GAMES: LazyLock<AntiCheatIndex> = LazyLock::new(|| {
    let games = serde_json::from_str::<AntiCheatGamesFile>(include_str!(
        "../../../data/anticheat-games.json"
    ))
    .expect("data/anticheat-games.json is valid")
    .games;
    let mut index = AntiCheatIndex {
        by_steam: HashMap::new(),
        by_epic: HashMap::new(),
        by_name: HashMap::new(),
        games: Vec::new(),
    };
    for (i, game) in games.iter().enumerate() {
        if let Some(id) = game.steam {
            index.by_steam.entry(id).or_insert(i);
        }
        if let Some(ns) = &game.epic {
            index.by_epic.entry(ns.clone()).or_insert(i);
        }
        index.by_name.entry(normalize_name(&game.name)).or_insert(i);
    }
    index.games = games;
    index
});

/// Lower-case letters and digits only, so "ELDEN RING™" matches "Elden Ring".
pub fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_data_loads() {
        assert!(SIGNATURES.len() >= 10);
        assert!(ONLINE_MARKERS.len() >= 5);
        assert!(DENY_LIST.len() >= 30);
        assert!(ANTICHEAT_GAMES.len() > 1000);
    }

    #[test]
    fn deny_list_steam_ids_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for game in DENY_LIST.iter() {
            for id in &game.steam {
                assert!(seen.insert(*id), "duplicate Steam id {id} ({})", game.name);
            }
        }
    }

    #[test]
    fn anticheat_index_finds_by_id_and_name() {
        let halo = ANTICHEAT_GAMES
            .by_steam(976730)
            .expect("Halo MCC is listed");
        assert!(halo.anticheats.iter().any(|a| a == "Easy Anti-Cheat"));
        assert!(
            ANTICHEAT_GAMES.by_epic("fn").is_some(),
            "Fortnite by Epic namespace"
        );
        assert!(
            ANTICHEAT_GAMES
                .by_name("halo: the master chief collection")
                .is_some()
        );
    }

    #[test]
    fn names_normalize() {
        assert_eq!(normalize_name("ELDEN RING™"), "eldenring");
        assert_eq!(normalize_name("Hunt: Showdown 1896"), "huntshowdown1896");
    }
}
