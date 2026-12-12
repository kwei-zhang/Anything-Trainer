//! The game's main window, for an overlay that follows it.

use serde::Serialize;

/// A window's client area on screen, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl WindowRect {
    fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

/// Where the game's main window is and whether the player is using it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameWindow {
    pub rect: WindowRect,
    /// One of the game's windows is in front.
    pub foreground: bool,
    pub minimized: bool,
}

/// A visible top-level window of the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub rect: WindowRect,
    pub minimized: bool,
}

/// The game's main window: the largest one on screen. Launchers and splash
/// screens are smaller than the game itself; a minimized game still counts.
pub(crate) fn main_window(candidates: &[Candidate], foreground: bool) -> Option<GameWindow> {
    let best = candidates
        .iter()
        .filter(|c| !c.minimized && c.rect.area() > 0)
        .max_by_key(|c| c.rect.area())
        .or_else(|| candidates.iter().find(|c| c.minimized))?;
    Some(GameWindow {
        rect: best.rect,
        foreground: foreground && !best.minimized,
        minimized: best.minimized,
    })
}

/// The main window of process `pid`, if it has one on screen.
pub fn game_window(pid: u32) -> Option<GameWindow> {
    #[cfg(windows)]
    {
        let (candidates, foreground) = crate::win::windows_of(pid);
        main_window(&candidates, foreground)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, width: u32, height: u32, minimized: bool) -> Candidate {
        Candidate {
            rect: WindowRect {
                x,
                y: 0,
                width,
                height,
            },
            minimized,
        }
    }

    #[test]
    fn the_largest_window_is_the_game() {
        let splash = at(0, 400, 300, false);
        let game = at(100, 1920, 1080, false);
        let empty = at(5, 0, 0, false);
        let w = main_window(&[splash, game, empty], true).unwrap();
        assert_eq!(w.rect, game.rect);
        assert!(w.foreground && !w.minimized);
        assert_eq!(main_window(&[], true), None);
        assert_eq!(main_window(&[empty], true), None);
    }

    #[test]
    fn a_minimized_game_is_never_in_front() {
        let w = main_window(&[at(0, 160, 28, true)], true).unwrap();
        assert!(w.minimized && !w.foreground);
        // A window on screen wins over a minimized one.
        let shown = at(0, 800, 600, false);
        assert_eq!(
            main_window(&[at(0, 160, 28, true), shown], false)
                .unwrap()
                .rect,
            shown.rect
        );
    }

    #[cfg(windows)]
    #[test]
    fn finds_a_window_of_this_process() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };
        use windows::core::w;
        // SAFETY: a plain window of a system class, destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Overlay test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                120,
                80,
                640,
                480,
                None,
                None,
                None,
                None,
            )
        }
        .expect("create a window");
        let found = game_window(std::process::id());
        // SAFETY: we created it.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let w = found.expect("the test's window is found");
        // The client area is inside the 640x480 frame.
        assert!(w.rect.width > 300 && w.rect.width <= 640, "{w:?}");
        assert!(w.rect.height > 200 && w.rect.height <= 480, "{w:?}");
        assert!(w.rect.x >= 120 && w.rect.y >= 80, "{w:?}");
        assert!(!w.minimized);
    }
}
