//! "Find what writes this address": a short debugger session with a
//! hardware write breakpoint on every thread of the game. 32-bit games run
//! under WOW64: their threads' debug registers are set through the WOW64
//! context, and their breakpoints arrive as the WX86 exception codes.
//!
//! Safety for the game: the debugger never kills it (kill-on-exit is off),
//! passes every exception that isn't ours back to the game, clears the
//! breakpoints from every thread before detaching, and swallows breakpoint
//! hits that were already in flight while it cleared them.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, EXCEPTION_BREAKPOINT,
    EXCEPTION_SINGLE_STEP, HANDLE, NTSTATUS, STATUS_WX86_BREAKPOINT, STATUS_WX86_SINGLE_STEP,
};
use windows::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_DEBUG_REGISTERS_AMD64, CREATE_PROCESS_DEBUG_EVENT, CREATE_THREAD_DEBUG_EVENT,
    ContinueDebugEvent, DEBUG_EVENT, DebugActiveProcess, DebugActiveProcessStop,
    DebugSetProcessKillOnExit, EXCEPTION_DEBUG_EVENT, EXIT_PROCESS_DEBUG_EVENT,
    EXIT_THREAD_DEBUG_EVENT, GetThreadContext, LOAD_DLL_DEBUG_EVENT, SetThreadContext,
    WOW64_CONTEXT, WOW64_CONTEXT_DEBUG_REGISTERS, WaitForDebugEvent, Wow64GetThreadContext,
    Wow64SetThreadContext,
};
use windows::Win32::System::Threading::{
    OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT,
    THREAD_SUSPEND_RESUME,
};

/// Most distinct writers recorded before stopping early.
const MAX_WRITERS: usize = 64;
/// How long to wait for the debugger to settle in after attaching.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);

/// DR7 bits for slot 0: local enable, condition and length.
const DR7_SLOT0: u64 = 0b11 | (0b1111 << 16);

fn dr7_for(size: usize) -> u64 {
    let len = match size {
        1 => 0b00,
        2 => 0b01,
        8 => 0b10,
        _ => 0b11, // 4 bytes
    };
    1 | (0b01 << 16) | (len << 18)
}

/// The debug registers a watch uses, whatever the thread's bitness.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct DebugRegs {
    dr0: u64,
    dr6: u64,
    dr7: u64,
}

/// Whether a debug event's exception is a breakpoint, or a single step,
/// as a 64-bit thread or a WOW64 (32-bit) thread reports it.
fn is_breakpoint(code: NTSTATUS) -> bool {
    code == EXCEPTION_BREAKPOINT || code == STATUS_WX86_BREAKPOINT
}

fn is_single_step(code: NTSTATUS) -> bool {
    code == EXCEPTION_SINGLE_STEP || code == STATUS_WX86_SINGLE_STEP
}

/// `GetThreadContext` needs a 16-byte aligned `CONTEXT`.
#[repr(C, align(16))]
struct Aligned(CONTEXT);

struct ThreadHandle(HANDLE);

impl Drop for ThreadHandle {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open_thread(tid: u32) -> Option<ThreadHandle> {
    unsafe {
        OpenThread(
            THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME,
            false,
            tid,
        )
    }
    .ok()
    .map(ThreadHandle)
}

/// Edit a thread's debug registers, through the WOW64 context for a 32-bit
/// game. `suspend` is needed unless the whole process is stopped in a debug
/// event.
fn edit_debug_registers(
    tid: u32,
    suspend: bool,
    wow64: bool,
    f: impl FnOnce(&mut DebugRegs),
) -> bool {
    let Some(h) = open_thread(tid) else {
        return false;
    };
    if suspend && unsafe { SuspendThread(h.0) } == u32::MAX {
        return false;
    }
    let ok = if wow64 {
        let mut ctx = WOW64_CONTEXT {
            ContextFlags: WOW64_CONTEXT_DEBUG_REGISTERS,
            ..Default::default()
        };
        unsafe { Wow64GetThreadContext(h.0, &mut ctx) }.is_ok() && {
            let mut r = DebugRegs {
                dr0: ctx.Dr0.into(),
                dr6: ctx.Dr6.into(),
                dr7: ctx.Dr7.into(),
            };
            f(&mut r);
            // A 32-bit game's addresses and DR7 bits fit in 32 bits.
            ctx.Dr0 = r.dr0 as u32;
            ctx.Dr6 = r.dr6 as u32;
            ctx.Dr7 = r.dr7 as u32;
            unsafe { Wow64SetThreadContext(h.0, &ctx) }.is_ok()
        }
    } else {
        let mut ctx = Aligned(unsafe { std::mem::zeroed() });
        ctx.0.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
        unsafe { GetThreadContext(h.0, &mut ctx.0) }.is_ok() && {
            let c: &mut CONTEXT = &mut ctx.0;
            let mut r = DebugRegs {
                dr0: c.Dr0,
                dr6: c.Dr6,
                dr7: c.Dr7,
            };
            f(&mut r);
            (c.Dr0, c.Dr6, c.Dr7) = (r.dr0, r.dr6, r.dr7);
            unsafe { SetThreadContext(h.0, &ctx.0) }.is_ok()
        }
    };
    if suspend {
        unsafe { ResumeThread(h.0) };
    }
    ok
}

/// Whether the single-step on `tid` came from our breakpoint (and clear it).
fn take_our_hit(tid: u32, wow64: bool) -> bool {
    let mut ours = false;
    edit_debug_registers(tid, false, wow64, |r| {
        ours = r.dr6 & 1 != 0;
        r.dr6 = 0;
    });
    ours
}

/// Detaches the debugger however the watch ends.
struct Attached(u32);

impl Drop for Attached {
    fn drop(&mut self) {
        let _ = unsafe { DebugActiveProcessStop(self.0) };
    }
}

fn close(h: HANDLE) {
    if !h.is_invalid() && !h.0.is_null() {
        let _ = unsafe { CloseHandle(h) };
    }
}

struct Watch {
    pid: u32,
    addr: u64,
    dr7: u64,
    /// A 32-bit game, running under WOW64.
    wow64: bool,
    threads: HashSet<u32>,
    armed: bool,
    exited: bool,
    hits: HashMap<u64, u32>,
}

impl Watch {
    fn arm(&self, tid: u32) {
        let (addr, dr7) = (self.addr, self.dr7);
        edit_debug_registers(tid, false, self.wow64, |r| {
            r.dr0 = addr;
            r.dr6 = 0;
            r.dr7 = (r.dr7 & !DR7_SLOT0) | dr7;
        });
    }

    fn disarm_all(&self) {
        for &tid in &self.threads {
            edit_debug_registers(tid, true, self.wow64, |r| {
                r.dr0 = 0;
                r.dr6 = 0;
                r.dr7 &= !DR7_SLOT0;
            });
        }
    }

    /// Handle one debug event; returns how to continue it.
    fn handle(&mut self, ev: &DEBUG_EVENT, draining: bool) -> NTSTATUS {
        let tid = ev.dwThreadId;
        match ev.dwDebugEventCode {
            CREATE_PROCESS_DEBUG_EVENT => {
                close(unsafe { ev.u.CreateProcessInfo }.hFile);
                self.threads.insert(tid);
            }
            CREATE_THREAD_DEBUG_EVENT => {
                self.threads.insert(tid);
                if self.armed && !draining {
                    self.arm(tid);
                }
            }
            EXIT_THREAD_DEBUG_EVENT => {
                self.threads.remove(&tid);
            }
            LOAD_DLL_DEBUG_EVENT => close(unsafe { ev.u.LoadDll }.hFile),
            EXIT_PROCESS_DEBUG_EVENT => self.exited = true,
            EXCEPTION_DEBUG_EVENT => {
                let rec = unsafe { ev.u.Exception }.ExceptionRecord;
                if is_breakpoint(rec.ExceptionCode) && !self.armed {
                    // The break-in that attaching causes (a WX86 breakpoint
                    // when it lands in a 32-bit game's own code): every
                    // existing thread has been reported, so arm them all.
                    for &t in &self.threads {
                        self.arm(t);
                    }
                    self.armed = true;
                } else if is_single_step(rec.ExceptionCode)
                    && (take_our_hit(tid, self.wow64)
                        || (draining && self.hits.contains_key(&(rec.ExceptionAddress as u64))))
                {
                    if !draining {
                        *self.hits.entry(rec.ExceptionAddress as u64).or_insert(0) += 1;
                    }
                } else {
                    return DBG_EXCEPTION_NOT_HANDLED;
                }
            }
            _ => {}
        }
        DBG_CONTINUE
    }

    fn next_event(&mut self, wait_ms: u32, draining: bool) -> bool {
        let mut ev = DEBUG_EVENT::default();
        if unsafe { WaitForDebugEvent(&mut ev, wait_ms) }.is_err() {
            return false;
        }
        let status = self.handle(&ev, draining);
        let _ = unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status) };
        true
    }

    fn run(&mut self, duration: Duration, cancel: &AtomicBool) -> Result<(), String> {
        unsafe { DebugActiveProcess(self.pid) }.map_err(|e| {
            format!(
                "Couldn't start watching the game ({}). Another debugger may already be attached.",
                e.message()
            )
        })?;
        let _attached = Attached(self.pid);
        let _ = unsafe { DebugSetProcessKillOnExit(false) };

        let start = Instant::now();
        while !self.armed {
            if self.exited {
                return Err("The game closed.".into());
            }
            if start.elapsed() > ATTACH_TIMEOUT {
                return Err("The game didn't respond to the debugger.".into());
            }
            self.next_event(100, false);
        }
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline
            && !cancel.load(Ordering::SeqCst)
            && !self.exited
            && self.hits.len() < MAX_WRITERS
        {
            self.next_event(50, false);
        }
        if self.exited {
            return Err("The game closed while it was being watched.".into());
        }
        self.disarm_all();
        // Let hits that were already on their way arrive and be swallowed.
        let mut quiet = 0;
        while quiet < 2 && !self.exited {
            if self.next_event(100, true) {
                quiet = 0;
            } else {
                quiet += 1;
            }
        }
        Ok(())
    }
}

/// Watch `addr` for `duration` (or until `cancel`) and return the address
/// after each instruction that wrote it, with how often it did. `wow64` is
/// for 32-bit games.
pub(crate) fn watch_writes(
    pid: u32,
    wow64: bool,
    addr: u64,
    size: usize,
    duration: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<(u64, u32)>, String> {
    if !matches!(size, 1 | 2 | 4 | 8) || !addr.is_multiple_of(size as u64) {
        return Err(format!(
            "Watching needs a 1, 2, 4 or 8 byte value at an address that is a multiple of its size (got {size} bytes at 0x{addr:X})."
        ));
    }
    if wow64 && addr > u64::from(u32::MAX) {
        return Err(format!("0x{addr:X} is outside a 32-bit game's memory."));
    }
    // The debug APIs belong to the thread that attached, so use our own.
    thread::scope(|s| {
        s.spawn(|| {
            let mut w = Watch {
                pid,
                addr,
                dr7: dr7_for(size),
                wow64,
                threads: HashSet::new(),
                armed: false,
                exited: false,
                hits: HashMap::new(),
            };
            w.run(duration, cancel)?;
            let mut hits: Vec<(u64, u32)> = w.hits.into_iter().collect();
            hits.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            Ok(hits)
        })
        .join()
        .map_err(|_| "The watcher stopped unexpectedly.".to_string())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dr7_encodes_write_breakpoints() {
        assert_eq!(dr7_for(1), 1 | (1 << 16));
        assert_eq!(dr7_for(4), 1 | (1 << 16) | (0b11 << 18));
        assert_eq!(dr7_for(8), 1 | (1 << 16) | (0b10 << 18));
        assert_eq!(dr7_for(2) & !DR7_SLOT0, 0);
    }

    #[test]
    fn rejects_misaligned_watches() {
        let cancel = AtomicBool::new(false);
        assert!(watch_writes(1, false, 0x1002, 4, Duration::ZERO, &cancel).is_err());
        assert!(watch_writes(1, false, 0x1000, 3, Duration::ZERO, &cancel).is_err());
        let far = watch_writes(1, true, 0x1_0000_0000, 4, Duration::ZERO, &cancel);
        assert!(far.unwrap_err().contains("32-bit"));
    }

    #[test]
    fn wow64_exceptions_count_as_ours() {
        assert!(is_breakpoint(EXCEPTION_BREAKPOINT));
        assert!(is_breakpoint(STATUS_WX86_BREAKPOINT));
        assert!(is_single_step(EXCEPTION_SINGLE_STEP));
        assert!(is_single_step(STATUS_WX86_SINGLE_STEP));
        assert!(!is_single_step(EXCEPTION_BREAKPOINT));
        // The WOW64 context asks for the i386 debug registers only.
        assert_eq!(WOW64_CONTEXT_DEBUG_REGISTERS.0, 0x0001_0010);
        // Slot 0's DR7 bits fit the 32-bit register.
        assert!(dr7_for(8) <= u64::from(u32::MAX));
    }
}
