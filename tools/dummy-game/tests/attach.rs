//! End to end on Windows: start dummy-game, attach through the guard, and
//! check scans, writes, freezes, pattern search, patches and the watchdog
//! against what the game itself reports.
#![cfg(windows)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use at_core::code::{MAX_SIGNATURE, make_signature};
use at_core::guard::GuardToken;
use at_core::memory::MemorySource;
use at_core::pattern::{self, Pattern, Scope};
use at_core::scanner::{Condition, Scan, ScanOptions};
use at_core::steam::SteamClient;
use at_core::value::ValueType;
use at_mem::StopReason;

const EXE: &str = env!("CARGO_BIN_EXE_dummy-game");
/// A 32-bit build of dummy-game (i686-pc-windows-msvc), set by CI. The
/// 32-bit test is skipped without it.
const X86_EXE_VAR: &str = "DUMMY_GAME_X86";

struct Game {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
}

impl Game {
    fn start() -> Game {
        Game::start_exe(Path::new(EXE))
    }

    fn start_exe(exe: &Path) -> Game {
        let mut child = Command::new(exe)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start dummy-game");
        let stdin = child.stdin.take().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        for _ in 0..3 {
            out.read_line(&mut String::new()).unwrap(); // ready, help, status
        }
        Game { child, stdin, out }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn send(&mut self, line: &str) -> String {
        writeln!(self.stdin, "{line}").unwrap();
        self.stdin.flush().unwrap();
        let mut reply = String::new();
        self.out.read_line(&mut reply).unwrap();
        reply.trim().to_string()
    }

    fn field(&mut self, line: &str, key: &str) -> String {
        let reply = self.send(line);
        reply
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key} in {reply}"))
            .to_string()
    }

    fn addr(&mut self, key: &str) -> u64 {
        let hex = self.field("addr", key);
        u64::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap()
    }

    fn status(&mut self, key: &str) -> String {
        self.field("status", key)
    }
}

impl Drop for Game {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn authorize(folder: &Path) -> Option<GuardToken> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let steam = SteamClient::new(None);
    let (_, token) = rt
        .block_on(at_core::authorize(folder, None, &steam))
        .unwrap();
    token
}

/// Token for the folder dummy-game.exe runs from.
fn token() -> GuardToken {
    authorize(Path::new(EXE).parent().unwrap()).expect("the dummy game's folder is allowed")
}

#[test]
fn scan_write_freeze_pattern_and_patch() {
    let mut game = Game::start();
    let session = at_mem::attach(game.pid(), token(), |_| {}).expect("attach");
    let gold = game.addr("gold");
    let health = game.addr("health");
    let take_damage = game.addr("fn_take_damage");

    // Value scan: 500 gold, earn 7, next scan for 507.
    let opts = ScanOptions::new(ValueType::U32);
    let mut scan = Scan::first(
        &session,
        opts,
        &Condition::Exact {
            value: "500".into(),
        },
    )
    .unwrap();
    assert!(scan.count() >= 1);
    game.send("earn 7");
    scan.next(
        &session,
        &Condition::Exact {
            value: "507".into(),
        },
    )
    .unwrap();
    let hits: Vec<u64> = scan.hits(0, 100).iter().map(|h| h.addr).collect();
    assert!(hits.contains(&gold), "gold at {gold:#x} not in {hits:x?}");
    assert!(hits.len() <= 5, "too many hits left: {}", hits.len());

    // Write.
    session.write(gold, &9999u32.to_le_bytes()).unwrap();
    assert_eq!(game.status("gold"), "9999");

    // Freeze: the game spends gold, the freeze puts it back.
    session
        .set_freeze(1, gold, 1234u32.to_le_bytes().to_vec())
        .unwrap();
    game.send("spend 100");
    std::thread::sleep(at_mem::FREEZE_INTERVAL * 4);
    assert_eq!(game.status("gold"), "1234");
    session.clear_freeze(1);
    // Let a freeze write already under way finish before the game spends.
    std::thread::sleep(at_mem::FREEZE_INTERVAL * 2);
    game.send("spend 34");
    assert_eq!(game.status("gold"), "1200");

    // Pattern scan finds take_damage by its first bytes.
    let mut first = [0u8; 16];
    session.read(take_damage, &mut first).unwrap();
    let text = first
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    let modules = session.modules().unwrap();
    let found = pattern::scan(
        &session,
        &Pattern::parse(&text).unwrap(),
        Scope::Code,
        &modules,
    )
    .unwrap();
    assert!(found.iter().any(|m| m.address == take_damage), "{found:?}");
    assert!(
        found
            .iter()
            .any(|m| m.location.starts_with("dummy-game.exe+"))
    );

    // Code patch: make take_damage return at once, then undo it.
    let id = session
        .apply_patch(take_damage, &[0xC3], "no damage")
        .unwrap();
    game.send("damage 10");
    assert_eq!(game.status("health"), "100");
    session.revert_patch(id).unwrap();
    game.send("damage 10");
    assert_eq!(game.status("health"), "90");
    let mut h = [0u8; 4];
    session.read(health, &mut h).unwrap();
    assert_eq!(i32::from_le_bytes(h), 90);

    // Detaching undoes patches that are still applied.
    session
        .apply_patch(take_damage, &[0xC3], "no damage")
        .unwrap();
    assert!(session.detach().is_empty());
    game.send("damage 10");
    assert_eq!(game.status("health"), "80");
    assert!(
        session.read(health, &mut h).is_err(),
        "no access after detach"
    );
}

/// The scan route end to end: find what writes gold, make a signature for
/// that instruction, and patch it out.
#[test]
fn find_writers_signature_and_nop() {
    find_writers_signature_and_nop_in(Path::new(EXE), "x64");
}

/// The same hunt in a 32-bit game, which the debugger watches through WOW64.
#[test]
fn find_writers_signature_and_nop_32_bit() {
    let Some(exe) = std::env::var_os(X86_EXE_VAR) else {
        eprintln!("{X86_EXE_VAR} isn't set; skipping the 32-bit hunt.");
        return;
    };
    find_writers_signature_and_nop_in(Path::new(&exe), "x86");
}

fn find_writers_signature_and_nop_in(exe: &Path, arch: &str) {
    let mut game = Game::start_exe(exe);
    let token = authorize(exe.parent().unwrap()).expect("the dummy game's folder is allowed");
    let session = at_mem::attach(game.pid(), token, |_| {}).expect("attach");
    assert_eq!(session.info().arch, arch);
    let gold = game.addr("gold");
    let cancel = AtomicBool::new(false);

    let writers = std::thread::scope(|s| {
        let watch = s.spawn(|| session.find_writers(gold, 4, Duration::from_secs(20), &cancel));
        // Give the debugger time to arm every thread, then spend twice.
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(game.field("spend 3", "gold"), "497");
        assert_eq!(game.field("spend 3", "gold"), "494");
        cancel.store(true, Ordering::SeqCst);
        watch.join().unwrap()
    })
    .expect("find writers");
    // The game still runs normally after the debugger left.
    assert_eq!(game.field("earn 6", "gold"), "500");

    let writer = writers
        .iter()
        .find(|w| w.location.starts_with("dummy-game.exe+"))
        .unwrap_or_else(|| panic!("no writer in the game: {writers:?}"));
    assert!(writer.count >= 2, "{writer:?}");
    let instr = writer.instruction.as_ref().expect("decoded");
    assert!(instr.writes_memory, "{instr:?}");

    // A signature finds that instruction again, and only it.
    let modules = session.modules().unwrap();
    let module = modules.iter().find(|m| m.name == "dummy-game.exe").unwrap();
    let mut code = vec![0u8; MAX_SIGNATURE + 16];
    session.read(instr.address, &mut code).unwrap();
    let sig = make_signature(&code, instr.address, arch, |p| {
        pattern::scan(&session, p, Scope::Module(module), &modules).map(|m| m.len())
    })
    .expect("signature");
    let found = pattern::scan(
        &session,
        &Pattern::parse(&sig).unwrap(),
        Scope::Module(module),
        &modules,
    )
    .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].address, instr.address);

    // NOP the write: spending no longer costs gold.
    session
        .apply_patch(instr.address, &vec![0x90; instr.len()], "infinite gold")
        .unwrap();
    assert_eq!(game.field("spend 50", "gold"), "500");
    assert!(session.detach().is_empty());
    assert_eq!(game.field("spend 50", "gold"), "450");
}

#[test]
fn watchdog_reports_the_game_closing() {
    let mut game = Game::start();
    let stops = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&stops);
    let session = at_mem::attach(game.pid(), token(), move |r| {
        seen.lock().unwrap().push(r.clone())
    })
    .unwrap();
    writeln!(game.stdin, "quit").unwrap();
    game.stdin.flush().unwrap();
    for _ in 0..50 {
        if !session.is_active() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!session.is_active());
    assert_eq!(*stops.lock().unwrap(), vec![StopReason::ProcessExited]);
}

#[test]
fn refuses_a_process_from_another_folder() {
    let game = Game::start();
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("Other.exe"), b"MZ").unwrap();
    let token = authorize(other.path()).expect("an empty game folder is allowed");
    let err = at_mem::attach(game.pid(), token, |_| {})
        .err()
        .expect("refused");
    assert!(err.contains("isn't part of"), "{err}");
}

#[test]
fn a_folder_with_anticheat_gets_no_token() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(EXE, dir.path().join("dummy-game.exe")).unwrap();
    std::fs::create_dir(dir.path().join("EasyAntiCheat")).unwrap();
    std::fs::write(dir.path().join("EasyAntiCheat/EasyAntiCheat_x64.dll"), b"x").unwrap();
    assert!(
        authorize(dir.path()).is_none(),
        "unidentified game with anti-cheat is blocked"
    );
}
