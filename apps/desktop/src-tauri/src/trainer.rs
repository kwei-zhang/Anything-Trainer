//! The live trainer: attach, scans, the cheat table, hotkeys and patches.
//!
//! Every attach re-runs the PvP guard on the game folder. All memory access
//! goes through the attached `at_mem::Session`, which stops working the
//! moment the watchdog ends the session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use at_core::identify::GameIdentity;
use at_core::memory::{Locator, MemorySource, Module, describe_address};
use at_core::pattern::{self, Pattern, Scope};
use at_core::profile::{
    Cheat, Engines, Implementation, Profile, ProfileGame, Resolved, unity_for, unreal_for,
};
use at_core::saves::locate::{self, Places};
use at_core::scanner::{Condition, Scan, ScanOptions};
use at_core::steam::SteamClient;
use at_core::value::{ValueType, format_address, format_hex_bytes, parse_address, parse_hex_bytes};
use at_mem::{ProcessInfo, Session, SessionInfo, StopReason};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

type Res<T> = Result<T, String>;

/// Most scan results sent to the UI at once.
const MAX_PAGE: usize = 500;

#[derive(Default)]
pub struct TrainerState {
    live: Mutex<Option<Arc<Live>>>,
    generation: AtomicU64,
}

pub(crate) struct Live {
    pub(crate) generation: u64,
    pub(crate) session: Session,
    root: PathBuf,
    /// Who the game is, from the guard's check at attach.
    pub(crate) identity: GameIdentity,
    /// The game as a saved trainer records it.
    pub(crate) game: ProfileGame,
    pub(crate) modules: Mutex<Vec<Module>>,
    scan: Mutex<Option<Scan>>,
    table: Mutex<Table>,
    /// Saved cheats that aren't in the table: save edits, and values the
    /// player has to help find again.
    pending: Mutex<Pending>,
    /// Code patches found again after a game update, waiting for the player
    /// to check them and keep them.
    pub(crate) repairs: Mutex<Vec<RepairPending>>,
    /// Code patches that couldn't be found again; the AI may try.
    pub(crate) broken: Mutex<Vec<BrokenCheat>>,
}

impl Live {
    /// The cheat in the table that uses hotkey `s`.
    pub(crate) fn hotkey_user(&self, s: Shortcut) -> Option<String> {
        let table = self.table.lock().unwrap();
        table
            .entries
            .iter()
            .find(|e| e.hotkey == Some(s))
            .map(|e| e.label.clone())
    }
}

/// A saved code patch found in a new place after a game update. It is in
/// the cheat table, but the saved trainer still has the old one until the
/// player keeps it.
#[derive(Clone)]
pub(crate) struct RepairPending {
    pub(crate) entry: u32,
    pub(crate) profile_id: String,
    pub(crate) cheat_id: String,
    pub(crate) implementation: Implementation,
    /// How alike the new code is to the old, in percent.
    pub(crate) score: u32,
}

/// A saved code patch that wasn't found, even by comparing the code.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrokenCheat {
    profile_id: String,
    cheat_id: String,
    name: String,
    reason: String,
}

#[derive(Default)]
struct Pending {
    saves: Vec<PendingSave>,
    finds: Vec<PendingFind>,
}

struct PendingSave {
    /// "profile id/cheat id".
    key: String,
    cheat: Cheat,
    /// The file the last apply changed, for undo.
    last: Option<PathBuf>,
}

struct PendingFind {
    key: String,
    cheat: Cheat,
    scan: Option<Scan>,
}

#[derive(Default)]
struct Table {
    next_id: u32,
    entries: Vec<Entry>,
}

#[derive(Clone)]
enum Kind {
    Value {
        value_type: ValueType,
        frozen: Option<Vec<u8>>,
        /// Value a saved cheat holds when switched on; None holds the value
        /// found at that moment.
        hold: Option<Vec<u8>>,
    },
    Patch {
        bytes: Vec<u8>,
        patch_id: Option<u32>,
    },
}

#[derive(Clone)]
struct Entry {
    id: u32,
    label: String,
    address: u64,
    /// For values found through pointers (Unity fields, Unreal properties):
    /// followed again on every use, so `address` is only where it was when
    /// added.
    target: Option<Locator>,
    /// Shown instead of the module location, like "Game.Player.gold".
    note: Option<String>,
    kind: Kind,
    hotkey: Option<Shortcut>,
}

impl Entry {
    fn active(&self) -> bool {
        match &self.kind {
            Kind::Value { frozen, .. } => frozen.is_some(),
            Kind::Patch { patch_id, .. } => patch_id.is_some(),
        }
    }
}

/// A cheat-table row as the UI sees it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    id: u32,
    label: String,
    address: String,
    location: String,
    kind: &'static str,
    value_type: Option<ValueType>,
    bytes: Option<String>,
    active: bool,
    hotkey: Option<String>,
    /// Current value (value entries) or current bytes (patch entries).
    current: Option<String>,
    /// The value a saved cheat holds while on.
    held: Option<String>,
    /// For a code patch found again after a game update: how alike the new
    /// code is to the old, in percent, until the player keeps it.
    repaired: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    #[serde(flatten)]
    info: SessionInfo,
    root: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanView {
    count: u64,
    scans: u32,
    snapshot: bool,
    value_type: ValueType,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRow {
    address: String,
    location: String,
    value: Option<String>,
    previous: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchView {
    address: String,
    location: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct SessionEnded {
    reason: StopReason,
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueRef {
    address: String,
    value_type: ValueType,
}

impl TrainerState {
    pub(crate) fn live(&self) -> Res<Arc<Live>> {
        self.live
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "Not attached to a game.".to_string())
    }

    /// Take the live session out, so it is dropped without holding the lock.
    fn take(&self) -> Option<Arc<Live>> {
        self.live.lock().unwrap().take()
    }
}

impl Live {
    fn location(&self, addr: u64) -> String {
        describe_address(&self.modules.lock().unwrap(), addr)
    }

    fn read(&self, addr: u64, len: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; len];
        self.session.read(addr, &mut buf).ok().map(|_| buf)
    }

    /// Where the entry's value is now, if it can be found.
    fn address_of(&self, e: &Entry) -> Option<u64> {
        match &e.target {
            Some(t) => t.resolve(&self.session).ok(),
            None => Some(e.address),
        }
    }

    fn view(&self, e: &Entry) -> EntryView {
        let at = self.address_of(e);
        let (kind, value_type, bytes, current, held) = match &e.kind {
            Kind::Value {
                value_type, hold, ..
            } => (
                "value",
                Some(*value_type),
                None,
                at.and_then(|a| self.read(a, value_type.size()))
                    .map(|b| value_type.format(&b)),
                hold.as_ref().map(|h| value_type.format(h)),
            ),
            Kind::Patch { bytes, .. } => (
                "patch",
                None,
                Some(format_hex_bytes(bytes)),
                at.and_then(|a| self.read(a, bytes.len()))
                    .map(|b| format_hex_bytes(&b)),
                None,
            ),
        };
        EntryView {
            id: e.id,
            label: e.label.clone(),
            address: at.map_or_else(|| "not found now".into(), format_address),
            location: e
                .note
                .clone()
                .unwrap_or_else(|| self.location(at.unwrap_or(e.address))),
            kind,
            value_type,
            bytes,
            active: e.active(),
            hotkey: e.hotkey.map(|h| h.into_string()),
            current,
            held,
            repaired: self
                .repairs
                .lock()
                .unwrap()
                .iter()
                .find(|r| r.entry == e.id)
                .map(|r| r.score),
        }
    }

    /// Keep writing `bytes` to the entry's value.
    fn freeze(&self, e: &Entry, bytes: Vec<u8>) -> Res<()> {
        let key = u64::from(e.id);
        match &e.target {
            Some(t) => self.session.set_freeze_at(key, t.clone(), bytes),
            None => self.session.set_freeze(key, e.address, bytes),
        }
    }

    /// Where this game's saves may be.
    pub(crate) fn places(&self) -> Places {
        let exe = self.identity.main_exe.as_ref();
        let game_dir = exe
            .and_then(|e| e.parent())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| self.root.clone());
        let mut names = vec![self.identity.name.clone()];
        names.extend(
            exe.and_then(|e| e.file_stem())
                .map(|s| s.to_string_lossy().into_owned()),
        );
        names.extend(
            self.root
                .file_name()
                .map(|s| s.to_string_lossy().into_owned()),
        );
        names.dedup();
        Places::from_env(&game_dir, names)
    }

    /// Drop an entry's note, so it shows its location again.
    pub(crate) fn forget_note(&self, id: u32) {
        if let Some(e) = self
            .table
            .lock()
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.id == id)
        {
            e.note = None;
        }
    }

    pub(crate) fn table_view(&self) -> Vec<EntryView> {
        let entries = self.table.lock().unwrap().entries.clone();
        entries.iter().map(|e| self.view(e)).collect()
    }

    /// Turn an entry's freeze or patch on or off.
    fn set_active(&self, id: u32, on: bool) -> Res<()> {
        let mut table = self.table.lock().unwrap();
        let e = table
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("That entry no longer exists.")?;
        let key = u64::from(e.id);
        let at = self.address_of(e);
        let snapshot = e.clone();
        match &mut e.kind {
            Kind::Value {
                value_type,
                frozen,
                hold,
            } => {
                if on && frozen.is_none() {
                    let bytes = match hold {
                        Some(h) => h.clone(),
                        None => at
                            .and_then(|a| self.read(a, value_type.size()))
                            .ok_or("Couldn't read the value to freeze. If it belongs to an object, the game may not have created it yet.")?,
                    };
                    self.freeze(&snapshot, bytes.clone())?;
                    *frozen = Some(bytes);
                } else if !on && frozen.is_some() {
                    self.session.clear_freeze(key);
                    *frozen = None;
                }
            }
            Kind::Patch { bytes, patch_id } => {
                if on && patch_id.is_none() {
                    *patch_id = Some(self.session.apply_patch(e.address, bytes, &e.label)?);
                } else if !on && let Some(pid) = patch_id.take() {
                    self.session.revert_patch(pid)?;
                }
            }
        }
        Ok(())
    }
}

/// The game as a saved trainer records it.
fn profile_game(identity: &GameIdentity, engine: &str, root: &std::path::Path) -> ProfileGame {
    let exe = identity.main_exe.as_ref();
    ProfileGame {
        name: identity.name.clone(),
        steam_app_id: identity.steam_app_id(),
        exe: exe
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        exe_size: exe
            .and_then(|p| std::fs::metadata(root.join(p)).ok())
            .map(|m| m.len()),
        engine: Some(engine.to_string()),
    }
}

fn epic_manifest_dir() -> Option<PathBuf> {
    crate::epic_manifest_dir()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("The task stopped unexpectedly: {e}"))?
}

/// End the live session (if `generation` matches) and clean up after it.
fn end_session(app: &AppHandle, generation: Option<u64>) -> Vec<String> {
    let state = app.state::<TrainerState>();
    let live = {
        let mut guard = state.live.lock().unwrap();
        match (&*guard, generation) {
            (Some(l), Some(g)) if l.generation != g => None,
            _ => guard.take(),
        }
    };
    let _ = app.global_shortcut().unregister_all();
    if live.is_some() {
        crate::ai::session_ended(app);
    }
    // Detaching (or dropping) outside the lock: it may call back into `on_stop`.
    live.map(|l| l.session.detach()).unwrap_or_default()
}

// ---------- commands: processes and attach ----------

#[tauri::command]
pub async fn list_game_processes(root: PathBuf) -> Res<Vec<ProcessInfo>> {
    blocking(move || Ok(at_mem::game_processes(&root))).await
}

/// What [`find_game_process`] found running.
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum GameSearch {
    NotRunning,
    /// The file names make plain which process is the game.
    Found {
        process: ProcessInfo,
    },
    /// Several processes could be the game, best guess first. Crash
    /// handlers and installers are already left out.
    Unsure {
        processes: Vec<ProcessInfo>,
    },
}

/// `path` relative to `root`, comparing case-insensitively as Windows does.
pub(crate) fn relative_to(path: &str, root: &std::path::Path) -> PathBuf {
    let norm = |s: &str| s.replace('/', "\\");
    let root = norm(&root.to_string_lossy());
    let root = root.trim_end_matches('\\');
    let path = norm(path);
    match path.get(..root.len()) {
        Some(head) if head.eq_ignore_ascii_case(root) => PathBuf::from(
            path[root.len()..]
                .trim_start_matches('\\')
                .replace('\\', "/"),
        ),
        _ => PathBuf::from(path.replace('\\', "/")),
    }
}

/// The game's processes, sorted by how [`at_core::pick`] judges them.
pub(crate) fn search_game(
    root: &std::path::Path,
    main_exe: Option<&std::path::Path>,
) -> GameSearch {
    use at_core::pick::{Pick, Running, pick_game_process};
    let procs = at_mem::game_processes(root);
    let running: Vec<Running> = procs
        .iter()
        .map(|p| Running {
            pid: p.pid,
            rel: relative_to(&p.path, root),
        })
        .collect();
    let by_pid = |pid: u32| procs.iter().find(|p| p.pid == pid).cloned();
    match pick_game_process(&running, main_exe) {
        Pick::None => GameSearch::NotRunning,
        Pick::One(pid) => by_pid(pid).map_or(GameSearch::NotRunning, |process| GameSearch::Found {
            process,
        }),
        Pick::Unsure(pids) => GameSearch::Unsure {
            processes: pids.into_iter().filter_map(by_pid).collect(),
        },
    }
}

/// Look for the running game, the way a stand-alone trainer waits for it.
#[tauri::command]
pub async fn find_game_process(root: PathBuf, main_exe: Option<PathBuf>) -> Res<GameSearch> {
    blocking(move || Ok(search_game(&root, main_exe.as_deref()))).await
}

#[tauri::command]
pub async fn attach_to_process(
    app: AppHandle,
    state: State<'_, TrainerState>,
    steam: State<'_, SteamClient>,
    root: PathBuf,
    pid: u32,
) -> Res<SessionView> {
    if let Some(old) = state.take() {
        let _ = app.global_shortcut().unregister_all();
        old.session.detach();
    }
    let (report, token) = at_core::authorize(&root, epic_manifest_dir().as_deref(), &steam).await?;
    let Some(token) = token else {
        let why = report
            .assessment
            .reasons
            .first()
            .map(|r| r.text.clone())
            .unwrap_or_default();
        return Err(format!(
            "The guard blocked {}. {why}",
            report.findings.identity.name
        ));
    };
    let root = token.root().to_path_buf();
    let identity = report.findings.identity.clone();
    let game = profile_game(&identity, report.findings.engine.label, &root);
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let handle = app.clone();
    let session = blocking(move || {
        at_mem::attach(pid, token, move |reason| {
            if *reason != StopReason::Detached {
                let _ = handle.emit(
                    "session-ended",
                    SessionEnded {
                        reason: reason.clone(),
                        message: reason.message(),
                    },
                );
                crate::overlay::toast(&handle, reason.message());
                // Clean up on another thread: we may be inside the session's own stop.
                let handle = handle.clone();
                std::thread::spawn(move || {
                    end_session(&handle, Some(generation));
                });
            }
        })
    })
    .await?;
    let modules = session.modules().unwrap_or_default();
    let live = Arc::new(Live {
        generation,
        session,
        root,
        identity,
        game,
        modules: Mutex::new(modules),
        scan: Mutex::new(None),
        table: Mutex::new(Table {
            next_id: 1,
            entries: Vec::new(),
        }),
        pending: Mutex::new(Pending::default()),
        repairs: Mutex::new(Vec::new()),
        broken: Mutex::new(Vec::new()),
    });
    let view = SessionView {
        info: live.session.info().clone(),
        root: live.root.display().to_string(),
    };
    *state.live.lock().unwrap() = Some(live);
    crate::overlay::register_hotkey(&app);
    Ok(view)
}

#[tauri::command]
pub fn detach_session(app: AppHandle) -> Vec<String> {
    end_session(&app, None)
}

#[tauri::command]
pub fn session_state(state: State<'_, TrainerState>) -> Option<SessionView> {
    let live = state.live().ok()?;
    live.session.is_active().then(|| SessionView {
        info: live.session.info().clone(),
        root: live.root.display().to_string(),
    })
}

// ---------- commands: value scans ----------

fn scan_view(scan: &Scan) -> ScanView {
    ScanView {
        count: scan.count(),
        scans: scan.scans(),
        snapshot: scan.is_snapshot(),
        value_type: scan.value_type(),
    }
}

#[tauri::command]
pub async fn scan_first(
    state: State<'_, TrainerState>,
    options: ScanOptions,
    condition: Condition,
) -> Res<ScanView> {
    let live = state.live()?;
    blocking(move || {
        let scan = Scan::first(&live.session, options, &condition)?;
        let view = scan_view(&scan);
        *live.scan.lock().unwrap() = Some(scan);
        Ok(view)
    })
    .await
}

#[tauri::command]
pub async fn scan_next(state: State<'_, TrainerState>, condition: Condition) -> Res<ScanView> {
    let live = state.live()?;
    blocking(move || {
        let mut scan = live
            .scan
            .lock()
            .unwrap()
            .take()
            .ok_or("Run a first scan before a next scan.")?;
        let result = scan.next(&live.session, &condition);
        let view = scan_view(&scan);
        *live.scan.lock().unwrap() = Some(scan);
        result.map(|_| view)
    })
    .await
}

#[tauri::command]
pub fn scan_reset(state: State<'_, TrainerState>) -> Res<()> {
    *state.live()?.scan.lock().unwrap() = None;
    Ok(())
}

#[tauri::command]
pub fn scan_results(
    state: State<'_, TrainerState>,
    offset: usize,
    limit: usize,
) -> Res<Vec<ScanRow>> {
    let live = state.live()?;
    let scan = live.scan.lock().unwrap();
    let Some(scan) = scan.as_ref() else {
        return Ok(Vec::new());
    };
    let ty = scan.value_type();
    Ok(scan
        .hits(offset, limit.min(MAX_PAGE))
        .into_iter()
        .map(|h| ScanRow {
            address: format_address(h.addr),
            location: live.location(h.addr),
            value: live.read(h.addr, ty.size()).map(|b| ty.format(&b)),
            previous: ty.format(&h.previous),
        })
        .collect())
}

// ---------- commands: values ----------

#[tauri::command]
pub fn read_values(
    state: State<'_, TrainerState>,
    items: Vec<ValueRef>,
) -> Res<Vec<Option<String>>> {
    let live = state.live()?;
    Ok(items
        .iter()
        .map(|i| {
            let addr = parse_address(&i.address).ok()?;
            live.read(addr, i.value_type.size())
                .map(|b| i.value_type.format(&b))
        })
        .collect())
}

#[tauri::command]
pub fn write_value(
    state: State<'_, TrainerState>,
    address: String,
    value_type: ValueType,
    value: String,
) -> Res<()> {
    let live = state.live()?;
    let addr = parse_address(&address)?;
    let bytes = value_type.encode_text(&value)?;
    live.session.write(addr, &bytes)?;
    // A frozen entry at this address keeps the new value.
    let mut table = live.table.lock().unwrap();
    for i in 0..table.entries.len() {
        if live.address_of(&table.entries[i]) != Some(addr) {
            continue;
        }
        let snapshot = table.entries[i].clone();
        if let Kind::Value {
            value_type: t,
            frozen: Some(f),
            ..
        } = &mut table.entries[i].kind
            && *t == value_type
        {
            live.freeze(&snapshot, bytes.clone())?;
            *f = bytes.clone();
        }
    }
    Ok(())
}

#[tauri::command]
pub fn read_bytes(state: State<'_, TrainerState>, address: String, len: usize) -> Res<String> {
    let live = state.live()?;
    let addr = parse_address(&address)?;
    live.read(addr, len.clamp(1, 64))
        .map(|b| format_hex_bytes(&b))
        .ok_or_else(|| format!("Couldn't read {address}."))
}

// ---------- commands: cheat table ----------

#[tauri::command]
pub fn table_list(state: State<'_, TrainerState>) -> Res<Vec<EntryView>> {
    Ok(state.live()?.table_view())
}

fn add_entry(live: &Live, label: String, address: u64, kind: Kind) -> u32 {
    add_entry_at(live, label, address, None, None, kind)
}

fn add_entry_at(
    live: &Live,
    label: String,
    address: u64,
    target: Option<Locator>,
    note: Option<String>,
    kind: Kind,
) -> u32 {
    let mut table = live.table.lock().unwrap();
    {
        let id = table.next_id.max(1);
        table.next_id = id + 1;
        let label = if label.trim().is_empty() {
            format!("Entry {id}")
        } else {
            label.trim().to_string()
        };
        table.entries.push(Entry {
            id,
            label,
            address,
            target,
            note,
            kind,
            hotkey: None,
        });
        id
    }
}

#[tauri::command]
pub fn table_add_value(
    state: State<'_, TrainerState>,
    label: String,
    address: String,
    value_type: ValueType,
) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    let addr = parse_address(&address)?;
    live.read(addr, value_type.size())
        .ok_or_else(|| format!("{address} can't be read in this game."))?;
    add_entry(
        &live,
        label,
        addr,
        Kind::Value {
            value_type,
            frozen: None,
            hold: None,
        },
    );
    Ok(live.table_view())
}

#[tauri::command]
pub fn table_add_patch(
    state: State<'_, TrainerState>,
    label: String,
    address: String,
    bytes: String,
) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    let addr = parse_address(&address)?;
    let bytes = parse_hex_bytes(&bytes)?;
    if bytes.len() > 64 {
        return Err("A patch can be at most 64 bytes.".into());
    }
    live.read(addr, bytes.len())
        .ok_or_else(|| format!("{address} can't be read in this game."))?;
    add_entry(
        &live,
        label,
        addr,
        Kind::Patch {
            bytes,
            patch_id: None,
        },
    );
    Ok(live.table_view())
}

#[tauri::command]
pub fn table_rename(state: State<'_, TrainerState>, id: u32, label: String) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    if let Some(e) = live
        .table
        .lock()
        .unwrap()
        .entries
        .iter_mut()
        .find(|e| e.id == id)
        && !label.trim().is_empty()
    {
        e.label = label.trim().to_string();
    }
    Ok(live.table_view())
}

#[tauri::command]
pub fn table_remove(
    app: AppHandle,
    state: State<'_, TrainerState>,
    id: u32,
) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    live.set_active(id, false)?;
    let removed = {
        let mut table = live.table.lock().unwrap();
        let i = table.entries.iter().position(|e| e.id == id);
        i.map(|i| table.entries.remove(i))
    };
    live.repairs.lock().unwrap().retain(|r| r.entry != id);
    if let Some(h) = removed.and_then(|e| e.hotkey) {
        let _ = app.global_shortcut().unregister(h);
    }
    Ok(live.table_view())
}

#[tauri::command]
pub fn table_set_active(
    state: State<'_, TrainerState>,
    id: u32,
    active: bool,
) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    live.set_active(id, active)?;
    Ok(live.table_view())
}

#[tauri::command]
pub fn table_set_hotkey(
    app: AppHandle,
    state: State<'_, TrainerState>,
    id: u32,
    hotkey: Option<String>,
) -> Res<Vec<EntryView>> {
    let live = state.live()?;
    set_hotkey(&app, &live, id, hotkey)?;
    Ok(live.table_view())
}

fn set_hotkey(app: &AppHandle, live: &Live, id: u32, hotkey: Option<String>) -> Res<()> {
    let shortcut = hotkey
        .as_deref()
        .map(|h| {
            h.parse::<Shortcut>()
                .map_err(|e| format!("'{h}' isn't a usable hotkey ({e})."))
        })
        .transpose()?;
    if let Some(s) = shortcut
        && app.state::<crate::overlay::OverlayState>().shortcut() == Some(s)
    {
        return Err(format!("{} shows and hides the overlay.", s.into_string()));
    }
    // Registering may wait on the main thread, which also delivers hotkey
    // presses that lock the table, so never hold the lock across it.
    let old = {
        let mut table = live.table.lock().unwrap();
        if let Some(s) = shortcut
            && let Some(other) = table
                .entries
                .iter()
                .find(|e| e.id != id && e.hotkey == Some(s))
        {
            return Err(format!(
                "{} is already used by “{}”.",
                s.into_string(),
                other.label
            ));
        }
        let e = table
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("That entry no longer exists.")?;
        e.hotkey.take()
    };
    if let Some(old) = old {
        let _ = app.global_shortcut().unregister(old);
    }
    if let Some(s) = shortcut {
        app.global_shortcut().register(s).map_err(|err| {
            format!(
                "Windows wouldn't register {} ({err}). Another app may use it.",
                s.into_string()
            )
        })?;
        let mut table = live.table.lock().unwrap();
        match table.entries.iter_mut().find(|e| e.id == id) {
            Some(e) => e.hotkey = Some(s),
            None => {
                drop(table);
                let _ = app.global_shortcut().unregister(s);
            }
        }
    }
    Ok(())
}

/// Where save backups of the attached game go: the app's data folder.
pub(crate) fn backup_dir(app: &AppHandle, live: &Live) -> Res<PathBuf> {
    let name: String = live
        .game
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("save-backups")
        .join(name.trim_matches('-')))
}

/// Keep a save edit or find-again value for the player, unless it is
/// already there.
fn add_pending(live: &Live, key: String, cheat: &Cheat) {
    let mut p = live.pending.lock().unwrap();
    match cheat.implementation {
        Implementation::SaveEdit { .. } => {
            if !p.saves.iter().any(|s| s.key == key) {
                p.saves.push(PendingSave {
                    key,
                    cheat: cheat.clone(),
                    last: None,
                });
            }
        }
        _ => {
            if !p.finds.iter().any(|f| f.key == key) {
                p.finds.push(PendingFind {
                    key,
                    cheat: cheat.clone(),
                    scan: None,
                });
            }
        }
    }
}

/// Put a found-again value in the table, holding the cheat's value.
fn add_found(app: &AppHandle, live: &Live, cheat: &Cheat, address: u64) -> Res<()> {
    let Implementation::FindValue {
        value_type,
        encoding,
        value,
        ..
    } = &cheat.implementation
    else {
        return Err("Not a value to find.".into());
    };
    let hold = value
        .as_deref()
        .map(|v| value_type.encode_text(v))
        .transpose()?;
    let present = live
        .table
        .lock()
        .unwrap()
        .entries
        .iter()
        .any(|e| e.address == address && e.label == cheat.name);
    if present {
        return Ok(());
    }
    let note = (*encoding != at_core::scanner::Encoding::Plain)
        .then(|| format!("{}, found this session", encoding.label()));
    let id = add_entry_at(
        live,
        cheat.name.clone(),
        address,
        None,
        note,
        Kind::Value {
            value_type: *value_type,
            frozen: None,
            hold,
        },
    );
    if let Some(h) = cheat.hotkey.clone().filter(|h| !h.trim().is_empty()) {
        set_hotkey(app, live, id, Some(h))?;
    }
    Ok(())
}

/// Add a saved trainer's cheats to the cheat table, located in the running
/// game, with their hotkeys. Cheats already in the table are skipped. Save
/// edits and values to find again wait for the player; `found` has the
/// addresses of those the AI found this session, by cheat id.
/// Returns what couldn't be added, one line per cheat.
pub(crate) fn apply_profile(
    app: &AppHandle,
    live: &Live,
    profile: &Profile,
    found: &HashMap<String, u64>,
) -> Vec<String> {
    let modules = match live.session.modules() {
        Ok(m) => m,
        Err(e) => return vec![e],
    };
    *live.modules.lock().unwrap() = modules.clone();
    // Unity cheats are found through the game's scripting runtime.
    let unity = unity_for(profile, &live.session, &modules);
    let unity_error = match &unity {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    };
    // Unreal cheats through the game's reflection data.
    let unreal = unreal_for(profile, &live.session, &modules);
    let unreal_error = match &unreal {
        Some(Err(e)) => Some(e.clone()),
        _ => None,
    };
    let engines = Engines {
        unity: unity.as_ref().and_then(|r| r.as_ref().ok()),
        unreal: unreal.as_ref().and_then(|r| r.as_ref().ok()),
        pointer_size: if live.session.info().arch == "x86" {
            4
        } else {
            8
        },
    };
    let mut problems = Vec::new();
    for cheat in &profile.cheats {
        if !cheat.in_memory() {
            if let Err(e) = cheat.validate() {
                problems.push(format!("{}: {e}", cheat.name));
                continue;
            }
            // A value the AI found this session is used as it is.
            if let Implementation::FindValue {
                value_type,
                encoding,
                ..
            } = &cheat.implementation
                && let Some(&addr) = found.get(&cheat.id)
                && encoding.still_tagged(&live.session, *value_type, addr)
                && live.read(addr, value_type.size()).is_some()
            {
                match add_found(app, live, cheat, addr) {
                    Ok(()) => continue,
                    Err(e) => problems.push(format!("{}: {e}", cheat.name)),
                }
            }
            add_pending(live, format!("{}/{}", profile.id, cheat.id), cheat);
            continue;
        }
        let engine_error = if cheat.needs_unity() {
            &unity_error
        } else if cheat.needs_unreal() {
            &unreal_error
        } else {
            &None
        };
        if let Some(e) = engine_error {
            problems.push(format!("{}: {e}", cheat.name));
            continue;
        }
        // A code patch the game update moved is looked for by comparing code.
        let mut repaired = None;
        let found = match cheat.resolve(&live.session, &modules, &engines) {
            Ok(r) => {
                // Found as saved: no longer broken, if the AI just fixed it.
                live.broken
                    .lock()
                    .unwrap()
                    .retain(|b| b.profile_id != profile.id || b.cheat_id != cheat.id);
                r
            }
            Err(e) if matches!(cheat.implementation, Implementation::AobPatch { .. }) => {
                match find_again(live, &modules, &profile.id, cheat) {
                    Ok((found, repair)) => {
                        problems.push(format!(
                            "{}: found again after a game update ({}% alike). Switch it on, check it works in game, then press Keep.",
                            cheat.name, repair.score
                        ));
                        repaired = Some(repair);
                        found
                    }
                    Err(why) => {
                        problems.push(format!(
                            "{}: {e} It couldn't be found again by comparing the code: {why}",
                            cheat.name
                        ));
                        let mut broken = live.broken.lock().unwrap();
                        if !broken
                            .iter()
                            .any(|b| b.profile_id == profile.id && b.cheat_id == cheat.id)
                        {
                            broken.push(BrokenCheat {
                                profile_id: profile.id.clone(),
                                cheat_id: cheat.id.clone(),
                                name: cheat.name.clone(),
                                reason: e,
                            });
                        }
                        continue;
                    }
                }
            }
            Err(e) => {
                problems.push(format!("{}: {e}", cheat.name));
                continue;
            }
        };
        let id = match found {
            Resolved::Patch {
                address, patched, ..
            } => {
                let present = live.table.lock().unwrap().entries.iter().any(|e| {
                    e.address == address
                        && matches!(&e.kind, Kind::Patch { bytes, .. } if *bytes == patched)
                });
                if present {
                    continue;
                }
                let note = match &cheat.implementation {
                    Implementation::UnityMethod { class, method, .. } => {
                        Some(format!("{class}.{method}"))
                    }
                    _ if repaired.is_some() => Some("Found again after a game update".into()),
                    _ => None,
                };
                add_entry_at(
                    live,
                    cheat.name.clone(),
                    address,
                    None,
                    note,
                    Kind::Patch {
                        bytes: patched,
                        patch_id: None,
                    },
                )
            }
            Resolved::Value {
                locator,
                address,
                value_type,
                hold,
            } => {
                let present = live
                    .table
                    .lock()
                    .unwrap()
                    .entries
                    .iter()
                    .any(|e| e.target.as_ref() == Some(&locator) && e.label == cheat.name);
                if present {
                    continue;
                }
                let note = match &cheat.implementation {
                    Implementation::UnityField { class, path, .. } => {
                        Some(format!("{class}.{}", path.join(".")))
                    }
                    Implementation::UnrealField { class, path, .. } => Some(format!(
                        "{}.{}",
                        class.as_deref().unwrap_or("World"),
                        path.join(".")
                    )),
                    Implementation::PointerValue {
                        module,
                        offset,
                        offsets,
                        ..
                    } => Some(at_core::ct::chain_text(module, *offset, offsets)),
                    _ => None,
                };
                add_entry_at(
                    live,
                    cheat.name.clone(),
                    address,
                    Some(locator),
                    note,
                    Kind::Value {
                        value_type,
                        frozen: None,
                        hold,
                    },
                )
            }
        };
        if let Some(mut r) = repaired {
            r.entry = id;
            live.repairs.lock().unwrap().push(r);
        }
        if let Some(h) = cheat.hotkey.clone().filter(|h| !h.trim().is_empty())
            && let Err(e) = set_hotkey(app, live, id, Some(h))
        {
            problems.push(format!("{}: {e}", cheat.name));
        }
    }
    problems
}

/// Look for a code patch that no longer matches in a new place, and check
/// the new cheat resolves there.
fn find_again(
    live: &Live,
    modules: &[Module],
    profile_id: &str,
    cheat: &Cheat,
) -> Res<(Resolved, RepairPending)> {
    let arch = live.session.info().arch.clone();
    let found = at_core::repair::find_again(&live.session, modules, &cheat.implementation, &arch)?;
    let new = Cheat {
        implementation: found.implementation.clone(),
        ..cheat.clone()
    };
    let resolved = new.resolve(&live.session, modules, &Engines::default())?;
    Ok((
        resolved,
        RepairPending {
            entry: 0,
            profile_id: profile_id.to_string(),
            cheat_id: cheat.id.clone(),
            implementation: found.implementation,
            score: found.score,
        },
    ))
}

// ---------- save edits and values to find again ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveEditView {
    key: String,
    name: String,
    description: String,
    /// Which files it changes: "www/save/file*.rpgsave in the game folder".
    file: String,
    changes: Vec<String>,
    can_undo: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindView {
    key: String,
    name: String,
    description: String,
    ask: String,
    value_type: ValueType,
    /// Results of the scan so far; None before the first.
    count: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingView {
    saves: Vec<SaveEditView>,
    finds: Vec<FindView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindResult {
    /// The value is in the cheat table now.
    done: bool,
    message: String,
    table: Vec<EntryView>,
}

#[tauri::command]
pub fn pending_list(state: State<'_, TrainerState>) -> Res<PendingView> {
    let live = state.live()?;
    let p = live.pending.lock().unwrap();
    Ok(PendingView {
        saves: p
            .saves
            .iter()
            .map(|s| {
                let (file, changes) = match &s.cheat.implementation {
                    Implementation::SaveEdit {
                        root,
                        dir,
                        pattern,
                        changes,
                    } => {
                        let at = if dir.is_empty() {
                            pattern.clone()
                        } else {
                            format!("{dir}/{pattern}")
                        };
                        (
                            format!("{at} in the {}", root.label()),
                            changes
                                .iter()
                                .map(|c| format!("{} = {}", c.path, c.value))
                                .collect(),
                        )
                    }
                    _ => (String::new(), Vec::new()),
                };
                SaveEditView {
                    key: s.key.clone(),
                    name: s.cheat.name.clone(),
                    description: s.cheat.description.clone(),
                    file,
                    changes,
                    can_undo: s.last.is_some(),
                }
            })
            .collect(),
        finds: p
            .finds
            .iter()
            .filter_map(|f| match &f.cheat.implementation {
                Implementation::FindValue {
                    value_type, ask, ..
                } => Some(FindView {
                    key: f.key.clone(),
                    name: f.cheat.name.clone(),
                    description: f.cheat.description.clone(),
                    ask: ask.clone(),
                    value_type: *value_type,
                    count: f.scan.as_ref().map(Scan::count),
                }),
                _ => None,
            })
            .collect(),
    })
}

fn pending_save(live: &Live, key: &str) -> Res<Cheat> {
    live.pending
        .lock()
        .unwrap()
        .saves
        .iter()
        .find(|s| s.key == key)
        .map(|s| s.cheat.clone())
        .ok_or_else(|| "That save edit is no longer loaded.".into())
}

/// Edit the newest matching save, with a backup.
#[tauri::command]
pub async fn save_edit_apply(
    app: AppHandle,
    state: State<'_, TrainerState>,
    key: String,
) -> Res<String> {
    let live = state.live()?;
    let cheat = pending_save(&live, &key)?;
    let backups = backup_dir(&app, &live)?;
    let places = live.places();
    let done = blocking(move || cheat.apply_save_edit(&places, &backups)).await?;
    if let Some(s) = live
        .pending
        .lock()
        .unwrap()
        .saves
        .iter_mut()
        .find(|s| s.key == key)
    {
        s.last = Some(done.file.clone());
    }
    let name = done
        .file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(format!(
        "Changed {name}: {}. Load this save in the game to see it. A backup was kept.",
        done.changed.join(", ")
    ))
}

/// Put back the save as it was before the last apply.
#[tauri::command]
pub async fn save_edit_undo(
    app: AppHandle,
    state: State<'_, TrainerState>,
    key: String,
) -> Res<String> {
    let live = state.live()?;
    let file = live
        .pending
        .lock()
        .unwrap()
        .saves
        .iter()
        .find(|s| s.key == key)
        .and_then(|s| s.last.clone())
        .ok_or("This edit hasn't been applied yet.")?;
    let backups = backup_dir(&app, &live)?;
    let f = file.clone();
    blocking(move || {
        let backup =
            locate::latest_backup(&f, &backups).ok_or("There is no backup to put back.")?;
        let bytes = std::fs::read(&backup).map_err(|e| format!("Can't read the backup: {e}"))?;
        locate::write_with_backup(&f, &bytes, &backups)?;
        let _ = std::fs::remove_file(&backup);
        Ok(())
    })
    .await?;
    if let Some(s) = live
        .pending
        .lock()
        .unwrap()
        .saves
        .iter_mut()
        .find(|s| s.key == key)
    {
        s.last = None;
    }
    Ok(format!(
        "Put back {} as it was. Load it again in the game.",
        file.display()
    ))
}

/// Scan for a value the player reads in the game: the first value starts
/// a scan, later ones narrow it. With one place left, the value goes into
/// the cheat table.
#[tauri::command]
pub async fn find_value_scan(
    app: AppHandle,
    state: State<'_, TrainerState>,
    key: String,
    value: String,
) -> Res<FindResult> {
    let live = state.live()?;
    let (cheat, scan) = {
        let mut p = live.pending.lock().unwrap();
        let f = p
            .finds
            .iter_mut()
            .find(|f| f.key == key)
            .ok_or("That value is no longer waiting to be found.")?;
        (f.cheat.clone(), f.scan.take())
    };
    let Implementation::FindValue {
        value_type,
        encoding,
        ..
    } = &cheat.implementation
    else {
        return Err("Not a value to find.".into());
    };
    let options = ScanOptions {
        encoding: *encoding,
        ..ScanOptions::new(*value_type)
    };
    let condition = Condition::Exact {
        value: value.trim().to_string(),
    };
    let l = Arc::clone(&live);
    let scan = blocking(move || match scan {
        Some(mut s) => s.next(&l.session, &condition).map(|_| s),
        None => Scan::first(&l.session, options, &condition),
    })
    .await?;
    let count = scan.count();
    let hit = scan.hits(0, 1).first().map(|h| h.addr);
    let mut result = FindResult {
        done: false,
        message: String::new(),
        table: Vec::new(),
    };
    match (count, hit) {
        (0, _) => {
            return Err(format!(
                "Nothing holds {} now. Check the number in the game and start again.",
                value.trim()
            ));
        }
        (1, Some(addr)) => {
            add_found(&app, &live, &cheat, addr)?;
            live.pending.lock().unwrap().finds.retain(|f| f.key != key);
            result.done = true;
            result.message = format!("Found “{}”. It is in the cheat table now.", cheat.name);
        }
        (n, _) => {
            result.message = format!(
                "{n} places hold {}. Change it in the game (spend or earn some), then enter the new number.",
                value.trim()
            );
            if let Some(f) = live
                .pending
                .lock()
                .unwrap()
                .finds
                .iter_mut()
                .find(|f| f.key == key)
            {
                f.scan = Some(scan);
            }
        }
    }
    result.table = live.table_view();
    Ok(result)
}

#[tauri::command]
pub fn find_value_reset(state: State<'_, TrainerState>, key: String) -> Res<()> {
    let live = state.live()?;
    if let Some(f) = live
        .pending
        .lock()
        .unwrap()
        .finds
        .iter_mut()
        .find(|f| f.key == key)
    {
        f.scan = None;
    }
    Ok(())
}

/// Global hotkey pressed: toggle the matching entry.
pub fn on_hotkey(app: &AppHandle, shortcut: &Shortcut, state: ShortcutState) {
    if state != ShortcutState::Pressed || crate::overlay::on_hotkey(app, shortcut) {
        return;
    }
    let Ok(live) = app.state::<TrainerState>().live() else {
        return;
    };
    let entry = {
        let table = live.table.lock().unwrap();
        table
            .entries
            .iter()
            .find(|e| e.hotkey.is_some_and(|h| h.id() == shortcut.id()))
            .map(|e| (e.id, e.active(), e.label.clone()))
    };
    if let Some((id, active, label)) = entry {
        let result = live.set_active(id, !active);
        let note = match &result {
            Ok(()) if active => format!("{label}: off"),
            Ok(()) => format!("{label}: on"),
            Err(e) => format!("{label}: {e}"),
        };
        crate::overlay::toast(app, note);
        let _ = app.emit("table-changed", result.err());
    }
}

// ---------- commands: modules and patterns ----------

#[tauri::command]
pub fn list_modules(state: State<'_, TrainerState>) -> Res<Vec<String>> {
    let live = state.live()?;
    let modules = live.session.modules()?;
    let names = modules.iter().map(|m| m.name.clone()).collect();
    *live.modules.lock().unwrap() = modules;
    Ok(names)
}

#[tauri::command]
pub async fn pattern_scan(
    state: State<'_, TrainerState>,
    pattern: String,
    module: Option<String>,
) -> Res<Vec<MatchView>> {
    let live = state.live()?;
    blocking(move || {
        let pattern = Pattern::parse(&pattern)?;
        let modules = live.session.modules()?;
        *live.modules.lock().unwrap() = modules.clone();
        let target = match module.as_deref().filter(|m| !m.is_empty()) {
            Some(name) => Some(
                modules
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(name))
                    .ok_or_else(|| format!("{name} isn't loaded in the game."))?,
            ),
            None => None,
        };
        let scope = target.map(Scope::Module).unwrap_or(Scope::Code);
        let found = pattern::scan(&live.session, &pattern, scope, &modules)?;
        Ok(found
            .into_iter()
            .map(|m| MatchView {
                address: format_address(m.address),
                location: m.location,
            })
            .collect())
    })
    .await
}

// ---------- commands: offline lock ----------

#[tauri::command]
pub async fn offline_lock_status(exe: PathBuf) -> Res<bool> {
    blocking(move || Ok(at_mem::offline_lock_enabled(&exe))).await
}

#[tauri::command]
pub async fn set_offline_lock(exe: PathBuf, locked: bool) -> Res<bool> {
    blocking(move || {
        at_mem::set_offline_lock(&exe, locked)?;
        Ok(at_mem::offline_lock_enabled(&exe))
    })
    .await
}

/// Undo everything before the app quits.
pub fn shutdown(app: &AppHandle) {
    end_session(app, None);
}
