//! Choosing which running process is the game, by its file name and place.
//!
//! Games start helpers from their own folder (crash handlers, launchers,
//! web views), so "a process inside the folder" is often more than one.
//! This picks the game when the files make it plain, and says it is unsure
//! otherwise, so the caller can ask the AI or the player.

use std::path::{Path, PathBuf};

use crate::engine::is_game_exe_candidate;

/// A running process started from the game's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    /// Executable path relative to the game folder.
    pub rel: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Nothing that could be the game is running.
    None,
    /// This process is the game.
    One(u32),
    /// More than one process could be the game: these, best guess first.
    Unsure(Vec<u32>),
}

/// Pick the game among `running`. `main_exe` is the executable the folder
/// check chose (relative to the game folder), if any.
pub fn pick_game_process(running: &[Running], main_exe: Option<&Path>) -> Pick {
    let mut games: Vec<&Running> = running
        .iter()
        .filter(|r| is_game_exe_candidate(&r.rel))
        .collect();
    if games.is_empty() {
        return Pick::None;
    }
    if let Some(main) = main_exe {
        let main = norm(main);
        let matching: Vec<&Running> = games
            .iter()
            .copied()
            .filter(|r| norm(&r.rel) == main)
            .collect();
        if let [one] = matching.as_slice() {
            return Pick::One(one.pid);
        }
    }
    if let [one] = games.as_slice() {
        return Pick::One(one.pid);
    }
    // Launchers and deeper folders are less likely to be the game.
    games.sort_by_key(|r| {
        let name = norm(&r.rel);
        let is_main = main_exe.is_some_and(|m| norm(m) == name);
        (
            !is_main,
            name.contains("launcher"),
            r.rel.components().count(),
            r.pid,
        )
    });
    Pick::Unsure(games.into_iter().map(|r| r.pid).collect())
}

fn norm(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(pid: u32, rel: &str) -> Running {
        Running {
            pid,
            rel: PathBuf::from(rel),
        }
    }

    #[test]
    fn ignores_crash_handlers() {
        let procs = [run(1, "UnityCrashHandler64.exe"), run(2, "Valley.exe")];
        assert_eq!(pick_game_process(&procs, None), Pick::One(2));
        assert_eq!(pick_game_process(&procs[..1], None), Pick::None);
        assert_eq!(
            pick_game_process(&[], Some(Path::new("Valley.exe"))),
            Pick::None
        );
    }

    #[test]
    fn prefers_the_main_exe() {
        let procs = [
            run(1, "Odyssey.exe"),
            run(2, "Odyssey/Binaries/Win64/Odyssey-Win64-Shipping.exe"),
            run(3, "Engine/Binaries/ThirdParty/CrashReportClient.exe"),
        ];
        let main = Path::new("Odyssey\\Binaries\\Win64\\Odyssey-Win64-Shipping.exe");
        assert_eq!(pick_game_process(&procs, Some(main)), Pick::One(2));
    }

    #[test]
    fn unsure_between_two_games() {
        let procs = [
            run(7, "bin/Launcher.exe"),
            run(3, "Tool.exe"),
            run(5, "Game.exe"),
        ];
        assert_eq!(pick_game_process(&procs, None), Pick::Unsure(vec![3, 5, 7]));
        // Two copies of the main exe: can't tell which one.
        let twice = [run(1, "Game.exe"), run(2, "Game.exe")];
        assert_eq!(
            pick_game_process(&twice, Some(Path::new("Game.exe"))),
            Pick::Unsure(vec![1, 2])
        );
    }
}
