//! Platform-neutral core of Anything-Trainer.
//!
//! Planned contents (see `docs/PLAN.md`): the PvP guard, game identification,
//! engine detection, the trainer profile schema, value-scan algorithms and the
//! byte-signature builder. Nothing here touches a live process, so all of it is
//! testable on any OS.

/// Version of the core crate, shown on the app's About page.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
