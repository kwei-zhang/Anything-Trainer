//! Where a game keeps its saves, and backups before an edit.
//!
//! Saves are looked for in the game's own folder and in the user folders
//! games write to (AppData, LocalLow, Documents, Saved Games), in folders
//! named like the game. A saved cheat records the folder relative to one
//! of these roots and a file pattern, so it finds the newest save again
//! on another day.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use super::MAX_SAVE;

/// A folder saves are found under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Root {
    /// The game's own folder (where its exe is).
    Game,
    /// `%APPDATA%` (Roaming).
    AppData,
    /// `%LOCALAPPDATA%`.
    LocalAppData,
    /// `%USERPROFILE%\AppData\LocalLow`.
    LocalLow,
    /// `%USERPROFILE%\Documents`.
    Documents,
    /// `%USERPROFILE%\Saved Games`.
    SavedGames,
    /// `%USERPROFILE%`.
    Home,
}

impl Root {
    pub const ALL: [Root; 7] = [
        Root::Game,
        Root::AppData,
        Root::LocalAppData,
        Root::LocalLow,
        Root::Documents,
        Root::SavedGames,
        Root::Home,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Root::Game => "game folder",
            Root::AppData => "AppData\\Roaming",
            Root::LocalAppData => "AppData\\Local",
            Root::LocalLow => "AppData\\LocalLow",
            Root::Documents => "Documents",
            Root::SavedGames => "Saved Games",
            Root::Home => "user folder",
        }
    }
}

/// The folders of this machine and game.
#[derive(Debug, Clone, Default)]
pub struct Places {
    pub game_dir: PathBuf,
    /// Names the game goes by: its exe name, folder name, title.
    pub names: Vec<String>,
    pub app_data: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub home: Option<PathBuf>,
}

impl Places {
    /// The folders from the environment (Windows variables).
    pub fn from_env(game_dir: &Path, names: Vec<String>) -> Places {
        let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
        Places {
            game_dir: game_dir.to_path_buf(),
            names,
            app_data: var("APPDATA"),
            local_app_data: var("LOCALAPPDATA"),
            home: var("USERPROFILE").or_else(|| var("HOME")),
        }
    }

    pub fn root(&self, root: Root) -> Option<PathBuf> {
        let home = || self.home.clone();
        match root {
            Root::Game => Some(self.game_dir.clone()),
            Root::AppData => self.app_data.clone(),
            Root::LocalAppData => self.local_app_data.clone(),
            Root::LocalLow => home().map(|h| h.join("AppData").join("LocalLow")),
            Root::Documents => home().map(|h| h.join("Documents")),
            Root::SavedGames => home().map(|h| h.join("Saved Games")),
            Root::Home => home(),
        }
    }

    /// The root `path` is under and the folder relative to it, using the
    /// most specific root.
    pub fn relative(&self, path: &Path) -> Option<(Root, String)> {
        let dir = path.parent()?;
        Root::ALL
            .iter()
            .filter_map(|&r| {
                let base = self.root(r)?;
                let rel = dir.strip_prefix(&base).ok()?;
                Some((r, rel, base.components().count()))
            })
            .max_by_key(|(_, _, depth)| *depth)
            .map(|(r, rel, _)| (r, slashes(rel)))
    }

    /// The folder for a root and relative path.
    pub fn folder(&self, root: Root, dir: &str) -> Option<PathBuf> {
        let mut p = self.root(root)?;
        for part in dir.split('/').filter(|s| !s.is_empty()) {
            if part == ".." {
                return None;
            }
            p.push(part);
        }
        Some(p)
    }
}

fn slashes(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// A save file found.
#[derive(Debug, Clone, Serialize)]
pub struct Found {
    pub path: PathBuf,
    pub root: Root,
    /// Folder relative to the root, with `/`.
    pub dir: String,
    pub name: String,
    pub size: u64,
    #[serde(skip)]
    pub modified: SystemTime,
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Whether a folder name looks like one of the game's names.
fn named_like(dir: &str, names: &[String]) -> bool {
    let d = norm(dir);
    if d.len() < 3 {
        return false;
    }
    names.iter().map(|n| norm(n)).any(|n| {
        n.len() >= 3
            && (d == n || (n.len() >= 5 && d.contains(&n)) || (d.len() >= 5 && n.contains(&d)))
    })
}

const SAVE_WORDS: [&str; 7] = [
    "save",
    "slot",
    "profile",
    "progress",
    "sav",
    "persistent",
    "userdata",
];
const SAVE_EXT: [&str; 9] = [
    "sav", "save", "rpgsave", "rmmzsave", "rvdata2", "rvdata", "rxdata", "savegame", "dat",
];
/// Files that may be saves inside a folder named like the game.
const DATA_EXT: [&str; 10] = [
    "json", "ini", "cfg", "bin", "data", "tres", "res", "xml", "txt", "",
];
const NOT_SAVES: [&str; 8] = [
    "log",
    "crash",
    "cache",
    "shader",
    "dump",
    "backup",
    "temp",
    "analytics",
];

fn ext(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn has_word(s: &str, words: &[&str]) -> bool {
    let l = s.to_ascii_lowercase();
    words.iter().any(|w| l.contains(w))
}

/// Whether a file looks like a save: by its name, or (`loose`) by being a
/// data file in a folder that is the game's.
fn save_like(name: &str, in_save_dir: bool, loose: bool) -> bool {
    if has_word(name, &NOT_SAVES) || name.contains(".at-backup") {
        return false;
    }
    let e = ext(name);
    let stem = name.trim_end_matches(&format!(".{e}"));
    SAVE_EXT.contains(&e.as_str()) && (e != "dat" || has_word(stem, &SAVE_WORDS) || in_save_dir)
        || has_word(stem, &SAVE_WORDS)
            && (DATA_EXT.contains(&e.as_str()) || e.chars().all(|c| c.is_ascii_digit()))
        || (in_save_dir || loose) && DATA_EXT.contains(&e.as_str())
}

struct Walk<'a> {
    places: &'a Places,
    out: Vec<Found>,
    visited: usize,
}

const MAX_VISIT: usize = 50_000;
const MAX_FOUND: usize = 300;

impl Walk<'_> {
    fn files(&mut self, dir: &Path, depth: usize, in_save_dir: bool, loose: bool) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut subdirs = Vec::new();
        for e in rd.flatten() {
            self.visited += 1;
            if self.visited > MAX_VISIT || self.out.len() >= MAX_FOUND {
                return;
            }
            let Ok(meta) = e.metadata() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                subdirs.push((e.path(), name));
                continue;
            }
            if meta.len() == 0 || meta.len() > MAX_SAVE || !save_like(&name, in_save_dir, loose) {
                continue;
            }
            let path = e.path();
            let Some((r, rel)) = self.places.relative(&path) else {
                continue;
            };
            self.out.push(Found {
                root: r,
                dir: rel,
                name,
                size: meta.len(),
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
            });
        }
        if depth == 0 {
            return;
        }
        for (path, name) in subdirs {
            let lower = name.to_ascii_lowercase();
            if has_word(&lower, &NOT_SAVES)
                || matches!(
                    lower.as_str(),
                    "node_modules"
                        | "mono"
                        | "plugins"
                        | "_data"
                        | "streamingassets"
                        | "managed"
                        | "il2cppoutputproject"
                )
            {
                continue;
            }
            let save_dir = in_save_dir || has_word(&lower, &["save"]);
            self.files(&path, depth - 1, save_dir, loose);
        }
    }

    /// Folders named like the game, down to `depth` levels.
    fn named(&mut self, dir: &Path, depth: usize) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            self.visited += 1;
            if self.visited > MAX_VISIT {
                return;
            }
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if named_like(&name, &self.places.names) {
                self.files(&e.path(), 4, false, true);
            } else if depth > 1 {
                self.named(&e.path(), depth - 1);
            }
        }
    }
}

/// Save files of the game, newest first.
pub fn find(places: &Places) -> Vec<Found> {
    let mut w = Walk {
        places,
        out: Vec::new(),
        visited: 0,
    };
    w.files(&places.game_dir, 4, false, false);
    for root in [
        Root::AppData,
        Root::LocalAppData,
        Root::LocalLow,
        Root::Documents,
        Root::SavedGames,
    ] {
        if let Some(dir) = places.root(root) {
            // Godot keeps saves in Godot/app_userdata/<project>: 3 levels.
            w.named(&dir, 3);
        }
    }
    let mut out = w.out;
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.path.cmp(&b.path)));
    out.dedup_by(|a, b| a.path == b.path);
    out
}

/// `*` and `?` wildcards, without case.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|k| go(&p[1..], &n[k..])),
            Some('?') => !n.is_empty() && go(&p[1..], &n[1..]),
            Some(c) => n.first().is_some_and(|m| m.eq_ignore_ascii_case(c)) && go(&p[1..], &n[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    go(&p, &n)
}

/// The newest file matching `pattern` in a folder.
pub fn newest(places: &Places, root: Root, dir: &str, pattern: &str) -> Result<PathBuf, String> {
    let folder = places
        .folder(root, dir)
        .ok_or_else(|| format!("The {} isn't known on this computer.", root.label()))?;
    let rd = fs::read_dir(&folder)
        .map_err(|_| format!("The save folder {} isn't there.", folder.display()))?;
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            glob(pattern, &n) && !n.contains(".at-backup")
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
        .ok_or_else(|| format!("No save matching {pattern} in {}.", folder.display()))
}

/// Backups kept per save file.
const KEEP: usize = 20;

fn backups_of(dir: &Path, name: &str) -> Vec<PathBuf> {
    let prefix = format!("{name}.");
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with(&prefix) && n.ends_with(".bak")
        })
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// Copy `file` into `backup_dir` before it changes. Returns the copy.
pub fn backup(file: &Path, backup_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(backup_dir).map_err(|e| format!("Can't make the backup folder: {e}"))?;
    let name = file
        .file_name()
        .ok_or("The save has no file name.")?
        .to_string_lossy()
        .into_owned();
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let to = backup_dir.join(format!("{name}.{stamp:015}.bak"));
    fs::copy(file, &to).map_err(|e| format!("Can't back up {}: {e}", file.display()))?;
    let all = backups_of(backup_dir, &name);
    if all.len() > KEEP {
        for old in &all[..all.len() - KEEP] {
            let _ = fs::remove_file(old);
        }
    }
    Ok(to)
}

/// The newest backup of `file`.
pub fn latest_backup(file: &Path, backup_dir: &Path) -> Option<PathBuf> {
    let name = file.file_name()?.to_string_lossy().into_owned();
    backups_of(backup_dir, &name).pop()
}

/// Write `bytes` to `file` after backing it up, replacing it whole (a
/// temporary file, then a rename). Returns the backup.
pub fn write_with_backup(file: &Path, bytes: &[u8], backup_dir: &Path) -> Result<PathBuf, String> {
    let saved = backup(file, backup_dir)?;
    let tmp = file.with_extension("at-tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("Can't write {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, file) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Can't replace {}: {e}", file.display()));
    }
    Ok(saved)
}
