//! One bounded walk over a game folder, shared by every check that looks at files.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// How deep below the game folder the walk goes. Deep enough for
/// `Project/Binaries/Win64/*.exe` (4) plus one level of plugin folders.
pub const MAX_DEPTH: usize = 5;
/// Upper bound on entries visited, so a huge folder cannot stall the check.
pub const MAX_ENTRIES: usize = 200_000;

#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Path relative to the game folder.
    pub path: PathBuf,
    pub size: u64,
}

/// Every file and folder found, indexed by lower-case name.
#[derive(Debug, Default)]
pub struct FolderScan {
    pub root: PathBuf,
    files: HashMap<String, Vec<FileEntry>>,
    dirs: HashMap<String, Vec<PathBuf>>,
    /// True when the walk stopped at [`MAX_ENTRIES`].
    pub truncated: bool,
}

impl FolderScan {
    pub fn new(root: &Path) -> Self {
        let mut scan = FolderScan {
            root: root.to_path_buf(),
            ..Default::default()
        };
        let mut visited = 0usize;
        scan.walk(root, Path::new(""), 0, &mut visited);
        scan
    }

    fn walk(&mut self, dir: &Path, rel: &Path, depth: usize, visited: &mut usize) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            *visited += 1;
            if *visited > MAX_ENTRIES {
                self.truncated = true;
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel_path = rel.join(&name);
            // Do not follow symlinks or junctions out of the game folder.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                self.dirs
                    .entry(name.to_lowercase())
                    .or_default()
                    .push(rel_path.clone());
                if depth < MAX_DEPTH {
                    self.walk(&entry.path(), &rel_path, depth + 1, visited);
                }
            } else if kind.is_file() {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                self.files
                    .entry(name.to_lowercase())
                    .or_default()
                    .push(FileEntry {
                        path: rel_path,
                        size,
                    });
            }
        }
    }

    /// Files with this name (case-insensitive), anywhere in the walk.
    pub fn files_named(&self, name: &str) -> &[FileEntry] {
        self.files
            .get(&name.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Folders with this name (case-insensitive), anywhere in the walk.
    pub fn dirs_named(&self, name: &str) -> &[PathBuf] {
        self.dirs
            .get(&name.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Every file whose lower-case name satisfies `pred`.
    pub fn files_where<'a>(
        &'a self,
        mut pred: impl FnMut(&str) -> bool + 'a,
    ) -> impl Iterator<Item = &'a FileEntry> + 'a {
        self.files
            .iter()
            .filter(move |(name, _)| pred(name))
            .flat_map(|(_, entries)| entries.iter())
    }

    /// Files directly in the game folder.
    pub fn top_level_files(&self) -> impl Iterator<Item = &FileEntry> {
        self.files
            .values()
            .flatten()
            .filter(|f| f.path.components().count() == 1)
    }

    pub fn abs(&self, rel: &Path) -> PathBuf {
        self.root.join(rel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexes_files_and_dirs_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("EasyAntiCheat/Certificates")).unwrap();
        fs::write(root.join("Game.exe"), b"MZ").unwrap();
        fs::write(root.join("EasyAntiCheat/EasyAntiCheat_x64.dll"), b"x").unwrap();

        let scan = FolderScan::new(root);
        assert_eq!(scan.dirs_named("easyanticheat").len(), 1);
        assert_eq!(
            scan.files_named("EASYANTICHEAT_X64.DLL")[0].path,
            Path::new("EasyAntiCheat/EasyAntiCheat_x64.dll")
        );
        assert_eq!(scan.top_level_files().count(), 1);
        assert!(!scan.truncated);
    }
}
