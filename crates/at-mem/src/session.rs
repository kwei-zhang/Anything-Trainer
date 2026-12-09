//! An attached game: its memory, patches, frozen values and the watchdog.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use at_core::guard::Verdict;
use at_core::memory::{MemorySource, Module, Region};
use at_core::patch::{Journal, PatchRecord};
use serde::Serialize;

/// How often frozen values are written back.
pub const FREEZE_INTERVAL: Duration = Duration::from_millis(100);
/// How often the watchdog checks the game (every this many freeze ticks).
const WATCHDOG_EVERY: u32 = 10;

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum StopReason {
    Detached,
    ProcessExited,
    AntiCheat { name: String },
    Online { remote: String },
}

impl StopReason {
    pub fn message(&self) -> String {
        match self {
            StopReason::Detached => "Detached from the game.".into(),
            StopReason::ProcessExited => "The game closed.".into(),
            StopReason::AntiCheat { name } => format!(
                "{name} is running, so the trainer undid its changes and detached. Anything Trainer never works alongside an anti-cheat."
            ),
            StopReason::Online { remote } => format!(
                "The game connected to {remote}. This game may only be trained offline, so the trainer undid its changes and detached."
            ),
        }
    }
}

/// What the watchdog and the memory engine need from a live process.
pub(crate) trait Target: MemorySource + Send + 'static {
    fn is_alive(&self) -> bool;
    fn modules(&self) -> Result<Vec<Module>, String>;
    /// Anti-cheat and network checks; `Err` ends the session.
    fn safety_check(&self) -> Result<(), StopReason>;
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub pid: u32,
    pub name: String,
    pub path: String,
    pub arch: String,
    pub game: String,
    pub verdict: Verdict,
}

type StopHandler = Box<dyn Fn(&StopReason) + Send + Sync>;

struct Inner {
    target: Box<dyn Target + Sync>,
    info: SessionInfo,
    journal: Mutex<Journal>,
    freezes: Mutex<HashMap<u64, (u64, Vec<u8>)>>,
    alive: AtomicBool,
    on_stop: StopHandler,
}

impl Inner {
    /// End the session once: undo patches, stop freezing, tell the owner.
    fn stop(&self, reason: StopReason) -> Vec<String> {
        if !self.alive.swap(false, Ordering::SeqCst) {
            return Vec::new();
        }
        self.freezes.lock().unwrap().clear();
        let errors = if reason == StopReason::ProcessExited {
            Vec::new()
        } else {
            self.journal.lock().unwrap().revert_all(&*self.target)
        };
        (self.on_stop)(&reason);
        errors
    }

    fn check_alive(&self) -> Result<(), String> {
        if self.alive.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err("The session has ended. Attach to the game again.".into())
        }
    }
}

/// An attached game. Dropping it detaches and undoes every patch.
pub struct Session {
    inner: Arc<Inner>,
}

impl Session {
    /// Start a session on a target that already passed its checks.
    pub(crate) fn start(
        target: Box<dyn Target + Sync>,
        info: SessionInfo,
        on_stop: StopHandler,
    ) -> Session {
        let inner = Arc::new(Inner {
            target,
            info,
            journal: Mutex::new(Journal::new()),
            freezes: Mutex::new(HashMap::new()),
            alive: AtomicBool::new(true),
            on_stop,
        });
        let worker = Arc::clone(&inner);
        thread::Builder::new()
            .name("at-mem runtime".into())
            .spawn(move || run(worker))
            .expect("spawn runtime thread");
        Session { inner }
    }

    pub fn info(&self) -> &SessionInfo {
        &self.inner.info
    }

    pub fn is_active(&self) -> bool {
        self.inner.alive.load(Ordering::SeqCst)
    }

    pub fn modules(&self) -> Result<Vec<Module>, String> {
        self.inner.check_alive()?;
        self.inner.target.modules()
    }

    /// Write `bytes` at `addr` every [`FREEZE_INTERVAL`] until cleared.
    /// `key` identifies the freeze; setting it again replaces it.
    pub fn set_freeze(&self, key: u64, addr: u64, bytes: Vec<u8>) -> Result<(), String> {
        self.inner.check_alive()?;
        self.inner.target.write(addr, &bytes)?;
        self.inner
            .freezes
            .lock()
            .unwrap()
            .insert(key, (addr, bytes));
        Ok(())
    }

    pub fn clear_freeze(&self, key: u64) {
        self.inner.freezes.lock().unwrap().remove(&key);
    }

    pub fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Result<u32, String> {
        self.inner.check_alive()?;
        self.inner
            .journal
            .lock()
            .unwrap()
            .apply(&*self.inner.target, addr, bytes, label)
    }

    pub fn revert_patch(&self, id: u32) -> Result<(), String> {
        self.inner.check_alive()?;
        self.inner
            .journal
            .lock()
            .unwrap()
            .revert(&*self.inner.target, id)
    }

    pub fn patches(&self) -> Vec<PatchRecord> {
        self.inner.journal.lock().unwrap().patches().to_vec()
    }

    /// Undo every patch, stop freezing and let go of the game. Returns one
    /// message per patch that couldn't be undone.
    pub fn detach(&self) -> Vec<String> {
        self.inner.stop(StopReason::Detached)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.inner.stop(StopReason::Detached);
    }
}

/// Reads and writes go through the session so they stop when it ends.
impl MemorySource for Session {
    fn regions(&self) -> Result<Vec<Region>, String> {
        self.inner.check_alive()?;
        self.inner.target.regions()
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        self.inner.check_alive()?;
        self.inner.target.read(addr, buf)
    }

    fn write(&self, addr: u64, data: &[u8]) -> Result<(), String> {
        self.inner.check_alive()?;
        self.inner.target.write(addr, data)
    }
}

/// Runtime thread: freeze writes, and the watchdog every second.
fn run(inner: Arc<Inner>) {
    let mut tick = 0u32;
    while inner.alive.load(Ordering::SeqCst) {
        if tick.is_multiple_of(WATCHDOG_EVERY) {
            if !inner.target.is_alive() {
                inner.stop(StopReason::ProcessExited);
                break;
            }
            if let Err(reason) = inner.target.safety_check() {
                inner.stop(reason);
                break;
            }
        }
        let freezes: Vec<(u64, Vec<u8>)> =
            inner.freezes.lock().unwrap().values().cloned().collect();
        for (addr, bytes) in freezes {
            let _ = inner.target.write(addr, &bytes);
        }
        tick = tick.wrapping_add(1);
        thread::sleep(FREEZE_INTERVAL);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use at_core::memory::FakeMemory;

    /// A fake game whose liveness and safety can be switched from the test.
    pub(crate) struct FakeTarget {
        pub mem: FakeMemory,
        pub alive: Arc<AtomicBool>,
        pub anticheat: Arc<AtomicBool>,
    }

    impl MemorySource for FakeTarget {
        fn regions(&self) -> Result<Vec<Region>, String> {
            self.mem.regions()
        }
        fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
            self.mem.read(addr, buf)
        }
        fn write(&self, addr: u64, data: &[u8]) -> Result<(), String> {
            self.mem.write(addr, data)
        }
    }

    impl Target for FakeTarget {
        fn is_alive(&self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
        fn modules(&self) -> Result<Vec<Module>, String> {
            Ok(vec![])
        }
        fn safety_check(&self) -> Result<(), StopReason> {
            if self.anticheat.load(Ordering::SeqCst) {
                Err(StopReason::AntiCheat {
                    name: "Easy Anti-Cheat".into(),
                })
            } else {
                Ok(())
            }
        }
    }

    struct Harness {
        session: Session,
        alive: Arc<AtomicBool>,
        anticheat: Arc<AtomicBool>,
        stops: Arc<Mutex<Vec<StopReason>>>,
    }

    const GOLD: u64 = 0x1000;
    const CODE: u64 = 0x2000;

    fn harness() -> Harness {
        let mem = FakeMemory::new();
        mem.add_region(GOLD, 500u32.to_le_bytes().to_vec(), true, false);
        mem.add_region(CODE, vec![0x29, 0xC8, 0x89, 0x01], false, true);
        let alive = Arc::new(AtomicBool::new(true));
        let anticheat = Arc::new(AtomicBool::new(false));
        let stops = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&stops);
        let target = FakeTarget {
            mem,
            alive: Arc::clone(&alive),
            anticheat: Arc::clone(&anticheat),
        };
        let info = SessionInfo {
            pid: 1,
            name: "game.exe".into(),
            path: "C:/game/game.exe".into(),
            arch: "x64".into(),
            game: "Game".into(),
            verdict: Verdict::Allowed,
        };
        let session = Session::start(
            Box::new(target),
            info,
            Box::new(move |r| seen.lock().unwrap().push(r.clone())),
        );
        Harness {
            session,
            alive,
            anticheat,
            stops,
        }
    }

    fn read_u32(s: &Session, addr: u64) -> u32 {
        let mut b = [0u8; 4];
        s.read(addr, &mut b).unwrap();
        u32::from_le_bytes(b)
    }

    fn wait_for(cond: impl Fn() -> bool) {
        for _ in 0..50 {
            if cond() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("timed out");
    }

    #[test]
    fn freeze_rewrites_the_value() {
        let h = harness();
        h.session
            .set_freeze(7, GOLD, 9999u32.to_le_bytes().to_vec())
            .unwrap();
        // The game spends gold; the freeze puts it back.
        h.session
            .inner
            .target
            .write(GOLD, &1u32.to_le_bytes())
            .unwrap();
        wait_for(|| read_u32(&h.session, GOLD) == 9999);
        h.session.clear_freeze(7);
        h.session
            .inner
            .target
            .write(GOLD, &1u32.to_le_bytes())
            .unwrap();
        thread::sleep(FREEZE_INTERVAL * 3);
        assert_eq!(read_u32(&h.session, GOLD), 1);
    }

    #[test]
    fn detach_reverts_patches_and_blocks_access() {
        let h = harness();
        h.session
            .apply_patch(CODE, &[0x90, 0x90], "no damage")
            .unwrap();
        assert!(h.session.detach().is_empty());
        let mut b = [0u8; 2];
        h.session.inner.target.read(CODE, &mut b).unwrap();
        assert_eq!(b, [0x29, 0xC8]);
        assert!(h.session.read(GOLD, &mut [0u8; 4]).is_err());
        assert_eq!(*h.stops.lock().unwrap(), vec![StopReason::Detached]);
    }

    #[test]
    fn watchdog_stops_on_anticheat_and_reverts() {
        let h = harness();
        h.session
            .apply_patch(CODE, &[0x90, 0x90], "no damage")
            .unwrap();
        h.anticheat.store(true, Ordering::SeqCst);
        wait_for(|| !h.session.is_active());
        let mut b = [0u8; 2];
        h.session.inner.target.read(CODE, &mut b).unwrap();
        assert_eq!(b, [0x29, 0xC8]);
        assert!(matches!(
            h.stops.lock().unwrap()[0],
            StopReason::AntiCheat { .. }
        ));
    }

    #[test]
    fn watchdog_notices_exit_once() {
        let h = harness();
        h.alive.store(false, Ordering::SeqCst);
        wait_for(|| !h.session.is_active());
        drop(h.session);
        assert_eq!(*h.stops.lock().unwrap(), vec![StopReason::ProcessExited]);
    }
}
