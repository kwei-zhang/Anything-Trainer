//! Process-memory backend of Anything-Trainer.
//!
//! Attaching needs a [`GuardToken`], which only the PvP guard in `at-core`
//! issues. An attached [`Session`] reads and writes the game's memory, keeps
//! frozen values, journals patches so they can be undone, and runs a watchdog
//! that undoes everything and detaches if an anti-cheat appears, the game
//! goes online (for Offline-only games), or the game closes.
//!
//! Live memory access exists only on Windows. Elsewhere [`attach`] returns an
//! error, so the rest of the app still builds and its UI can be worked on.

// The session runtime is only started by the Windows backend.
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(all(windows, target_arch = "x86_64"))]
mod debug;
#[cfg(windows)]
mod firewall;
mod secrets;
mod session;
#[cfg(windows)]
mod win;
mod window;

use std::path::Path;

use at_core::guard::GuardToken;
use serde::Serialize;

pub use secrets::{delete_secret, get_secret, set_secret};
pub use session::{FREEZE_INTERVAL, Session, SessionInfo, StopReason, Writer};
pub use window::{GameWindow, WindowRect, game_window};

/// Name of the process-memory backend compiled into this build.
pub const fn backend_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "unsupported (live memory access needs Windows)"
    }
}

/// A running process started from a game's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub path: String,
}

/// Running processes whose executable is inside `root`.
pub fn game_processes(root: &Path) -> Vec<ProcessInfo> {
    #[cfg(windows)]
    {
        win::game_processes(root)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Vec::new()
    }
}

/// Attach to process `pid`. The token must come from a fresh guard check of
/// the folder the process was started from. Fails, without attaching, if an
/// anti-cheat is running or an Offline-only game is online.
///
/// `on_stop` runs once when the session ends, from whichever thread ends it.
pub fn attach(
    pid: u32,
    token: GuardToken,
    on_stop: impl Fn(&StopReason) + Send + Sync + 'static,
) -> Result<Session, String> {
    #[cfg(windows)]
    {
        use session::Target;

        let game = token.game().to_string();
        let verdict = token.verdict();
        let (process, info) = win::WinProcess::open(pid, token)?;
        process.safety_check().map_err(|r| match r {
            session::StopReason::AntiCheat { name } => format!(
                "{name} is running. Close the game, start it without the anti-cheat, then attach again."
            ),
            session::StopReason::Online { remote } => format!(
                "The game is connected to {remote}. Turn on the offline lock (or disconnect from the internet), restart the game, then attach again."
            ),
            other => other.message(),
        })?;
        let arch = at_core::pe::read_exe_info(Path::new(&info.path))
            .map(|i| format!("{:?}", i.arch).to_lowercase())
            .unwrap_or_else(|| "unknown".into());
        let info = SessionInfo {
            pid: info.pid,
            name: info.name,
            path: info.path,
            arch,
            game,
            verdict,
        };
        Ok(Session::start(Box::new(process), info, Box::new(on_stop)))
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, token, on_stop);
        Err("Attaching to games works only on Windows.".into())
    }
}

/// Whether the offline-lock firewall rule exists for `exe`.
pub fn offline_lock_enabled(exe: &Path) -> bool {
    #[cfg(windows)]
    {
        firewall::is_locked(exe)
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        false
    }
}

/// Add or remove the offline-lock firewall rule for `exe`. Windows asks the
/// user for administrator rights.
pub fn set_offline_lock(exe: &Path, locked: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        firewall::set_locked(exe, locked)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, locked);
        Err("The offline lock works only on Windows.".into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backend_matches_platform() {
        assert_eq!(super::backend_name() == "windows", cfg!(windows));
    }
}
