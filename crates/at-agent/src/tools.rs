//! The tools the model can call. Every tool works through [`GameAccess`],
//! which the app backs with an attached session: the model never gets a
//! process the PvP guard didn't allow.
//!
//! Changes to the game need the player's permission once per session, and
//! a cheat is only saved after the player confirms it worked.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod saves;
mod unity;
mod unreal;

pub use saves::SaveAccess;

use at_core::code::{self, MAX_SIGNATURE};
use at_core::memory::{MemorySource, Module, describe_address};
use at_core::pattern::{self, Pattern, Scope};
use at_core::profile::{Cheat, Engines, Implementation, Profile, ProfileStore};
use at_core::scanner::{Condition, Scan, ScanOptions};
use at_core::unity::Index;
use at_core::unity::batch::Executor;
use at_core::unreal::Layout;
use at_core::value::{ValueType, format_address, format_hex_bytes, parse_address, parse_hex_bytes};
use at_mem::Writer;
use serde::Serialize;
use serde_json::{Value, json};

use crate::agent::{Cancel, Event};
use crate::llm::{BoxFuture, ToolSpec};

/// Hits listed with a scan's result.
const SAMPLE: usize = 10;
/// Most results one `scan_results` call returns.
const MAX_PAGE: usize = 50;
/// Most bytes `read_memory` returns.
const MAX_READ: usize = 256;
/// Most instructions `disassemble` returns.
const MAX_DISASM: usize = 40;
/// Longest `find_writers` watch.
const MAX_WATCH: u64 = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameInfo {
    pub name: String,
    pub exe: String,
    pub arch: String,
    pub engine: String,
    pub verdict: String,
}

/// The attached game, as the tools see it.
pub trait GameAccess: Send + Sync + 'static {
    fn info(&self) -> GameInfo;
    fn memory(&self) -> &dyn MemorySource;
    fn modules(&self) -> Result<Vec<Module>, String>;
    fn apply_patch(&self, addr: u64, bytes: &[u8], label: &str) -> Result<u32, String>;
    fn revert_patch(&self, id: u32) -> Result<(), String>;
    fn find_writers(
        &self,
        addr: u64,
        size: usize,
        duration: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<Writer>, String>;
    /// Calls into the game, for the Unity tools. None where that isn't possible.
    fn executor(&self) -> Option<&dyn Executor> {
        None
    }
    /// The game's save folders and where backups go. None where save
    /// files can't be reached.
    fn saves(&self) -> Option<SaveAccess> {
        None
    }
}

/// Something the agent needs from the player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Ask {
    /// Do something in the game, then press Done.
    Action { message: String },
    /// Type an answer.
    Question { message: String },
    /// Allow the AI to change the game's memory this session.
    Consent { message: String },
    /// The game is being watched while the player does `message`.
    Watching { message: String, seconds: u64 },
    /// Save a cheat that was just tested.
    SaveCheat { name: String, description: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Done,
    Text(String),
    Yes,
    No,
    Cancelled,
}

/// How the agent reaches the player. Dropping the returned future must
/// withdraw the question.
pub trait UserPort: Send + Sync {
    fn ask(&self, ask: Ask) -> BoxFuture<'_, Reply>;
}

pub type Emitter = Arc<dyn Fn(Event) + Send + Sync>;

/// A tool's answer: text for the model, a line for the player.
pub struct Outcome {
    pub content: String,
    pub is_error: bool,
    pub summary: String,
}

impl Outcome {
    fn ok(content: impl Into<String>, summary: impl Into<String>) -> Self {
        Outcome {
            content: content.into(),
            is_error: false,
            summary: summary.into(),
        }
    }

    fn err(message: impl Into<String>) -> Self {
        let message = message.into();
        Outcome {
            summary: message.clone(),
            content: message,
            is_error: true,
        }
    }
}

struct TestPatch {
    address: u64,
    len: usize,
}

pub struct Tools {
    game: Arc<dyn GameAccess>,
    user: Arc<dyn UserPort>,
    store: ProfileStore,
    profile: Mutex<Profile>,
    scan: Arc<Mutex<Option<Scan>>>,
    patches: Mutex<HashMap<u32, TestPatch>>,
    consent: AtomicBool,
    emit: Emitter,
    /// The Unity game's classes, read once per session.
    unity_index: Arc<Mutex<Option<Arc<Index>>>>,
    /// Where the Unreal game keeps things, worked out once per session.
    unreal_layout: Arc<Mutex<Option<Layout>>>,
    /// The Unreal game's classes, without and with the engine's.
    unreal_index: Arc<Mutex<HashMap<bool, Arc<Index>>>>,
    /// Files from the last find_saves, numbered from 1.
    save_list: Mutex<Vec<PathBuf>>,
    /// Save files as last read, for save_changes.
    save_snapshots: Mutex<HashMap<PathBuf, Vec<u8>>>,
    /// The player allowed save edits this session.
    save_consent: AtomicBool,
    /// Where find-again values saved this session are now, by cheat id.
    found_values: Mutex<HashMap<String, u64>>,
}

type Res<T> = Result<T, String>;

fn field<'a>(input: &'a Value, name: &str) -> Option<&'a Value> {
    input.get(name).filter(|v| !v.is_null())
}

fn text(input: &Value, name: &str) -> Res<String> {
    match field(input, name) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.trim().to_string()),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err(format!("`{name}` is required.")),
    }
}

fn opt_text(input: &Value, name: &str) -> Option<String> {
    text(input, name).ok()
}

fn number(input: &Value, name: &str, default: u64) -> Res<u64> {
    match field(input, name) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .ok_or_else(|| format!("`{name}` must be a whole number.")),
    }
}

fn address(input: &Value, name: &str) -> Res<u64> {
    parse_address(&text(input, name)?)
}

fn value_type(input: &Value) -> Res<ValueType> {
    let t = text(input, "value_type")?;
    serde_json::from_value(Value::String(t.to_lowercase()))
        .map_err(|_| format!("`value_type` must be one of {}.", VALUE_TYPES.join(", ")))
}

const VALUE_TYPES: [&str; 10] = [
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
];

fn condition(input: &Value, first: bool) -> Res<Condition> {
    let kind = text(input, "kind")?;
    let c = match kind.as_str() {
        "exact" => Condition::Exact {
            value: text(input, "value")?,
        },
        "between" => Condition::Between {
            min: text(input, "min")?,
            max: text(input, "max")?,
        },
        "unknown" if first => Condition::Unknown,
        "increased" if !first => Condition::Increased,
        "decreased" if !first => Condition::Decreased,
        "changed" if !first => Condition::Changed,
        "unchanged" if !first => Condition::Unchanged,
        "increased_by" if !first => Condition::IncreasedBy {
            value: text(input, "value")?,
        },
        "decreased_by" if !first => Condition::DecreasedBy {
            value: text(input, "value")?,
        },
        other => return Err(format!("`{other}` isn't a valid kind for this scan.")),
    };
    Ok(c)
}

fn describe_condition(c: &Condition) -> String {
    match c {
        Condition::Exact { value } => format!("= {value}"),
        Condition::Between { min, max } => format!("between {min} and {max}"),
        Condition::Unknown => "unknown value".into(),
        Condition::Increased => "increased".into(),
        Condition::Decreased => "decreased".into(),
        Condition::Changed => "changed".into(),
        Condition::Unchanged => "unchanged".into(),
        Condition::IncreasedBy { value } => format!("increased by {value}"),
        Condition::DecreasedBy { value } => format!("decreased by {value}"),
    }
}

fn plural(n: u64, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("The task stopped unexpectedly: {e}"))?
}

/// The tools offered for a game: the scan route and save files for every
/// game, and Unity and Unreal games get their engine's tools too.
pub fn specs_for(game: &GameInfo) -> Vec<ToolSpec> {
    let mut out = specs();
    out.extend(saves::specs());
    if game.engine.starts_with("Unity") {
        out.extend(unity::specs());
    } else if game.engine.starts_with("Unreal") {
        out.extend(unreal::specs());
    }
    out
}

pub fn specs() -> Vec<ToolSpec> {
    let vt = json!({"type": "string", "enum": VALUE_TYPES, "description": "i32 for most whole numbers (gold, ammo), f32 for most fractional values and bars (health, stamina), f64/i64 if 32-bit types find nothing."});
    let addr = |what: &str| json!({"type": "string", "description": format!("{what}, as hex like 0x1E4A2C40.")});
    vec![
        ToolSpec {
            name: "game_info",
            description: "Get the game's name, engine, architecture and main modules. Call this once at the start.",
            schema: json!({"type": "object", "properties": {}}),
        },
        ToolSpec {
            name: "scan_start",
            description: "Start a new value scan of the game's writable memory, replacing any earlier scan. Use kind \"exact\" when the value is shown in game (gold 500), \"between\" for a range, or \"unknown\" when it isn't shown as a number (a health bar). Then ask the player to change the value and narrow with scan_next.",
            schema: json!({"type": "object", "properties": {
                "value_type": vt,
                "kind": {"type": "string", "enum": ["exact", "between", "unknown"]},
                "encoding": {"type": "string", "enum": ["plain", "godot_variant", "gamemaker_real"], "description": "How the engine keeps numbers. godot_variant (Godot; i64 or f64) and gamemaker_real (GameMaker; f64) only match values with the engine's number tag, so far fewer results. Default plain."},
                "value": {"type": "string", "description": "For exact."},
                "min": {"type": "string", "description": "For between."},
                "max": {"type": "string", "description": "For between."}
            }, "required": ["value_type", "kind"]}),
        },
        ToolSpec {
            name: "scan_next",
            description: "Narrow the current scan after the player changed the value in game (ask them with ask_user first). Repeat until only a few results remain.",
            schema: json!({"type": "object", "properties": {
                "kind": {"type": "string", "enum": ["exact", "between", "increased", "decreased", "increased_by", "decreased_by", "changed", "unchanged"]},
                "value": {"type": "string", "description": "For exact, increased_by and decreased_by."},
                "min": {"type": "string"},
                "max": {"type": "string"}
            }, "required": ["kind"]}),
        },
        ToolSpec {
            name: "scan_results",
            description: "List the current scan's results with their current and previous values.",
            schema: json!({"type": "object", "properties": {
                "offset": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_PAGE}
            }}),
        },
        ToolSpec {
            name: "read_memory",
            description: "Read a value (give value_type) or raw bytes (give length, at most 256) at an address.",
            schema: json!({"type": "object", "properties": {
                "address": addr("Where to read"),
                "value_type": vt,
                "length": {"type": "integer", "minimum": 1, "maximum": MAX_READ}
            }, "required": ["address"]}),
        },
        ToolSpec {
            name: "write_value",
            description: "Write a value into the game, for example to check which scan result is the real one: write a distinctive value, then ask the player whether the game shows it. The first change in a session asks the player's permission.",
            schema: json!({"type": "object", "properties": {
                "address": addr("Where to write"),
                "value_type": vt,
                "value": {"type": "string"}
            }, "required": ["address", "value_type", "value"]}),
        },
        ToolSpec {
            name: "find_writers",
            description: "Find the instructions that write to an address (64-bit and 32-bit games). Shows the player your `action` text and watches the address while they do it, until they press Done. Use it on the confirmed address of a value, with an action that changes it (\"Spend some gold\").",
            schema: json!({"type": "object", "properties": {
                "address": addr("The value's address"),
                "size": {"type": "integer", "enum": [1, 2, 4, 8], "description": "The value's size in bytes (4 for i32/f32)."},
                "action": {"type": "string", "description": "What the player should do in game while watching."},
                "seconds": {"type": "integer", "minimum": 5, "maximum": MAX_WATCH, "description": "Longest watch; default 60."}
            }, "required": ["address", "size", "action"]}),
        },
        ToolSpec {
            name: "disassemble",
            description: "Disassemble code starting at an instruction's address, such as one find_writers returned.",
            schema: json!({"type": "object", "properties": {
                "address": addr("An instruction's start"),
                "count": {"type": "integer", "minimum": 1, "maximum": MAX_DISASM}
            }, "required": ["address"]}),
        },
        ToolSpec {
            name: "make_signature",
            description: "Build a byte pattern that finds the instruction at an address again after the game restarts. Returns the module, pattern and offset that save_cheat needs.",
            schema: json!({"type": "object", "properties": {"address": addr("An instruction's start")}, "required": ["address"]}),
        },
        ToolSpec {
            name: "aob_scan",
            description: "Search code for a byte pattern (hex bytes, ?? for any byte), in one module or all code.",
            schema: json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Like 29 41 10 48 8B 05 ?? ?? ?? ??"},
                "module": {"type": "string", "description": "Module name, like game.exe. Omit to search all code."}
            }, "required": ["pattern"]}),
        },
        ToolSpec {
            name: "patch_code",
            description: "Replace code bytes to test a cheat, such as NOPs (90) over the instruction that subtracts gold. Ask the player to check the effect in game. Undo with revert_patch; patches are also undone when the session ends.",
            schema: json!({"type": "object", "properties": {
                "address": addr("First byte to replace"),
                "bytes": {"type": "string", "description": "New bytes as hex, same length as what they replace, like 90 90 90."},
                "label": {"type": "string", "description": "What the patch does."}
            }, "required": ["address", "bytes", "label"]}),
        },
        ToolSpec {
            name: "revert_patch",
            description: "Undo a patch made with patch_code.",
            schema: json!({"type": "object", "properties": {"patch_id": {"type": "integer"}}, "required": ["patch_id"]}),
        },
        ToolSpec {
            name: "ask_user",
            description: "Ask the player to do something in game and press Done (expects \"action\"), or to answer a question (expects \"answer\"). Keep the message to one or two short sentences.",
            schema: json!({"type": "object", "properties": {
                "message": {"type": "string"},
                "expects": {"type": "string", "enum": ["action", "answer"]}
            }, "required": ["message", "expects"]}),
        },
        ToolSpec {
            name: "save_cheat",
            description: "Save a cheat to this game's trainer after the player confirmed it works. Takes the signature from make_signature and the patched bytes; the original bytes are read from the game. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "Short, like Infinite Gold."},
                "description": {"type": "string", "description": "One sentence for the player."},
                "module": {"type": "string"},
                "pattern": {"type": "string"},
                "offset": {"type": "integer", "description": "From the pattern's start to the first patched byte (usually 0)."},
                "patched_bytes": {"type": "string", "description": "Hex bytes written while the cheat is on."},
                "hotkey": {"type": "string", "description": "Optional suggestion like Ctrl+F1."},
                "replaces": {"type": "string", "description": "Only when repairing a saved cheat after a game update: the id of the cheat this one takes the place of."}
            }, "required": ["name", "module", "pattern", "patched_bytes"]}),
        },
    ]
}

impl Tools {
    pub fn new(
        game: Arc<dyn GameAccess>,
        user: Arc<dyn UserPort>,
        store: ProfileStore,
        profile: Profile,
        emit: Emitter,
    ) -> Self {
        Tools {
            game,
            user,
            store,
            profile: Mutex::new(profile),
            scan: Arc::new(Mutex::new(None)),
            patches: Mutex::new(HashMap::new()),
            consent: AtomicBool::new(false),
            emit,
            unity_index: Arc::new(Mutex::new(None)),
            unreal_layout: Arc::new(Mutex::new(None)),
            unreal_index: Arc::new(Mutex::new(HashMap::new())),
            save_list: Mutex::new(Vec::new()),
            save_snapshots: Mutex::new(HashMap::new()),
            save_consent: AtomicBool::new(false),
            found_values: Mutex::new(HashMap::new()),
        }
    }

    /// Where values of find-again cheats saved this session are, by cheat
    /// id: the trainer can hold them without asking the player.
    pub fn found_values(&self) -> HashMap<String, u64> {
        self.found_values.lock().unwrap().clone()
    }

    pub fn profile(&self) -> Profile {
        self.profile.lock().unwrap().clone()
    }

    /// Undo every test patch the AI left in place, for a fresh start.
    pub fn revert_test_patches(&self) {
        let ids: Vec<u32> = self
            .patches
            .lock()
            .unwrap()
            .drain()
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            let _ = self.game.revert_patch(id);
        }
    }

    /// A line for the player saying what a call is about to do.
    pub fn describe(name: &str, input: &Value) -> String {
        let s = |k: &str| opt_text(input, k).unwrap_or_default();
        match name {
            "game_info" => "Looking at the game".into(),
            "scan_start" => match s("kind").as_str() {
                "unknown" => format!("Remembering every {} value", s("value_type")),
                "between" => format!(
                    "Scanning for {} values between {} and {}",
                    s("value_type"),
                    s("min"),
                    s("max")
                ),
                _ => format!("Scanning for {} ({})", s("value"), s("value_type")),
            },
            "scan_next" => format!("Narrowing the scan: {}", s("kind").replace('_', " ")),
            "scan_results" => "Reading scan results".into(),
            "read_memory" => format!("Reading {}", s("address")),
            "write_value" => format!("Writing {} to {}", s("value"), s("address")),
            "find_writers" => format!("Watching what writes {}", s("address")),
            "disassemble" => format!("Reading the code at {}", s("address")),
            "make_signature" => format!("Making a signature for {}", s("address")),
            "aob_scan" => format!("Searching code for {}", s("pattern")),
            "patch_code" => format!("Testing a patch: {}", s("label")),
            "revert_patch" => format!("Undoing patch {}", s("patch_id")),
            "ask_user" => "Waiting for you".into(),
            "save_cheat" => format!("Saving “{}”", s("name")),
            other => unity::describe(other, input)
                .or_else(|| unreal::describe(other, input))
                .or_else(|| saves::describe(other, input))
                .unwrap_or_else(|| format!("Running {other}")),
        }
    }

    pub async fn call(&self, name: &str, input: &Value, cancel: &Cancel) -> Outcome {
        if !input.is_object() {
            return Outcome::err(format!(
                "The input for {name} wasn't valid JSON: {}. Call the tool again with a JSON object.",
                serde_json::to_string(&json!({ "INVALID_JSON": input })).unwrap_or_default()
            ));
        }
        let result = match name {
            "game_info" => self.game_info().await,
            "scan_start" => self.scan(input, true).await,
            "scan_next" => self.scan(input, false).await,
            "scan_results" => self.scan_results(input),
            "read_memory" => self.read_memory(input),
            "write_value" => self.write_value(input).await,
            "find_writers" => self.find_writers(input, cancel).await,
            "disassemble" => self.disassemble(input),
            "make_signature" => self.make_signature(input).await,
            "aob_scan" => self.aob_scan(input).await,
            "patch_code" => self.patch_code(input).await,
            "revert_patch" => self.revert_patch(input),
            "ask_user" => self.ask_user(input).await,
            "save_cheat" => self.save_cheat(input).await,
            other => match self.unity_tool(other, input).await {
                Some(r) => r,
                None => match self.unreal_tool(other, input).await {
                    Some(r) => r,
                    None => match self.saves_tool(other, input).await {
                        Some(r) => r,
                        None => Err(format!("There is no tool called {other}.")),
                    },
                },
            },
        };
        result.unwrap_or_else(Outcome::err)
    }

    async fn game_info(&self) -> Res<Outcome> {
        let info = self.game.info();
        let modules = self.game.modules()?;
        let exe = info.exe.to_ascii_lowercase();
        let mut listed: Vec<&Module> = modules
            .iter()
            .filter(|m| {
                m.name.to_ascii_lowercase() == exe
                    || !m.path.to_ascii_lowercase().contains("\\windows\\")
            })
            .take(15)
            .collect();
        listed.sort_by_key(|m| m.name.to_ascii_lowercase() != exe);
        let lines: Vec<String> = listed
            .iter()
            .map(|m| {
                format!(
                    "{} at {} ({} KB)",
                    m.name,
                    format_address(m.base),
                    m.size / 1024
                )
            })
            .collect();
        Ok(Outcome::ok(
            format!(
                "Game: {}\nExecutable: {} ({})\nEngine: {}\nGuard verdict: {}\nModules (game and its own libraries, {} of {} loaded):\n{}",
                info.name,
                info.exe,
                info.arch,
                info.engine,
                info.verdict,
                lines.len(),
                modules.len(),
                lines.join("\n")
            ),
            format!("{} · {} · {}", info.name, info.engine, info.arch),
        ))
    }

    fn hit_lines(&self, scan: &Scan, offset: usize, limit: usize) -> Vec<String> {
        let ty = scan.value_type();
        let modules = self.game.modules().unwrap_or_default();
        scan.hits(offset, limit)
            .iter()
            .map(|h| {
                let mut now = vec![0u8; ty.size()];
                let current = match self.game.memory().read(h.addr, &mut now) {
                    Ok(()) => ty.format(&now),
                    Err(_) => "unreadable".into(),
                };
                let location = describe_address(&modules, h.addr);
                let place = if location.starts_with("0x") {
                    String::new()
                } else {
                    format!(" ({location})")
                };
                format!(
                    "{}{place}: now {current}, was {}",
                    format_address(h.addr),
                    ty.format(&h.previous)
                )
            })
            .collect()
    }

    async fn scan(&self, input: &Value, first: bool) -> Res<Outcome> {
        let cond = condition(input, first)?;
        let game = Arc::clone(&self.game);
        let slot = Arc::clone(&self.scan);
        let what = describe_condition(&cond);
        let (count, snapshot, ty) = if first {
            let ty = value_type(input)?;
            let options = ScanOptions {
                encoding: saves::encoding(input)?,
                ..ScanOptions::new(ty)
            };
            blocking(move || {
                let scan = Scan::first(game.memory(), options, &cond)?;
                let out = (scan.count(), scan.is_snapshot(), ty);
                *slot.lock().unwrap() = Some(scan);
                Ok(out)
            })
            .await?
        } else {
            blocking(move || {
                let mut scan = slot
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or("There is no scan to narrow; call scan_start first.")?;
                let result = scan.next(game.memory(), &cond);
                let out = (scan.count(), scan.is_snapshot(), scan.value_type());
                *slot.lock().unwrap() = Some(scan);
                result.map(|_| out)
            })
            .await?
        };
        if snapshot {
            return Ok(Outcome::ok(
                format!(
                    "Remembered {count} bytes of memory as {}. Ask the player to change the value, then call scan_next with increased, decreased, changed or unchanged.",
                    ty.label()
                ),
                "Remembered the current values".to_string(),
            ));
        }
        let guard = self.scan.lock().unwrap();
        let scan = guard.as_ref().ok_or("The scan is gone.")?;
        let mut content = format!("{} {} ({}).", plural(count, "result"), what, ty.label());
        if count > 0 {
            let lines = self.hit_lines(scan, 0, SAMPLE);
            content.push_str(&format!("\nFirst {}:\n{}", lines.len(), lines.join("\n")));
        }
        if count == 0 {
            content.push_str(" Nothing matched: try another value type, or start over.");
        } else if count > 20 {
            content
                .push_str("\nAsk the player to change the value again and narrow with scan_next.");
        }
        Ok(Outcome::ok(content, plural(count, "result")))
    }

    fn scan_results(&self, input: &Value) -> Res<Outcome> {
        let offset = number(input, "offset", 0)? as usize;
        let limit = (number(input, "limit", 20)? as usize).clamp(1, MAX_PAGE);
        let guard = self.scan.lock().unwrap();
        let scan = guard
            .as_ref()
            .ok_or("There is no scan; call scan_start first.")?;
        if scan.is_snapshot() {
            return Err(
                "The scan remembers memory but has no results yet; narrow it with scan_next first."
                    .into(),
            );
        }
        let lines = self.hit_lines(scan, offset, limit);
        Ok(Outcome::ok(
            format!(
                "{} in total. Results {}+:\n{}",
                plural(scan.count(), "result"),
                offset,
                lines.join("\n")
            ),
            format!("{} listed", plural(lines.len() as u64, "result")),
        ))
    }

    fn read_memory(&self, input: &Value) -> Res<Outcome> {
        let addr = address(input, "address")?;
        if field(input, "value_type").is_some() {
            let ty = value_type(input)?;
            let mut buf = vec![0u8; ty.size()];
            self.game.memory().read(addr, &mut buf)?;
            let v = ty.format(&buf);
            return Ok(Outcome::ok(
                format!("{} = {v} ({})", format_address(addr), ty.label()),
                v,
            ));
        }
        let len = (number(input, "length", 16)? as usize).clamp(1, MAX_READ);
        let mut buf = vec![0u8; len];
        self.game.memory().read(addr, &mut buf)?;
        Ok(Outcome::ok(
            format!("{}: {}", format_address(addr), format_hex_bytes(&buf)),
            format!("{len} bytes"),
        ))
    }

    async fn consent(&self, what: &str) -> Res<()> {
        if self.consent.load(Ordering::SeqCst) {
            return Ok(());
        }
        let message = format!(
            "The AI wants to change the game's memory ({what}). Allow changes for this session? Everything is undone when you detach."
        );
        match self.user.ask(Ask::Consent { message }).await {
            Reply::Yes => {
                self.consent.store(true, Ordering::SeqCst);
                Ok(())
            }
            Reply::Cancelled => Err("Stopped by the player.".into()),
            _ => Err("The player didn't allow changes to the game. Explain what you wanted to do and ask how to continue.".into()),
        }
    }

    async fn write_value(&self, input: &Value) -> Res<Outcome> {
        let addr = address(input, "address")?;
        let ty = value_type(input)?;
        let value = text(input, "value")?;
        let bytes = ty.encode_text(&value)?;
        self.consent(&format!("write {value} at {}", format_address(addr)))
            .await?;
        self.game.memory().write(addr, &bytes)?;
        Ok(Outcome::ok(
            format!(
                "Wrote {value} ({}) at {}. Ask the player whether the game shows it.",
                ty.label(),
                format_address(addr)
            ),
            format!("Wrote {value}"),
        ))
    }

    async fn find_writers(&self, input: &Value, cancel: &Cancel) -> Res<Outcome> {
        let addr = address(input, "address")?;
        let size = number(input, "size", 4)? as usize;
        let action = text(input, "action")?;
        let seconds = number(input, "seconds", 60)?.clamp(5, MAX_WATCH);
        let stop = Arc::new(AtomicBool::new(false));
        let game = Arc::clone(&self.game);
        let flag = Arc::clone(&stop);
        let mut watch = tokio::task::spawn_blocking(move || {
            game.find_writers(addr, size, Duration::from_secs(seconds), &flag)
        });
        let ask = self.user.ask(Ask::Watching {
            message: action,
            seconds,
        });
        let result = tokio::select! {
            r = &mut watch => r,
            reply = ask => {
                stop.store(true, Ordering::SeqCst);
                let r = watch.await;
                if reply == Reply::Cancelled {
                    return Err("Stopped by the player.".into());
                }
                r
            }
            _ = cancel.cancelled() => {
                stop.store(true, Ordering::SeqCst);
                let _ = watch.await;
                return Err("Stopped by the player.".into());
            }
        };
        let writers = result.map_err(|e| format!("The watcher stopped unexpectedly: {e}"))??;
        if writers.is_empty() {
            return Ok(Outcome::ok(
                format!(
                    "Nothing wrote {} while watching. Check the address is the confirmed one and that the player's action changes the value, then try again.",
                    format_address(addr)
                ),
                "No writes seen",
            ));
        }
        let lines: Vec<String> = writers
            .iter()
            .take(10)
            .map(|w| {
                let code = w
                    .instruction
                    .as_ref()
                    .map_or("(couldn't decode)".to_string(), |i| {
                        format!("{} [{}]", i.text, format_hex_bytes(&i.bytes))
                    });
                format!(
                    "{} ({}): {} — {}",
                    format_address(w.address),
                    w.location,
                    plural(u64::from(w.count), "write"),
                    code
                )
            })
            .collect();
        Ok(Outcome::ok(
            format!(
                "Instructions that wrote {}:\n{}",
                format_address(addr),
                lines.join("\n")
            ),
            plural(writers.len() as u64, "writer"),
        ))
    }

    fn disassemble(&self, input: &Value) -> Res<Outcome> {
        let addr = address(input, "address")?;
        let count = (number(input, "count", 12)? as usize).clamp(1, MAX_DISASM);
        let mut buf = vec![0u8; count * code::MAX_INSTRUCTION];
        // Read as much as is readable, shrinking at the end of a region.
        let mut len = buf.len();
        while len > 0 && self.game.memory().read(addr, &mut buf[..len]).is_err() {
            len /= 2;
        }
        if len == 0 {
            return Err(format!("{} can't be read.", format_address(addr)));
        }
        let modules = self.game.modules().unwrap_or_default();
        let instrs = code::disassemble(&buf[..len], addr, &self.game.info().arch, count);
        let lines: Vec<String> = instrs.iter().map(|i| i.line()).collect();
        Ok(Outcome::ok(
            format!(
                "{}:\n{}",
                describe_address(&modules, addr),
                lines.join("\n")
            ),
            plural(lines.len() as u64, "instruction"),
        ))
    }

    /// Undo the AI's test patches that cover any of `len` bytes at `address`,
    /// so the game's original code is there to read. Returns their ids.
    fn undo_test_patches(&self, address: u64, len: u64) -> Res<Vec<u32>> {
        let ids: Vec<u32> = self
            .patches
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.address < address + len && address < p.address + p.len as u64)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.patches.lock().unwrap().remove(id);
            self.game.revert_patch(*id)?;
        }
        Ok(ids)
    }

    async fn make_signature(&self, input: &Value) -> Res<Outcome> {
        let addr = address(input, "address")?;
        let undone =
            self.undo_test_patches(addr, (MAX_SIGNATURE + code::MAX_INSTRUCTION) as u64)?;
        let note = if undone.is_empty() {
            String::new()
        } else {
            let ids: Vec<String> = undone.iter().map(u32::to_string).collect();
            format!(
                "\nTest patch {} was undone so the original code could be read; patch again if the player should keep testing.",
                ids.join(", ")
            )
        };
        let game = Arc::clone(&self.game);
        blocking(move || {
            let modules = game.modules()?;
            let module = modules.iter().find(|m| m.contains(addr)).ok_or_else(|| {
                format!(
                    "{} isn't inside a module, so it can't be found again after a restart.",
                    format_address(addr)
                )
            })?;
            let mut buf = [0u8; MAX_SIGNATURE + code::MAX_INSTRUCTION];
            let len = buf.len().min((module.base + module.size - addr) as usize);
            game.memory().read(addr, &mut buf[..len])?;
            let arch = game.info().arch;
            let sig = code::make_signature(&buf[..len], addr, &arch, |p| {
                pattern::scan(game.memory(), p, Scope::Module(module), &modules).map(|m| m.len())
            })?;
            Ok(Outcome::ok(
                format!(
                    "module: {}\npattern: {sig}\noffset: 0 (the pattern starts at {}){note}",
                    module.name,
                    format_address(addr)
                ),
                format!("Signature in {}", module.name),
            ))
        })
        .await
    }

    async fn aob_scan(&self, input: &Value) -> Res<Outcome> {
        let pattern = Pattern::parse(&text(input, "pattern")?)?;
        let module = opt_text(input, "module");
        let game = Arc::clone(&self.game);
        blocking(move || {
            let modules = game.modules()?;
            let scope = match &module {
                Some(name) => Scope::Module(
                    modules
                        .iter()
                        .find(|m| m.name.eq_ignore_ascii_case(name))
                        .ok_or_else(|| format!("{name} isn't loaded in the game."))?,
                ),
                None => Scope::Code,
            };
            let found = pattern::scan(game.memory(), &pattern, scope, &modules)?;
            let lines: Vec<String> = found
                .iter()
                .take(20)
                .map(|m| format!("{} ({})", format_address(m.address), m.location))
                .collect();
            Ok(Outcome::ok(
                format!(
                    "{}:\n{}",
                    plural(found.len() as u64, "match"),
                    lines.join("\n")
                ),
                plural(found.len() as u64, "match"),
            ))
        })
        .await
    }

    async fn patch_code(&self, input: &Value) -> Res<Outcome> {
        let addr = address(input, "address")?;
        let bytes = parse_hex_bytes(&text(input, "bytes")?)?;
        let label = opt_text(input, "label").unwrap_or_else(|| "AI test patch".into());
        if bytes.is_empty() || bytes.len() > at_core::profile::MAX_PATCH {
            return Err(format!(
                "A patch must be 1 to {} bytes.",
                at_core::profile::MAX_PATCH
            ));
        }
        let mut before = vec![0u8; bytes.len()];
        self.game.memory().read(addr, &mut before)?;
        self.consent(&format!(
            "patch {} bytes of code at {}",
            bytes.len(),
            format_address(addr)
        ))
        .await?;
        let id = self.game.apply_patch(addr, &bytes, &label)?;
        self.patches.lock().unwrap().insert(
            id,
            TestPatch {
                address: addr,
                len: bytes.len(),
            },
        );
        Ok(Outcome::ok(
            format!(
                "Patch {id} applied at {}: {} -> {}. Ask the player to check the effect in game.",
                format_address(addr),
                format_hex_bytes(&before),
                format_hex_bytes(&bytes)
            ),
            format!("Patch {id} applied"),
        ))
    }

    fn revert_patch(&self, input: &Value) -> Res<Outcome> {
        let id = number(input, "patch_id", 0)? as u32;
        if self.patches.lock().unwrap().remove(&id).is_none() {
            return Err(format!("There is no test patch {id}."));
        }
        self.game.revert_patch(id)?;
        Ok(Outcome::ok(
            format!("Patch {id} undone."),
            format!("Patch {id} undone"),
        ))
    }

    async fn ask_user(&self, input: &Value) -> Res<Outcome> {
        let message = text(input, "message")?;
        let ask = if opt_text(input, "expects").as_deref() == Some("answer") {
            Ask::Question { message }
        } else {
            Ask::Action { message }
        };
        match self.user.ask(ask).await {
            Reply::Done => Ok(Outcome::ok("The player pressed Done.", "Done")),
            Reply::Text(t) => Ok(Outcome::ok(format!("The player answered: {t}"), t)),
            Reply::Yes => Ok(Outcome::ok("The player said yes.", "Yes")),
            Reply::No => Ok(Outcome::ok("The player said no, or couldn't do it.", "No")),
            Reply::Cancelled => Err("Stopped by the player.".into()),
        }
    }

    async fn save_cheat(&self, input: &Value) -> Res<Outcome> {
        let name = text(input, "name")?;
        let description = opt_text(input, "description").unwrap_or_default();
        let module = text(input, "module")?;
        let pattern_text = text(input, "pattern")?;
        let offset = match field(input, "offset") {
            None => 0,
            Some(v) => v.as_i64().ok_or("`offset` must be a whole number.")?,
        };
        let patched = parse_hex_bytes(&text(input, "patched_bytes")?)?;
        let game = Arc::clone(&self.game);

        // Locate the bytes to patch, the same way the runtime will later.
        let pattern = Pattern::parse(&pattern_text)?;
        let modules = game.modules()?;
        let m = modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(&module))
            .ok_or_else(|| format!("{module} isn't loaded in the game."))?
            .clone();
        let found = {
            let (g, p, m2, ms) = (
                Arc::clone(&game),
                pattern.clone(),
                m.clone(),
                modules.clone(),
            );
            blocking(move || pattern::scan(g.memory(), &p, Scope::Module(&m2), &ms)).await?
        };
        let at = match found.as_slice() {
            [one] => one.address,
            [] => return Err(format!("The pattern isn't found in {module}.")),
            many => {
                return Err(format!(
                    "The pattern matches {} places in {module}; make it longer.",
                    many.len()
                ));
            }
        };
        let address = at
            .checked_add_signed(offset)
            .ok_or("The offset is out of range.")?;

        // Undo test patches over those bytes so the originals can be read.
        self.undo_test_patches(address, patched.len() as u64)?;
        let mut original = vec![0u8; patched.len()];
        game.memory().read(address, &mut original)?;
        // What the code around it looks like, to find it again after an update.
        let repair =
            at_core::repair::capture(game.memory(), &m, address, patched.len(), &game.info().arch)
                .ok();
        let cheat = Cheat {
            id: String::new(),
            name: name.clone(),
            description: description.clone(),
            hotkey: opt_text(input, "hotkey"),
            implementation: Implementation::AobPatch {
                module: m.name.clone(),
                pattern: pattern_text,
                offset,
                original: format_hex_bytes(&original),
                patched: format_hex_bytes(&patched),
                repair,
            },
        };
        cheat.validate()?;
        cheat.resolve(game.memory(), &modules, &Engines::default())?;
        let replaces = opt_text(input, "replaces");
        if let Some(id) = &replaces
            && !self
                .profile
                .lock()
                .unwrap()
                .cheats
                .iter()
                .any(|c| &c.id == id)
        {
            return Err(format!(
                "The trainer has no cheat with id “{id}” to replace."
            ));
        }
        self.confirm_and_save_as(cheat, replaces).await
    }

    /// Ask the player to confirm a tested cheat, then add it to the
    /// trainer and save it.
    async fn confirm_and_save(&self, cheat: Cheat) -> Res<Outcome> {
        self.confirm_and_save_as(cheat, None).await
    }

    /// The same, putting the cheat in the place of the one with id
    /// `replaces` when given.
    async fn confirm_and_save_as(&self, cheat: Cheat, replaces: Option<String>) -> Res<Outcome> {
        let name = cheat.name.clone();
        let description = cheat.description.clone();
        match self
            .user
            .ask(Ask::SaveCheat {
                name: name.clone(),
                description,
            })
            .await
        {
            Reply::Yes => {}
            Reply::Cancelled => return Err("Stopped by the player.".into()),
            _ => {
                return Ok(Outcome::ok(
                    "The player chose not to save it. Ask what was wrong.",
                    "Not saved",
                ));
            }
        }
        let profile = {
            let mut p = self.profile.lock().unwrap();
            // The trainer may have changed on disk since this run began, such
            // as a repair the player kept on the Trainer page.
            if let Ok(on_disk) = self.store.load(&p.id) {
                *p = on_disk;
            }
            match &replaces {
                Some(id) => p.replace_cheat(id, cheat)?,
                None => p.add_cheat(cheat)?,
            }
            p.clone()
        };
        self.store.save(&profile)?;
        (self.emit)(Event::CheatSaved {
            profile_id: profile.id.clone(),
            name: name.clone(),
        });
        Ok(Outcome::ok(
            format!(
                "Saved “{name}” to the trainer ({} so far). The player can switch it on from the cheat table.",
                plural(profile.cheats.len() as u64, "cheat")
            ),
            format!("Saved “{name}”"),
        ))
    }
}
