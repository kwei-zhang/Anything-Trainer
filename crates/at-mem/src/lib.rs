//! Process-memory backend of Anything-Trainer.
//!
//! Planned contents (see `docs/PLAN.md`): guard-gated process attach,
//! read/write/freeze, the patch journal with rollback, the trainer runtime,
//! hotkeys and the anti-cheat watchdog. Live memory access exists only on
//! Windows; other platforms build a stub so the rest of the app still compiles.

/// Name of the process-memory backend compiled into this build.
pub const fn backend_name() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "unsupported (live memory access needs Windows)"
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backend_matches_platform() {
        assert_eq!(super::backend_name() == "windows", cfg!(windows));
    }
}
