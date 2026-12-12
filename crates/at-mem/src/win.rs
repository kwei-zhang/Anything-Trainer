//! Windows implementation: processes, memory, modules, and the watchdog checks.

use std::collections::HashSet;
use std::ffi::c_void;
use std::path::Path;

use at_core::data::SIGNATURES;
use at_core::guard::{GuardToken, Verdict};
use at_core::memory::{MemorySource, Module, Region};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_ALL};
use windows::Win32::System::Diagnostics::Debug::{
    FlushInstructionCache, ReadProcessMemory, WriteProcessMemory,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, PROCESSENTRY32W,
    Process32FirstW, Process32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_PRIVATE, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION,
    PAGE_EXECUTE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD,
    PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, PAGE_WRITECOPY, VirtualAllocEx,
    VirtualFreeEx, VirtualProtectEx, VirtualQueryEx,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, PROCESS_CREATE_THREAD, PROCESS_NAME_WIN32,
    PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE, QueryFullProcessImageNameW,
    WaitForSingleObject,
};
use windows::core::PWSTR;

use crate::ProcessInfo;
use crate::session::{StopReason, Target};

/// An owned process handle.
struct Handle(HANDLE);

// SAFETY: a process handle may be used from any thread; the APIs used here
// are thread-safe.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: we own the handle and close it once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Lower-case, backslash-separated, without a trailing separator.
fn norm(path: &str) -> String {
    path.replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

pub(crate) fn is_inside(path: &str, root: &Path) -> bool {
    let root = norm(&root.to_string_lossy());
    let path = norm(path);
    path.len() > root.len() && path.starts_with(&root) && path.as_bytes()[root.len()] == b'\\'
}

/// (pid, exe file name) of every process.
fn process_list() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    // SAFETY: plain Toolhelp calls on a snapshot we own.
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let snap = Handle(snap);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut ok = Process32FirstW(snap.0, &mut entry).is_ok();
        while ok {
            out.push((entry.th32ProcessID, wide_to_string(&entry.szExeFile)));
            ok = Process32NextW(snap.0, &mut entry).is_ok();
        }
    }
    out
}

fn process_path(pid: u32) -> Option<String> {
    // SAFETY: query-only handle, closed by `Handle`.
    unsafe {
        let h = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h.0, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

pub(crate) fn game_processes(root: &Path) -> Vec<ProcessInfo> {
    let me = std::process::id();
    process_list()
        .into_iter()
        .filter(|(pid, _)| *pid != 0 && *pid != me)
        .filter_map(|(pid, name)| {
            let path = process_path(pid)?;
            is_inside(&path, root).then_some(ProcessInfo { pid, name, path })
        })
        .collect()
}

pub(crate) struct WinProcess {
    handle: Handle,
    pid: u32,
    token: GuardToken,
    /// Lower-case file names of every anti-cheat signature (DLLs, EXEs, drivers).
    anticheat_files: HashSet<String>,
    /// Lower-case process names of the anti-cheats this game ships with.
    game_anticheat_processes: HashSet<String>,
}

impl WinProcess {
    pub(crate) fn open(pid: u32, token: GuardToken) -> Result<(WinProcess, ProcessInfo), String> {
        if pid == std::process::id() {
            return Err("Anything Trainer can't attach to itself.".into());
        }
        let name = process_list()
            .into_iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, n)| n)
            .ok_or("That process is no longer running.")?;
        let path = process_path(pid).ok_or("Couldn't read the process's location.")?;
        if !is_inside(&path, token.root()) {
            return Err(format!(
                "{name} isn't part of {}. Only processes started from the checked game folder can be attached.",
                token.game()
            ));
        }
        let access = PROCESS_VM_READ
            | PROCESS_VM_WRITE
            | PROCESS_VM_OPERATION
            | PROCESS_QUERY_INFORMATION
            | PROCESS_SYNCHRONIZE
            | PROCESS_CREATE_THREAD;
        // SAFETY: opening a handle; ownership passes to `Handle`.
        let handle = unsafe { OpenProcess(access, false, pid) }.map_err(|e| {
            format!("Windows refused access to {name} ({e}). If the game runs as administrator, run Anything Trainer as administrator too.")
        })?;
        let mut anticheat_files = HashSet::new();
        let mut game_anticheat_processes = HashSet::new();
        for sig in SIGNATURES.iter() {
            anticheat_files.extend(
                sig.files
                    .iter()
                    .chain(&sig.processes)
                    .map(|f| f.to_lowercase()),
            );
            if token.anticheats().iter().any(|a| a == &sig.name) {
                game_anticheat_processes.extend(sig.processes.iter().map(|p| p.to_lowercase()));
            }
        }
        let process = WinProcess {
            handle: Handle(handle),
            pid,
            token,
            anticheat_files,
            game_anticheat_processes,
        };
        Ok((process, ProcessInfo { pid, name, path }))
    }

    fn signature_name(&self, file: &str) -> String {
        let file = file.to_lowercase();
        SIGNATURES
            .iter()
            .find(|s| {
                s.files
                    .iter()
                    .chain(&s.processes)
                    .any(|f| f.to_lowercase() == file)
            })
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "An anti-cheat".into())
    }

    fn query(&self, addr: u64) -> Option<MEMORY_BASIC_INFORMATION> {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: VirtualQueryEx writes at most `size_of` bytes into `mbi`.
        let n = unsafe {
            VirtualQueryEx(
                self.handle.0,
                Some(addr as *const c_void),
                &mut mbi,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        (n != 0).then_some(mbi)
    }
}

const WRITABLE: u32 =
    PAGE_READWRITE.0 | PAGE_WRITECOPY.0 | PAGE_EXECUTE_READWRITE.0 | PAGE_EXECUTE_WRITECOPY.0;
const EXECUTABLE: u32 =
    PAGE_EXECUTE.0 | PAGE_EXECUTE_READ.0 | PAGE_EXECUTE_READWRITE.0 | PAGE_EXECUTE_WRITECOPY.0;

impl MemorySource for WinProcess {
    fn regions(&self) -> Result<Vec<Region>, String> {
        let mut out = Vec::new();
        let mut addr = 0u64;
        while let Some(mbi) = self.query(addr) {
            let base = mbi.BaseAddress as u64;
            let size = mbi.RegionSize as u64;
            let protect = mbi.Protect.0;
            let usable = mbi.State == MEM_COMMIT
                && (mbi.Type == MEM_PRIVATE || mbi.Type == MEM_IMAGE)
                && protect & (PAGE_NOACCESS.0 | PAGE_GUARD.0) == 0
                && protect != PAGE_EXECUTE.0;
            if usable {
                out.push(Region {
                    base,
                    size,
                    writable: protect & WRITABLE != 0,
                    executable: protect & EXECUTABLE != 0,
                    image: mbi.Type == MEM_IMAGE,
                });
            }
            let next = base.saturating_add(size);
            if next <= addr {
                break;
            }
            addr = next;
        }
        Ok(out)
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut read = 0usize;
        // SAFETY: `buf` is valid for `buf.len()` bytes.
        unsafe {
            ReadProcessMemory(
                self.handle.0,
                addr as *const c_void,
                buf.as_mut_ptr().cast(),
                buf.len(),
                Some(&mut read),
            )
        }
        .map_err(|e| format!("couldn't read {addr:#x}: {e}"))?;
        if read != buf.len() {
            return Err(format!("only part of {addr:#x} could be read"));
        }
        Ok(())
    }

    fn write(&self, addr: u64, data: &[u8]) -> Result<(), String> {
        let write = || {
            let mut written = 0usize;
            // SAFETY: `data` is valid for `data.len()` bytes.
            unsafe {
                WriteProcessMemory(
                    self.handle.0,
                    addr as *const c_void,
                    data.as_ptr().cast(),
                    data.len(),
                    Some(&mut written),
                )
            }
            .ok()
            .filter(|_| written == data.len())
        };
        if write().is_none() {
            // Read-only or code pages: lift the protection for this write only.
            let mut old = PAGE_PROTECTION_FLAGS::default();
            // SAFETY: changes protection of the target's pages, restored below.
            unsafe {
                VirtualProtectEx(
                    self.handle.0,
                    addr as *const c_void,
                    data.len(),
                    PAGE_EXECUTE_READWRITE,
                    &mut old,
                )
            }
            .map_err(|e| format!("couldn't make {addr:#x} writable: {e}"))?;
            let result = write();
            let mut ignored = PAGE_PROTECTION_FLAGS::default();
            // SAFETY: restores the protection saved above.
            unsafe {
                let _ = VirtualProtectEx(
                    self.handle.0,
                    addr as *const c_void,
                    data.len(),
                    old,
                    &mut ignored,
                );
            }
            result.ok_or_else(|| format!("couldn't write {addr:#x}"))?;
        }
        // SAFETY: flushing the target's instruction cache for the written range.
        unsafe {
            let _ = FlushInstructionCache(self.handle.0, Some(addr as *const c_void), data.len());
        }
        Ok(())
    }
}

impl Target for WinProcess {
    #[cfg(target_arch = "x86_64")]
    fn watch_writes(
        &self,
        wow64: bool,
        addr: u64,
        size: usize,
        duration: std::time::Duration,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<(u64, u32)>, String> {
        crate::debug::watch_writes(self.pid, wow64, addr, size, duration, cancel)
    }

    fn alloc(&self, size: usize, executable: bool) -> Result<u64, String> {
        let protect = if executable {
            PAGE_EXECUTE_READWRITE
        } else {
            PAGE_READWRITE
        };
        // SAFETY: reserves fresh pages in the target; nothing of ours is touched.
        let p = unsafe {
            VirtualAllocEx(
                self.handle.0,
                None,
                size.max(1),
                MEM_COMMIT | MEM_RESERVE,
                protect,
            )
        };
        if p.is_null() {
            return Err(format!(
                "Windows wouldn't reserve memory in the game: {}",
                windows::core::Error::from_thread()
            ));
        }
        Ok(p as u64)
    }

    fn free(&self, addr: u64) {
        // SAFETY: releases pages this session reserved with `alloc`.
        unsafe {
            let _ = VirtualFreeEx(self.handle.0, addr as *mut c_void, 0, MEM_RELEASE);
        }
    }

    fn run_thread(
        &self,
        start: u64,
        param: u64,
        timeout: std::time::Duration,
    ) -> Result<(), String> {
        type Start = unsafe extern "system" fn(*mut c_void) -> u32;
        // SAFETY: `start` is code this session wrote into the game; the
        // function pointer is only ever called in the game's process.
        let thread = unsafe {
            let start: Start = std::mem::transmute::<usize, Start>(start as usize);
            CreateRemoteThread(
                self.handle.0,
                None,
                0,
                Some(start),
                Some(param as *const c_void),
                0,
                None,
            )
        }
        .map_err(|e| format!("Windows wouldn't start a thread in the game: {e}"))?;
        let thread = Handle(thread);
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: waiting on our own thread handle.
        if unsafe { WaitForSingleObject(thread.0, ms) } == WAIT_TIMEOUT {
            return Err(format!(
                "{} ({} seconds). The game may be paused or loading; try again.",
                at_core::unity::batch::TIMED_OUT,
                timeout.as_secs()
            ));
        }
        Ok(())
    }

    fn is_alive(&self) -> bool {
        // SAFETY: zero-timeout wait on our handle.
        unsafe { WaitForSingleObject(self.handle.0, 0) == WAIT_TIMEOUT }
    }

    fn modules(&self) -> Result<Vec<Module>, String> {
        let mut out = Vec::new();
        // SAFETY: Toolhelp module snapshot we own.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, self.pid)
                .map_err(|e| format!("couldn't list the game's modules: {e}"))?;
            let snap = Handle(snap);
            let mut entry = MODULEENTRY32W {
                dwSize: size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Module32FirstW(snap.0, &mut entry).is_ok();
            while ok {
                out.push(Module {
                    name: wide_to_string(&entry.szModule),
                    base: entry.modBaseAddr as u64,
                    size: entry.modBaseSize as u64,
                    path: wide_to_string(&entry.szExePath),
                });
                ok = Module32NextW(snap.0, &mut entry).is_ok();
            }
        }
        Ok(out)
    }

    fn safety_check(&self) -> Result<(), StopReason> {
        // 1. Anti-cheat code inside the game.
        if let Ok(modules) = self.modules()
            && let Some(m) = modules
                .iter()
                .find(|m| self.anticheat_files.contains(&m.name.to_lowercase()))
        {
            return Err(StopReason::AntiCheat {
                name: self.signature_name(&m.name),
            });
        }
        // 2. The game's anti-cheat running, or any anti-cheat started from its folder.
        for (pid, name) in process_list() {
            let lower = name.to_lowercase();
            if !self.anticheat_files.contains(&lower) {
                continue;
            }
            let from_game = || process_path(pid).is_some_and(|p| is_inside(&p, self.token.root()));
            if self.game_anticheat_processes.contains(&lower) || from_game() {
                return Err(StopReason::AntiCheat {
                    name: self.signature_name(&name),
                });
            }
        }
        // 3. Offline-only games must have no internet connections.
        if self.token.verdict() == Verdict::OfflineOnly
            && let Some(remote) = remote_connections(self.pid).into_iter().next()
        {
            return Err(StopReason::Online { remote });
        }
        Ok(())
    }
}

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
/// MIB_TCP_STATE values from SYN_SENT (3) to CLOSE_WAIT (8): a live connection.
const LIVE_STATES: std::ops::RangeInclusive<u32> = 3..=8;

fn tcp_table(family: u32) -> Option<Vec<u8>> {
    let mut size = 0u32;
    // SAFETY: first call only asks for the size.
    unsafe {
        GetExtendedTcpTable(None, &mut size, false, family, TCP_TABLE_OWNER_PID_ALL, 0);
    }
    for _ in 0..3 {
        // u32 storage keeps the table aligned.
        let mut buf = vec![0u32; (size as usize).div_ceil(4) + 64];
        let mut len = (buf.len() * 4) as u32;
        // SAFETY: `buf` holds `len` bytes.
        let rc = unsafe {
            GetExtendedTcpTable(
                Some(buf.as_mut_ptr().cast()),
                &mut len,
                false,
                family,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            )
        };
        if rc == 0 {
            let bytes: Vec<u8> = buf.iter().flat_map(|w| w.to_ne_bytes()).collect();
            return Some(bytes[..len as usize].to_vec());
        }
        size = len;
    }
    None
}

fn u32_at(b: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes(b[off..off + 4].try_into().unwrap())
}

/// Remote "address:port" of the process's connections to other machines.
/// The visible top-level windows of `pid`, and whether one of the
/// process's windows is in front.
pub(crate) fn windows_of(pid: u32) -> (Vec<crate::window::Candidate>, bool) {
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetClientRect, GetForegroundWindow, GetWindow,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    use windows::core::BOOL;

    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: `list` is the Vec passed to EnumWindows below, alive for the call.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        BOOL(1)
    }
    let owner_of = |hwnd: HWND| {
        let mut owner = 0u32;
        // SAFETY: plain query of a window handle.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner)) };
        owner
    };
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: the callback only pushes into `all`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&mut all as *mut Vec<HWND> as isize)) };
    let mut out = Vec::new();
    for hwnd in all {
        // SAFETY: queries of window handles; a window closing meanwhile only
        // makes them fail.
        unsafe {
            if owner_of(hwnd) != pid
                || !IsWindowVisible(hwnd).as_bool()
                || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid())
            {
                continue;
            }
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_err() {
                continue;
            }
            let mut origin = POINT::default();
            if !ClientToScreen(hwnd, &mut origin).as_bool() {
                continue;
            }
            out.push(crate::window::Candidate {
                rect: crate::window::WindowRect {
                    x: origin.x,
                    y: origin.y,
                    width: (client.right - client.left).max(0) as u32,
                    height: (client.bottom - client.top).max(0) as u32,
                },
                minimized: IsIconic(hwnd).as_bool(),
            });
        }
    }
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    let foreground = !front.is_invalid() && owner_of(front) == pid;
    (out, foreground)
}

pub(crate) fn remote_connections(pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = tcp_table(AF_INET) {
        // MIB_TCPROW_OWNER_PID: state, local addr, local port, remote addr, remote port, pid.
        let n = u32_at(&t, 0) as usize;
        for row in (0..n).map(|i| 4 + i * 24).take_while(|o| o + 24 <= t.len()) {
            let (state, owner) = (u32_at(&t, row), u32_at(&t, row + 20));
            let ip = &t[row + 12..row + 16];
            let port = u16::from_be_bytes([t[row + 16], t[row + 17]]);
            if owner == pid && LIVE_STATES.contains(&state) && ip[0] != 127 && ip != [0, 0, 0, 0] {
                out.push(format!("{}.{}.{}.{}:{port}", ip[0], ip[1], ip[2], ip[3]));
            }
        }
    }
    if let Some(t) = tcp_table(AF_INET6) {
        // MIB_TCP6ROW_OWNER_PID: local addr[16], scope, port, remote addr[16], scope, port, state, pid.
        let n = u32_at(&t, 0) as usize;
        for row in (0..n).map(|i| 4 + i * 56).take_while(|o| o + 56 <= t.len()) {
            let ip: [u8; 16] = t[row + 24..row + 40].try_into().unwrap();
            let port = u16::from_be_bytes([t[row + 44], t[row + 45]]);
            let (state, owner) = (u32_at(&t, row + 48), u32_at(&t, row + 52));
            let addr = std::net::Ipv6Addr::from(ip);
            let local = addr.is_loopback()
                || addr.is_unspecified()
                || addr
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified());
            if owner == pid && LIVE_STATES.contains(&state) && !local {
                out.push(format!("[{addr}]:{port}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_checks_whole_folder_names() {
        let root = Path::new(r"D:\Games\Hades");
        assert!(is_inside(r"D:\Games\Hades\x64\Hades.exe", root));
        assert!(is_inside(r"d:/games/hades/Hades.exe", root));
        assert!(!is_inside(r"D:\Games\Hades II\Hades2.exe", root));
        assert!(!is_inside(r"D:\Games\Hades", root));
    }

    #[test]
    fn lists_this_test_process() {
        let me = std::process::id();
        assert!(process_list().iter().any(|(pid, _)| *pid == me));
        assert!(process_path(me).is_some());
    }
}
