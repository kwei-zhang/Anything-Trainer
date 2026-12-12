//! The in-game overlay: a small window over the game listing its cheats and
//! their hotkeys, with a note when one is switched.
//!
//! It is an ordinary always-on-top window, not anything drawn inside the
//! game: nothing is injected and no graphics calls are hooked, so the PvP
//! guard and anti-cheat checks are unchanged. Clicks go through it to the
//! game, and it never takes focus. Games in exclusive fullscreen draw over
//! it; borderless or windowed mode shows it.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, State, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::trainer::TrainerState;

pub const LABEL: &str = "overlay";
/// How often the overlay follows the game window.
const TICK: Duration = Duration::from_millis(250);
/// How long it stays after the session ends, so its last note can be read.
const LINGER: Duration = Duration::from_secs(4);
/// The window's size; what the page doesn't draw on is see-through.
const WIDTH: f64 = 300.0;
const HEIGHT: f64 = 460.0;
/// Gap between the game's top-left corner and the overlay, in logical pixels.
const MARGIN: f64 = 16.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySettings {
    pub enabled: bool,
    /// Shows or hides the overlay, like "Ctrl+Shift+KeyO".
    pub hotkey: String,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        OverlaySettings {
            enabled: true,
            hotkey: "Ctrl+Shift+KeyO".into(),
        }
    }
}

pub struct OverlayState {
    settings: Mutex<OverlaySettings>,
    path: PathBuf,
    follow: Mutex<Follow>,
}

/// What the follower last did, so it only touches the window on changes.
#[derive(Default)]
struct Follow {
    shown: bool,
    position: Option<(i32, i32)>,
    /// When a session was last seen.
    live_at: Option<Instant>,
}

impl OverlayState {
    pub fn load(config_dir: PathBuf) -> Self {
        let path = config_dir.join("overlay.json");
        let settings = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        OverlayState {
            settings: Mutex::new(settings),
            path,
            follow: Mutex::new(Follow::default()),
        }
    }

    pub fn settings(&self) -> OverlaySettings {
        self.settings.lock().unwrap().clone()
    }

    /// The toggle hotkey, if it parses.
    pub fn shortcut(&self) -> Option<Shortcut> {
        self.settings().hotkey.parse().ok()
    }

    fn store(&self, settings: OverlaySettings) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let json = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
        std::fs::write(&self.path, json)
            .map_err(|e| format!("Couldn't save the overlay settings: {e}"))?;
        *self.settings.lock().unwrap() = settings;
        Ok(())
    }
}

/// Where the overlay goes: inside the game window's top-left corner.
fn origin(game: at_mem::WindowRect, scale: f64) -> (i32, i32) {
    let gap = (MARGIN * scale).round() as i32;
    (game.x + gap, game.y + gap)
}

/// Register the toggle hotkey; called once a game is attached, after the
/// cheat hotkeys of the previous session were dropped.
pub fn register_hotkey(app: &AppHandle) {
    if let Some(s) = app.state::<OverlayState>().shortcut() {
        let _ = app.global_shortcut().register(s);
    }
}

/// Handle a hotkey press. Returns whether it was the overlay's.
pub fn on_hotkey(app: &AppHandle, shortcut: &Shortcut) -> bool {
    let state = app.state::<OverlayState>();
    if state.shortcut().is_none_or(|s| s.id() != shortcut.id()) {
        return false;
    }
    let mut settings = state.settings();
    settings.enabled = !settings.enabled;
    let _ = state.store(settings.clone());
    let _ = app.emit("overlay-changed", settings);
    true
}

/// Show a short note on the overlay.
pub fn toast(app: &AppHandle, text: impl Into<String>) {
    let _ = app.emit_to(LABEL, "overlay-toast", text.into());
}

fn window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(LABEL)
}

fn build(app: &AppHandle) -> Result<WebviewWindow, String> {
    let w = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html#overlay".into()))
        .title("Anything Trainer Overlay")
        .inner_size(WIDTH, HEIGHT)
        .transparent(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;
    let _ = w.set_size(LogicalSize::new(WIDTH, HEIGHT));
    w.set_ignore_cursor_events(true)
        .map_err(|e| e.to_string())?;
    Ok(w)
}

/// Keep the overlay on the game: called about 4 times a second.
fn tick(app: &AppHandle) {
    let state = app.state::<OverlayState>();
    let mut follow = state.follow.lock().unwrap();
    let live = app.state::<TrainerState>().live().ok();
    let Some(live) = live else {
        // Linger a moment after the session ends, then close.
        if follow.live_at.is_none_or(|t| t.elapsed() > LINGER) {
            if let Some(w) = window(app) {
                let _ = w.destroy();
            }
            *follow = Follow::default();
        }
        return;
    };
    follow.live_at = Some(Instant::now());
    let game = at_mem::game_window(live.session.info().pid);
    let want = state.settings().enabled && game.is_some_and(|g| g.foreground);
    let existing = window(app);
    if !want {
        if follow.shown
            && let Some(w) = existing
        {
            let _ = w.hide();
        }
        follow.shown = false;
        return;
    }
    let w = match existing {
        Some(w) => w,
        None => match build(app) {
            Ok(w) => w,
            Err(_) => return,
        },
    };
    let rect = game.expect("checked above").rect;
    let pos = origin(rect, w.scale_factor().unwrap_or(1.0));
    if follow.position != Some(pos) {
        let _ = w.set_position(PhysicalPosition::new(pos.0, pos.1));
        follow.position = Some(pos);
    }
    if !follow.shown {
        let _ = w.show();
        follow.shown = true;
    }
}

/// Start following the game for as long as the app runs.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    std::thread::Builder::new()
        .name("overlay".into())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                tick(&app);
            }
        })
        .expect("start the overlay thread");
}

// ---------- commands ----------

#[tauri::command]
pub fn overlay_settings(state: State<'_, OverlayState>) -> OverlaySettings {
    state.settings()
}

#[tauri::command]
pub async fn overlay_set(
    app: AppHandle,
    state: State<'_, OverlayState>,
    trainer: State<'_, TrainerState>,
    enabled: bool,
    hotkey: String,
) -> Result<OverlaySettings, String> {
    let new: Shortcut = hotkey
        .parse()
        .map_err(|e| format!("'{hotkey}' isn't a usable hotkey ({e})."))?;
    let old = state.shortcut();
    if old != Some(new)
        && let Ok(live) = trainer.live()
    {
        if let Some(used) = live.hotkey_user(new) {
            return Err(format!(
                "{} is already used by “{used}”.",
                new.into_string()
            ));
        }
        if let Some(old) = old {
            let _ = app.global_shortcut().unregister(old);
        }
        if let Err(err) = app.global_shortcut().register(new) {
            if let Some(old) = old {
                let _ = app.global_shortcut().register(old);
            }
            return Err(format!(
                "Windows wouldn't register {} ({err}). Another app may use it.",
                new.into_string()
            ));
        }
    }
    let settings = OverlaySettings { enabled, hotkey };
    state.store(settings.clone())?;
    let _ = app.emit("overlay-changed", settings.clone());
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sits_inside_the_game_window_corner() {
        let game = at_mem::WindowRect {
            x: 1920,
            y: 40,
            width: 1280,
            height: 720,
        };
        assert_eq!(origin(game, 1.0), (1936, 56));
        // On a 150% display the gap grows with the scale.
        assert_eq!(origin(game, 1.5), (1944, 64));
    }

    #[test]
    fn settings_round_trip_and_default_to_shown() {
        let dir = std::env::temp_dir().join(format!("at-overlay-{}", std::process::id()));
        let state = OverlayState::load(dir.clone());
        assert_eq!(state.settings(), OverlaySettings::default());
        assert!(state.shortcut().is_some(), "the default hotkey parses");
        let off = OverlaySettings {
            enabled: false,
            hotkey: "Alt+F9".into(),
        };
        state.store(off.clone()).unwrap();
        assert_eq!(OverlayState::load(dir.clone()).settings(), off);
        let _ = std::fs::remove_dir_all(dir);
    }
}
