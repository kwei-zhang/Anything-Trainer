//! Trainer profiles: saved cheats for one game, as plain JSON data.
//!
//! A profile holds no scripts. Each cheat names one declarative
//! implementation that the runtime knows how to apply and undo, and it is
//! only ever applied through an attached session, which the PvP guard
//! checked first.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::identify::GameIdentity;
use crate::memory::{MemorySource, Module};
use crate::pattern::{self, Pattern, Scope};
use crate::value::{format_address, format_hex_bytes, parse_hex_bytes};

pub const SCHEMA: u32 = 1;
/// Longest patch a cheat may apply.
pub const MAX_PATCH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub schema: u32,
    pub id: String,
    pub game: ProfileGame,
    pub cheats: Vec<Cheat>,
    /// Provider and model that built it, for the record.
    #[serde(default)]
    pub created_with: Option<String>,
    /// Seconds since 1970.
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileGame {
    pub name: String,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    /// Main executable's file name.
    pub exe: String,
    /// Main executable's size when the profile was made: a different size
    /// means a different game version.
    #[serde(default)]
    pub exe_size: Option<u64>,
    #[serde(default)]
    pub engine: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cheat {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    pub implementation: Implementation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Implementation {
    /// Replace code found by a byte pattern inside a module.
    #[serde(rename_all = "camelCase")]
    AobPatch {
        module: String,
        pattern: String,
        /// From the pattern's start to the first patched byte.
        #[serde(default)]
        offset: i64,
        /// Bytes expected there before patching, as hex.
        original: String,
        /// Bytes written while the cheat is on, as hex.
        patched: String,
    },
}

/// A cheat located in the running game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub address: u64,
    pub original: Vec<u8>,
    pub patched: Vec<u8>,
}

impl Cheat {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("A cheat needs a name.".into());
        }
        match &self.implementation {
            Implementation::AobPatch {
                module,
                pattern,
                original,
                patched,
                ..
            } => {
                if module.trim().is_empty() {
                    return Err(format!(
                        "“{}” doesn't say which module to patch.",
                        self.name
                    ));
                }
                Pattern::parse(pattern)?;
                let original = parse_hex_bytes(original)?;
                let patched = parse_hex_bytes(patched)?;
                if patched.is_empty() || patched.len() > MAX_PATCH {
                    return Err(format!(
                        "“{}” must patch 1 to {MAX_PATCH} bytes.",
                        self.name
                    ));
                }
                if original.len() != patched.len() {
                    return Err(format!(
                        "“{}” has {} original bytes for {} patched bytes.",
                        self.name,
                        original.len(),
                        patched.len()
                    ));
                }
                if original == patched {
                    return Err(format!("“{}” doesn't change anything.", self.name));
                }
                Ok(())
            }
        }
    }

    /// Find the cheat in the running game, checking the bytes there are
    /// the ones it was made for.
    pub fn resolve(&self, mem: &dyn MemorySource, modules: &[Module]) -> Result<Resolved, String> {
        self.validate()?;
        let Implementation::AobPatch {
            module,
            pattern,
            offset,
            original,
            patched,
        } = &self.implementation;
        let m = modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(module))
            .ok_or_else(|| {
                format!(
                    "{module} isn't loaded in the game, so “{}” can't be found.",
                    self.name
                )
            })?;
        let found = pattern::scan(mem, &Pattern::parse(pattern)?, Scope::Module(m), modules)?;
        let at = match found.as_slice() {
            [one] => one.address,
            [] => {
                return Err(format!(
                    "“{}” wasn't found in {module}. The game may have been updated since the trainer was made.",
                    self.name
                ));
            }
            many => {
                return Err(format!(
                    "“{}” matches {} places in {module}, so it can't be applied safely.",
                    self.name,
                    many.len()
                ));
            }
        };
        let address = at
            .checked_add_signed(*offset)
            .ok_or("The cheat's offset is out of range.")?;
        let original = parse_hex_bytes(original)?;
        let patched = parse_hex_bytes(patched)?;
        let mut now = vec![0u8; original.len()];
        mem.read(address, &mut now)?;
        if now != original {
            return Err(format!(
                "The code for “{}” at {} is {} instead of {}. The game may have been updated.",
                self.name,
                format_address(address),
                format_hex_bytes(&now),
                format_hex_bytes(&original)
            ));
        }
        Ok(Resolved {
            address,
            original,
            patched,
        })
    }
}

impl Profile {
    pub fn new(game: ProfileGame, created_with: Option<String>) -> Profile {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Profile {
            schema: SCHEMA,
            id: format!("{}-{created_at}", slug(&game.name)),
            game,
            cheats: Vec::new(),
            created_with,
            created_at,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!(
                "This trainer uses format {}, but this version of Anything Trainer reads format {SCHEMA}.",
                self.schema
            ));
        }
        if !valid_id(&self.id) {
            return Err("The trainer's id may only use letters, digits, '-' and '_'.".into());
        }
        if self.cheats.is_empty() {
            return Err("The trainer has no cheats.".into());
        }
        for c in &self.cheats {
            c.validate()?;
        }
        Ok(())
    }

    /// Whether this profile was made for `identity`'s game.
    pub fn matches(&self, identity: &GameIdentity) -> bool {
        if let (Some(a), Some(b)) = (self.game.steam_app_id, identity.steam_app_id()) {
            return a == b;
        }
        let exe = identity
            .main_exe
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        exe.is_some_and(|e| e.eq_ignore_ascii_case(&self.game.exe))
    }

    /// The cheat's id is unique within the profile.
    pub fn add_cheat(&mut self, mut cheat: Cheat) -> Result<(), String> {
        cheat.validate()?;
        let base = slug(&cheat.name);
        let mut id = base.clone();
        let mut n = 2;
        while self.cheats.iter().any(|c| c.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        cheat.id = id;
        self.cheats.push(cheat);
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// "Infinite Gold!" -> "infinite-gold".
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    let out: String = out.chars().take(40).collect();
    if out.is_empty() {
        "trainer".into()
    } else {
        out
    }
}

/// Profiles saved as `<dir>/<id>.json`.
pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ProfileStore { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        if !valid_id(id) {
            return Err("That isn't a valid trainer id.".into());
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    /// Every readable profile, newest first. Unreadable files are skipped.
    pub fn list(&self) -> Vec<Profile> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<Profile> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .filter_map(|text| serde_json::from_str::<Profile>(&text).ok())
            .filter(|p| p.validate().is_ok())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn load(&self, id: &str) -> Result<Profile, String> {
        let text = fs::read_to_string(self.path(id)?)
            .map_err(|e| format!("Couldn't read the trainer: {e}"))?;
        let profile: Profile =
            serde_json::from_str(&text).map_err(|e| format!("The trainer file is damaged: {e}"))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Write atomically: a crash never leaves half a file.
    pub fn save(&self, profile: &Profile) -> Result<(), String> {
        profile.validate()?;
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("Couldn't create the trainers folder: {e}"))?;
        let path = self.path(&profile.id)?;
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
        fs::write(&tmp, text).map_err(|e| format!("Couldn't save the trainer: {e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("Couldn't save the trainer: {e}"))
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        fs::remove_file(self.path(id)?).map_err(|e| format!("Couldn't delete the trainer: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identify::{NameSource, Store};
    use crate::memory::FakeMemory;

    fn game() -> ProfileGame {
        ProfileGame {
            name: "Dummy Game".into(),
            steam_app_id: None,
            exe: "dummy-game.exe".into(),
            exe_size: Some(1234),
            engine: Some("Native".into()),
        }
    }

    fn cheat(name: &str, pattern: &str, offset: i64, original: &str, patched: &str) -> Cheat {
        Cheat {
            id: String::new(),
            name: name.into(),
            description: String::new(),
            hotkey: None,
            implementation: Implementation::AobPatch {
                module: "dummy-game.exe".into(),
                pattern: pattern.into(),
                offset,
                original: original.into(),
                patched: patched.into(),
            },
        }
    }

    const BASE: u64 = 0x1_4000_0000;

    fn memory() -> (FakeMemory, Vec<Module>) {
        let mem = FakeMemory::new();
        let mut code = vec![0xCCu8; 0x100];
        code[0x40..0x46].copy_from_slice(&[0x55, 0x48, 0x29, 0x41, 0x10, 0xC3]);
        mem.add_region(BASE, code, false, true);
        let modules = vec![Module {
            name: "dummy-game.exe".into(),
            base: BASE,
            size: 0x100,
            path: "C:/g/dummy-game.exe".into(),
        }];
        (mem, modules)
    }

    #[test]
    fn resolves_a_patch_and_checks_original_bytes() {
        let (mem, modules) = memory();
        let c = cheat("No damage", "55 48 29 ?? 10", 2, "29 41 10", "90 90 90");
        let r = c.resolve(&mem, &modules).unwrap();
        assert_eq!(r.address, BASE + 0x42);
        assert_eq!(r.patched, vec![0x90; 3]);

        let wrong = cheat("No damage", "55 48 29 ?? 10", 2, "29 41 11", "90 90 90");
        assert!(
            wrong
                .resolve(&mem, &modules)
                .unwrap_err()
                .contains("updated")
        );

        let missing = cheat("No damage", "55 48 2B", 2, "29", "90");
        assert!(
            missing
                .resolve(&mem, &modules)
                .unwrap_err()
                .contains("wasn't found")
        );

        let many = cheat("Breaks", "CC CC", 0, "CC", "90");
        assert!(many.resolve(&mem, &modules).unwrap_err().contains("places"));
    }

    #[test]
    fn validation_rejects_bad_cheats() {
        assert!(cheat("", "55", 0, "55", "90").validate().is_err());
        assert!(cheat("x", "zz", 0, "55", "90").validate().is_err());
        assert!(cheat("x", "55", 0, "55 48", "90").validate().is_err());
        assert!(cheat("x", "55", 0, "55", "55").validate().is_err());
        assert!(cheat("x", "55", 0, "55", "90").validate().is_ok());
    }

    #[test]
    fn ids_are_unique_and_files_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path().join("trainers"));
        let mut p = Profile::new(game(), Some("anthropic/claude-opus-5-5".into()));
        p.add_cheat(cheat("Infinite Gold!", "55 48", 1, "48", "90"))
            .unwrap();
        p.add_cheat(cheat("Infinite gold", "55 48", 1, "48", "90"))
            .unwrap();
        assert_eq!(p.cheats[0].id, "infinite-gold");
        assert_eq!(p.cheats[1].id, "infinite-gold-2");
        store.save(&p).unwrap();
        assert_eq!(store.load(&p.id).unwrap(), p);
        assert_eq!(store.list(), vec![p.clone()]);
        assert!(store.load("../etc").is_err());
        store.delete(&p.id).unwrap();
        assert!(store.list().is_empty());
    }

    #[test]
    fn empty_profiles_are_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path());
        assert!(store.save(&Profile::new(game(), None)).is_err());
    }

    #[test]
    fn json_uses_the_documented_shape() {
        let c = cheat("No damage", "55 48", 1, "48", "90");
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["implementation"]["type"], "aob_patch");
        assert_eq!(v["implementation"]["pattern"], "55 48");
    }

    #[test]
    fn matching_prefers_steam_ids_then_exe_names() {
        let mut identity = GameIdentity {
            name: "Dummy".into(),
            name_source: NameSource::FolderName,
            root: PathBuf::from("C:/g"),
            store: Store::Unknown,
            main_exe: Some(PathBuf::from("bin/Dummy-Game.EXE")),
            exe_info: None,
        };
        let mut p = Profile::new(game(), None);
        assert!(p.matches(&identity));
        identity.main_exe = Some(PathBuf::from("other.exe"));
        assert!(!p.matches(&identity));
        p.game.steam_app_id = Some(10);
        identity.store = Store::Steam { app_id: 10 };
        assert!(p.matches(&identity));
        identity.store = Store::Steam { app_id: 11 };
        identity.main_exe = Some(PathBuf::from("dummy-game.exe"));
        assert!(!p.matches(&identity));
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Infinite Gold!"), "infinite-gold");
        assert_eq!(slug("  ##  "), "trainer");
        assert_eq!(slug("Ember Crown: Act II"), "ember-crown-act-ii");
    }
}
