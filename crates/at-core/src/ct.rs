//! Cheat Engine tables (`.CT`): reading them into trainer cheats and writing
//! trainers out as tables.
//!
//! Nothing in a table is ever run. Values at a module address, with or
//! without a pointer chain, become [`Implementation::PointerValue`] cheats.
//! Auto Assembler scripts become [`Implementation::AobPatch`] cheats only in
//! their simplest form: one `aobscanmodule`, then bytes written at the place
//! it found (`db`, `nop`), with the original bytes written back on disable.
//! Scripts that assemble code, use code caves or run Lua are listed as
//! skipped, with the reason.

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Serialize;

use crate::profile::{Cheat, Implementation, MAX_PATCH, MAX_POINTER_HOPS, Profile};
use crate::value::{ValueType, format_hex_bytes, parse_hex_bytes};

/// Largest table read.
pub const MAX_TABLE: usize = 16 * 1024 * 1024;
/// Deepest nesting of groups followed.
const MAX_DEPTH: usize = 32;

/// A table entry that didn't become a cheat, or a cheat that couldn't be
/// written to a table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// A cheat read from a table, with a line saying what it changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub cheat: Cheat,
    pub detail: String,
}

/// What a table holds that a trainer can use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Imported {
    pub found: Vec<Found>,
    pub skipped: Vec<Skipped>,
}

impl Imported {
    pub fn cheats(&self) -> impl Iterator<Item = &Cheat> {
        self.found.iter().map(|f| &f.cheat)
    }
}

fn detail(implementation: &Implementation) -> String {
    match implementation {
        Implementation::PointerValue {
            module,
            offset,
            offsets,
            value_type,
            ..
        } => format!(
            "{} at {}",
            value_type.label(),
            chain_text(module, *offset, offsets)
        ),
        Implementation::AobPatch {
            module, patched, ..
        } => {
            let n = patched.split_whitespace().count();
            format!(
                "Changes {n} byte{} of code in {module}",
                if n == 1 { "" } else { "s" }
            )
        }
        _ => String::new(),
    }
}

/// A trainer written as a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub xml: String,
    pub skipped: Vec<Skipped>,
}

/// "[game.exe+0x1A2B]+0x10+0x4C", or "game.exe+0x1A2B" without pointers.
pub fn chain_text(module: &str, offset: u64, offsets: &[i64]) -> String {
    let mut out = format!("{module}+0x{offset:X}");
    for o in offsets {
        out = format!("[{out}]{}", signed_hex(*o));
    }
    out
}

fn signed_hex(n: i64) -> String {
    if n < 0 {
        format!("-0x{:X}", n.unsigned_abs())
    } else {
        format!("+0x{n:X}")
    }
}

// ---------- A small XML tree ----------

#[derive(Debug, Default)]
struct Node {
    name: String,
    text: String,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }

    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> {
        self.children.iter().filter(move |c| c.name == name)
    }

    fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.trim())
    }
}

fn parse_xml(xml: &str) -> Result<Node, String> {
    let bad = |e: quick_xml::Error| format!("This isn't a readable Cheat Engine table: {e}");
    let mut reader = Reader::from_str(xml);
    let mut stack = vec![Node::default()];
    loop {
        match reader.read_event().map_err(bad)? {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH * 4 {
                    return Err("The table nests too deeply.".into());
                }
                stack.push(Node {
                    name: e.name().as_ref().to_string(),
                    ..Node::default()
                });
            }
            Event::Empty(e) => {
                let node = Node {
                    name: e.name().as_ref().to_string(),
                    ..Node::default()
                };
                stack.last_mut().unwrap().children.push(node);
            }
            Event::End(_) => {
                let node = stack.pop().unwrap();
                stack
                    .last_mut()
                    .ok_or("The table's tags don't match.")?
                    .children
                    .push(node);
            }
            Event::Text(t) => stack.last_mut().unwrap().text.push_str(&t.xml10_content()),
            Event::CData(t) => stack.last_mut().unwrap().text.push_str(&t.into_inner()),
            Event::GeneralRef(r) => {
                let c = match r.resolve_char_ref().map_err(bad)? {
                    Some(c) => c,
                    None => match r.xml10_content().as_ref() {
                        "amp" => '&',
                        "lt" => '<',
                        "gt" => '>',
                        "quot" => '"',
                        "apos" => '\'',
                        other => {
                            return Err(format!("The table uses an unknown entity &{other};."));
                        }
                    },
                };
                stack.last_mut().unwrap().text.push(c);
            }
            Event::Eof => break,
            _ => {}
        }
        if stack.is_empty() {
            return Err("The table's tags don't match.".into());
        }
    }
    let mut root = stack.pop().ok_or("The table is empty.")?;
    if !stack.is_empty() {
        return Err("The table ends in the middle of a tag.".into());
    }
    let table = root
        .children
        .iter()
        .position(|c| c.name == "CheatTable")
        .ok_or("This isn't a Cheat Engine table: it has no CheatTable.")?;
    Ok(root.children.swap_remove(table))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ---------- Import ----------

/// Read a Cheat Engine table. `main_exe` is the game's executable, which
/// scripts call `$process`.
pub fn import(xml: &str, main_exe: &str) -> Result<Imported, String> {
    if xml.len() > MAX_TABLE {
        return Err("The table is too large.".into());
    }
    let table = parse_xml(xml)?;
    let mut out = Imported {
        found: Vec::new(),
        skipped: Vec::new(),
    };
    if let Some(entries) = table.child("CheatEntries") {
        walk(entries, "", main_exe, 0, &mut out);
    }
    if table.text_of("LuaScript").is_some_and(|s| !s.is_empty()) {
        out.skipped.push(Skipped {
            name: "Table script".into(),
            reason: "The table's Lua script isn't run.".into(),
        });
    }
    Ok(out)
}

fn walk(entries: &Node, prefix: &str, main_exe: &str, depth: usize, out: &mut Imported) {
    if depth > MAX_DEPTH {
        return;
    }
    for e in entries.children("CheatEntry") {
        let desc = e
            .text_of("Description")
            .map(|d| d.trim_matches('"').trim().to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| format!("Entry {}", e.text_of("ID").unwrap_or("?")));
        let name = format!("{prefix}{desc}");
        let header = e.text_of("GroupHeader") == Some("1");
        if !header {
            match entry(e, &name, main_exe) {
                Ok(Some(cheat)) => out.found.push(Found {
                    detail: detail(&cheat.implementation),
                    cheat,
                }),
                Ok(None) => {}
                Err(reason) => out.skipped.push(Skipped {
                    name: name.clone(),
                    reason,
                }),
            }
        }
        if let Some(children) = e.child("CheatEntries") {
            walk(children, &format!("{name} / "), main_exe, depth + 1, out);
        }
    }
}

/// One entry as a cheat. `Ok(None)` for entries that hold nothing, like
/// group headers without the flag.
fn entry(e: &Node, name: &str, main_exe: &str) -> Result<Option<Cheat>, String> {
    let kind = e.text_of("VariableType").unwrap_or("");
    let implementation = if kind == "Auto Assembler Script" {
        script(e.text_of("AssemblerScript").unwrap_or(""), main_exe)?
    } else {
        let Some(address) = e.text_of("Address").filter(|a| !a.is_empty()) else {
            return if kind.is_empty() {
                Ok(None)
            } else {
                Err("It has no address.".into())
            };
        };
        let signed = e.text_of("ShowAsSigned") == Some("1");
        let value_type = match (kind, signed) {
            ("Byte", false) => ValueType::U8,
            ("Byte", true) => ValueType::I8,
            ("2 Bytes", false) => ValueType::U16,
            ("2 Bytes", true) => ValueType::I16,
            ("4 Bytes", false) => ValueType::U32,
            ("4 Bytes", true) => ValueType::I32,
            ("8 Bytes", false) => ValueType::U64,
            ("8 Bytes", true) => ValueType::I64,
            ("Float", _) => ValueType::F32,
            ("Double", _) => ValueType::F64,
            (other, _) => {
                return Err(format!(
                    "{} values aren't supported; numbers are.",
                    if other.is_empty() { "Untyped" } else { other }
                ));
            }
        };
        let (module, offset) = module_address(address, main_exe)?;
        let mut offsets = e
            .child("Offsets")
            .map(|o| {
                o.children("Offset")
                    .map(|n| parse_signed_hex(n.text.trim()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        // Tables list the last offset first.
        offsets.reverse();
        if offsets.len() > MAX_POINTER_HOPS {
            return Err(format!("It follows more than {MAX_POINTER_HOPS} pointers."));
        }
        Implementation::PointerValue {
            module,
            offset,
            offsets,
            value_type,
            value: None,
        }
    };
    let cheat = Cheat {
        id: String::new(),
        name: name.to_string(),
        description: String::new(),
        hotkey: e.child("Hotkeys").and_then(hotkey),
        implementation,
    };
    cheat.validate()?;
    Ok(Some(cheat))
}

/// `"game.exe"+1A2B` (hex, quotes optional) as a module and an offset.
fn module_address(text: &str, main_exe: &str) -> Result<(String, u64), String> {
    let t: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if t.contains(['[', ']']) {
        return Err("Its address is an expression, which isn't supported.".into());
    }
    let (module, offset) = match t.split_once('+') {
        Some((m, o)) => (m.trim_matches('"'), Some(o)),
        None => (t.trim_matches('"'), None),
    };
    let module = if module.eq_ignore_ascii_case("$process") {
        main_exe
    } else {
        module
    };
    if !module.contains('.') {
        return Err(if parse_hex(module).is_ok() && offset.is_none() {
            "It has a fixed address, which changes every time the game starts.".into()
        } else {
            format!("Its address uses “{module}”, a name from a script or a symbol.")
        });
    }
    let offset = match offset {
        Some(o) => parse_hex(o)?,
        None => 0,
    };
    Ok((module.to_string(), offset))
}

fn parse_hex(text: &str) -> Result<u64, String> {
    let t = text.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(t, 16).map_err(|_| format!("“{text}” isn't a hex number."))
}

fn parse_signed_hex(text: &str) -> Result<i64, String> {
    match text.strip_prefix('-') {
        Some(rest) => parse_hex(rest).map(|n| -(n as i64)),
        None => parse_hex(text).map(|n| n as i64),
    }
}

/// A Cheat Engine AOB ("48 8B ?? 05", "488B??05", "*" wild) as our pattern.
fn pattern(text: &str) -> Result<String, String> {
    let tokens: Vec<String> = if text.split_whitespace().count() > 1 {
        text.split_whitespace().map(str::to_string).collect()
    } else {
        let t: Vec<char> = text.trim().chars().collect();
        t.chunks(2).map(|c| c.iter().collect()).collect()
    };
    let bytes: Vec<String> = tokens
        .iter()
        .map(|tok| {
            let t = tok.to_ascii_uppercase();
            if t.len() <= 2 && t.chars().all(|c| matches!(c, '?' | '*' | 'X')) {
                Ok("??".to_string())
            } else if t.len() == 2 && t.chars().all(|c| c.is_ascii_hexdigit()) {
                Ok(t)
            } else if t.len() == 2 && t.chars().any(|c| matches!(c, '?' | '*')) {
                // Half-wild bytes ("4?") are matched as wholly wild.
                Ok("??".to_string())
            } else {
                Err(format!("“{tok}” isn't a byte of an AOB pattern."))
            }
        })
        .collect::<Result<_, String>>()?;
    let pattern = bytes.join(" ");
    crate::pattern::Pattern::parse(&pattern)?;
    Ok(pattern)
}

/// Bytes written at places relative to the scanned symbol.
#[derive(Default)]
struct Writes {
    /// (offset from the symbol, bytes), in order.
    blocks: Vec<(i64, Vec<u8>)>,
}

impl Writes {
    /// The writes as one run of bytes, if they are one.
    fn one_block(&self) -> Result<Option<(i64, Vec<u8>)>, String> {
        let mut blocks = self.blocks.clone();
        blocks.sort_by_key(|b| b.0);
        let mut merged: Vec<(i64, Vec<u8>)> = Vec::new();
        for (at, bytes) in blocks {
            match merged.last_mut() {
                Some((start, run)) if *start + run.len() as i64 == at => run.extend(bytes),
                _ => merged.push((at, bytes)),
            }
        }
        match merged.len() {
            0 => Ok(None),
            1 => Ok(merged.pop()),
            _ => Err("It patches more than one place.".into()),
        }
    }
}

/// Strip `//` line comments and `{ }` and `/* */` block comments.
fn strip_comments(script: &str) -> String {
    let mut out = String::new();
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            '{' => {
                for c in chars.by_ref() {
                    if c == '}' {
                        break;
                    }
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The offset a label line names: `sym:` is 0, `sym+10:` is 0x10.
fn label_offset(label: &str, symbol: &str) -> Option<i64> {
    let l = label.trim();
    if l.eq_ignore_ascii_case(symbol) {
        return Some(0);
    }
    let rest = l.get(symbol.len()..)?;
    if !l[..symbol.len()].eq_ignore_ascii_case(symbol) {
        return None;
    }
    let (sign, num) = match rest.chars().next()? {
        '+' => (1, &rest[1..]),
        '-' => (-1, &rest[1..]),
        _ => return None,
    };
    parse_hex(num).ok().map(|n| sign * n as i64)
}

/// The writes in one section of a script.
fn section(
    lines: &[&str],
    symbol: &mut Option<String>,
    scan: &mut Option<(String, String)>,
    main_exe: &str,
) -> Result<Writes, String> {
    let mut writes = Writes::default();
    let mut at: Option<i64> = None;
    for raw in lines {
        let line = raw.trim().trim_end_matches(';').trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let args = |line: &str| -> Vec<String> {
            line.split_once('(')
                .and_then(|(_, r)| r.rsplit_once(')'))
                .map(|(a, _)| a.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_default()
        };
        if lower.starts_with("aobscanmodule(") {
            let a = args(line);
            if a.len() != 3 {
                return Err("Its aobscanmodule isn't in the usual form.".into());
            }
            if scan.is_some() {
                return Err("It scans for more than one place.".into());
            }
            let module = if a[1].eq_ignore_ascii_case("$process") {
                main_exe.to_string()
            } else {
                a[1].clone()
            };
            *symbol = Some(a[0].clone());
            *scan = Some((module, pattern(&a[2])?));
        } else if lower.starts_with("aobscan(") || lower.starts_with("aobscanregion(") {
            return Err("It searches the whole game instead of one module.".into());
        } else if ["registersymbol(", "unregistersymbol(", "label(", "assert("]
            .iter()
            .any(|p| lower.starts_with(p))
        {
            // Bookkeeping and checks; nothing is written.
        } else if let Some(label) = line.strip_suffix(':') {
            let sym = symbol.as_deref().ok_or("It writes before saying where.")?;
            at = Some(label_offset(label, sym).ok_or_else(|| {
                format!("It writes at “{label}”, which isn't the place it scanned for.")
            })?);
        } else if lower.starts_with("db ") {
            let pos = at.ok_or("It writes bytes before saying where.")?;
            let bytes = parse_hex_bytes(line[3..].trim())
                .map_err(|_| "Its db line has more than plain bytes.".to_string())?;
            at = Some(pos + bytes.len() as i64);
            writes.blocks.push((pos, bytes));
        } else if lower == "nop" || lower.starts_with("nop ") {
            let pos = at.ok_or("It writes before saying where.")?;
            let n = match lower.strip_prefix("nop").map(str::trim) {
                Some("") | None => 1,
                Some(n) => parse_hex(n)? as usize,
            };
            if n == 0 || n > MAX_PATCH {
                return Err("Its nop count is out of range.".into());
            }
            at = Some(pos + n as i64);
            writes.blocks.push((pos, vec![0x90; n]));
        } else if [
            "alloc(",
            "dealloc(",
            "globalalloc(",
            "createthread(",
            "loadlibrary(",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
        {
            return Err("It uses a code cave (alloc), which isn't supported.".into());
        } else if lower.starts_with("readmem(") || lower.starts_with("reassemble(") {
            return Err("It copies code around (readmem), which isn't supported.".into());
        } else {
            return Err(format!(
                "It assembles code (“{}”); only byte patches can be imported.",
                line.chars().take(40).collect::<String>()
            ));
        }
    }
    Ok(writes)
}

/// A simple Auto Assembler byte patch as an `aob_patch`.
fn script(text: &str, main_exe: &str) -> Result<Implementation, String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("{$lua}") || lower.contains("luacall(") {
        return Err("It runs Lua, which is never run.".into());
    }
    let cleaned = strip_comments(text);
    let lines: Vec<&str> = cleaned.lines().collect();
    let find = |tag: &str| {
        lines
            .iter()
            .position(|l| l.trim().eq_ignore_ascii_case(tag))
    };
    let (Some(enable), Some(disable)) = (find("[ENABLE]"), find("[DISABLE]")) else {
        return Err("It doesn't have [ENABLE] and [DISABLE] sections.".into());
    };
    if disable < enable {
        return Err("Its [DISABLE] section comes first, which isn't supported.".into());
    }
    let mut symbol = None;
    let mut scan = None;
    let on = section(
        &lines[enable + 1..disable],
        &mut symbol,
        &mut scan,
        main_exe,
    )?;
    let mut no_scan = None;
    let off = section(&lines[disable + 1..], &mut symbol, &mut no_scan, main_exe)?;
    let (module, pattern) = scan.ok_or("It doesn't scan for a place with aobscanmodule.")?;
    let (offset, patched) = on.one_block()?.ok_or("It doesn't write any bytes.")?;
    if patched.len() > MAX_PATCH {
        return Err(format!("It writes more than {MAX_PATCH} bytes."));
    }
    let original = match off.one_block()? {
        Some((at, bytes)) if at == offset && bytes.len() == patched.len() => bytes,
        Some(_) => {
            return Err("Its [DISABLE] section doesn't restore the bytes it changed.".into());
        }
        None => {
            // No bytes written back: take them from the pattern, if it has them.
            let p = crate::pattern::Pattern::parse(&pattern)?;
            let start = usize::try_from(offset)
                .map_err(|_| "Its [DISABLE] section doesn't restore the bytes it changed.")?;
            p.bytes()
                .get(start..start + patched.len())
                .and_then(|b| b.iter().copied().collect::<Option<Vec<u8>>>())
                .ok_or("Its [DISABLE] section doesn't restore the bytes it changed.")?
        }
    };
    Ok(Implementation::AobPatch {
        module,
        pattern,
        offset,
        original: format_hex_bytes(&original),
        patched: format_hex_bytes(&patched),
        repair: None,
    })
}

// ---------- Hotkeys: Windows virtual-key codes ----------

const MODIFIERS: [(u32, &str); 3] = [(17, "Ctrl"), (18, "Alt"), (16, "Shift")];

fn key_name(vk: u32) -> Option<String> {
    Some(match vk {
        0x30..=0x39 => format!("Digit{}", vk - 0x30),
        0x41..=0x5A => format!("Key{}", char::from(vk as u8)),
        0x60..=0x69 => format!("Numpad{}", vk - 0x60),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        0x6A => "NumpadMultiply".into(),
        0x6B => "NumpadAdd".into(),
        0x6D => "NumpadSubtract".into(),
        0x6E => "NumpadDecimal".into(),
        0x6F => "NumpadDivide".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        _ => return None,
    })
}

fn key_code(name: &str) -> Option<u32> {
    let n = name.trim();
    let upper = n.to_ascii_uppercase();
    for (vk, m) in MODIFIERS {
        if upper == m.to_ascii_uppercase() {
            return Some(vk);
        }
    }
    match upper.as_str() {
        "CONTROL" | "CMDORCTRL" | "COMMANDORCONTROL" => return Some(17),
        "OPTION" => return Some(18),
        _ => {}
    }
    let bare = upper
        .strip_prefix("DIGIT")
        .or_else(|| upper.strip_prefix("KEY"))
        .unwrap_or(&upper);
    if bare.len() == 1 {
        let c = bare.as_bytes()[0];
        if c.is_ascii_digit() || c.is_ascii_uppercase() {
            return Some(u32::from(c));
        }
    }
    (0..=0xFF).find(|&vk| key_name(vk).is_some_and(|k| k.eq_ignore_ascii_case(n)))
}

/// The first "Toggle Activation" hotkey, as "Ctrl+F1".
fn hotkey(hotkeys: &Node) -> Option<String> {
    let h = hotkeys.children("Hotkey").find(|h| {
        h.text_of("Action")
            .is_none_or(|a| a.eq_ignore_ascii_case("Toggle Activation"))
    })?;
    let keys: Vec<u32> = h
        .child("Keys")?
        .children("Key")
        .filter_map(|k| k.text.trim().parse().ok())
        .collect();
    let norm = |vk: u32| match vk {
        160 | 161 => 16,
        162 | 163 => 17,
        164 | 165 => 18,
        other => other,
    };
    let mut parts: Vec<String> = MODIFIERS
        .iter()
        .filter(|(m, _)| keys.iter().any(|&k| norm(k) == *m))
        .map(|(_, name)| name.to_string())
        .collect();
    let mut main = keys
        .iter()
        .filter(|&&k| !MODIFIERS.iter().any(|(m, _)| norm(k) == *m));
    let key = key_name(*main.next()?)?;
    if main.next().is_some() {
        return None;
    }
    parts.push(key);
    Some(parts.join("+"))
}

fn hotkey_codes(hotkey: &str) -> Option<Vec<u32>> {
    hotkey.split('+').map(key_code).collect()
}

// ---------- Export ----------

/// Write a trainer as a Cheat Engine table. Cheats a table can't express
/// (found by name in Unity or Unreal, save edits, values found again each
/// session) are listed as skipped.
pub fn export(profile: &Profile) -> Exported {
    let mut entries = String::new();
    let mut skipped = Vec::new();
    let mut symbols: Vec<String> = Vec::new();
    let mut id = 0;
    for cheat in &profile.cheats {
        let body = match &cheat.implementation {
            Implementation::AobPatch {
                module,
                pattern,
                offset,
                original,
                patched,
                ..
            } => {
                let mut sym: String = cheat
                    .id
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                    .collect();
                sym = format!("at_{sym}");
                let base = sym.clone();
                let mut n = 2;
                while symbols.contains(&sym) {
                    sym = format!("{base}_{n}");
                    n += 1;
                }
                symbols.push(sym.clone());
                let at = match offset {
                    0 => format!("{sym}:"),
                    o if *o < 0 => format!("{sym}-{:X}:", o.unsigned_abs()),
                    o => format!("{sym}+{o:X}:"),
                };
                let script = format!(
                    "[ENABLE]\naobscanmodule({sym},{module},{pattern})\nregistersymbol({sym})\n{at}\n  db {patched}\n\n[DISABLE]\n{at}\n  db {original}\nunregistersymbol({sym})\n"
                );
                format!(
                    "      <VariableType>Auto Assembler Script</VariableType>\n      <AssemblerScript>{}</AssemblerScript>\n",
                    escape(&script)
                )
            }
            Implementation::PointerValue {
                module,
                offset,
                offsets,
                value_type,
                ..
            } => {
                let (kind, signed) = match value_type {
                    ValueType::U8 => ("Byte", false),
                    ValueType::I8 => ("Byte", true),
                    ValueType::U16 => ("2 Bytes", false),
                    ValueType::I16 => ("2 Bytes", true),
                    ValueType::U32 => ("4 Bytes", false),
                    ValueType::I32 => ("4 Bytes", true),
                    ValueType::U64 => ("8 Bytes", false),
                    ValueType::I64 => ("8 Bytes", true),
                    ValueType::F32 => ("Float", false),
                    ValueType::F64 => ("Double", false),
                };
                let mut b = format!(
                    "      <ShowAsSigned>{}</ShowAsSigned>\n      <VariableType>{kind}</VariableType>\n      <Address>\"{}\"+{offset:X}</Address>\n",
                    u8::from(signed),
                    escape(module)
                );
                if !offsets.is_empty() {
                    b.push_str("      <Offsets>\n");
                    for o in offsets.iter().rev() {
                        let text = if *o < 0 {
                            format!("-{:X}", o.unsigned_abs())
                        } else {
                            format!("{o:X}")
                        };
                        b.push_str(&format!("        <Offset>{text}</Offset>\n"));
                    }
                    b.push_str("      </Offsets>\n");
                }
                b
            }
            other => {
                let reason = match other {
                    Implementation::UnityField { .. } | Implementation::UnityMethod { .. } => {
                        "It's found by name through the game's Unity runtime, which a table can't do."
                    }
                    Implementation::UnrealField { .. } => {
                        "It's found by name through the game's Unreal data, which a table can't do."
                    }
                    Implementation::SaveEdit { .. } => {
                        "It edits save files, which a table can't do."
                    }
                    _ => "It's found again with your help each session, which a table can't do.",
                };
                skipped.push(Skipped {
                    name: cheat.name.clone(),
                    reason: reason.into(),
                });
                continue;
            }
        };
        let hotkeys = cheat
            .hotkey
            .as_deref()
            .and_then(hotkey_codes)
            .map(|codes| {
                let keys: String = codes
                    .iter()
                    .map(|k| format!("            <Key>{k}</Key>\n"))
                    .collect();
                format!(
                    "      <Hotkeys>\n        <Hotkey>\n          <Action>Toggle Activation</Action>\n          <Keys>\n{keys}          </Keys>\n          <ID>0</ID>\n        </Hotkey>\n      </Hotkeys>\n"
                )
            })
            .unwrap_or_default();
        entries.push_str(&format!(
            "    <CheatEntry>\n      <ID>{id}</ID>\n      <Description>\"{}\"</Description>\n{body}{hotkeys}    </CheatEntry>\n",
            escape(&cheat.name)
        ));
        id += 1;
    }
    Exported {
        xml: format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<CheatTable CheatEngineTableVersion=\"45\">\n  <CheatEntries>\n{entries}  </CheatEntries>\n</CheatTable>\n"
        ),
        skipped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::ProfileGame;

    const SAMPLE: &str = include_str!("../tests/fixtures/ct/sample.ct");

    fn find<'a>(imported: &'a Imported, name: &str) -> &'a Cheat {
        imported
            .cheats()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("no {name} in {:?}", imported.found))
    }

    fn reason<'a>(imported: &'a Imported, name: &str) -> &'a str {
        &imported
            .skipped
            .iter()
            .find(|s| s.name == name)
            .unwrap_or_else(|| panic!("{name} wasn't skipped: {:?}", imported.skipped))
            .reason
    }

    #[test]
    fn imports_pointers_groups_and_simple_scripts() {
        let t = import(SAMPLE, "Hollow.exe").unwrap();

        // A pointer chain: offsets reversed into the order they apply.
        assert_eq!(
            find(&t, "Player / Health").implementation,
            Implementation::PointerValue {
                module: "Hollow.exe".into(),
                offset: 0x1A2B30,
                offsets: vec![0x28, 0x10, -0x8],
                value_type: ValueType::F32,
                value: None,
            }
        );
        let gold = find(&t, "Player / Gold");
        assert_eq!(gold.hotkey.as_deref(), Some("Ctrl+F1"));
        assert!(matches!(
            gold.implementation,
            Implementation::PointerValue { value_type: ValueType::I32, ref offsets, .. } if offsets.is_empty()
        ));

        // A NOP script with its original bytes written back.
        assert_eq!(
            find(&t, "Infinite Ammo").implementation,
            Implementation::AobPatch {
                module: "Hollow.exe".into(),
                pattern: "29 41 10 ?? 8B 5C 24 30".into(),
                offset: 0,
                original: "29 41 10".into(),
                patched: "90 90 90".into(),
                repair: None,
            }
        );
        assert_eq!(
            find(&t, "Infinite Ammo").hotkey.as_deref(),
            Some("Alt+Numpad1")
        );
        // $process, an offset, nop with a count, and the original bytes taken
        // from the pattern because [DISABLE] doesn't write them back.
        assert_eq!(
            find(&t, "No Cooldown").implementation,
            Implementation::AobPatch {
                module: "Hollow.exe".into(),
                pattern: "48 8B 05 ?? ?? ?? ?? FF 48 0C".into(),
                offset: 7,
                original: "FF 48 0C".into(),
                patched: "90 90 90".into(),
                repair: None,
            }
        );

        assert!(reason(&t, "God Mode").contains("code cave"));
        assert!(reason(&t, "Teleport").contains("Lua"));
        assert!(reason(&t, "Old Address").contains("fixed address"));
        assert!(reason(&t, "Name").contains("String"));
        assert!(reason(&t, "Script Value").contains("symbol"));
        assert!(reason(&t, "Table script").contains("Lua"));
        // The group header itself isn't a cheat.
        assert!(!t.cheats().any(|c| c.name == "Player"));
        assert_eq!(t.found.len(), 4, "{:?}", t.found);
        assert_eq!(
            t.found[0].detail,
            "Float at [[[Hollow.exe+0x1A2B30]+0x28]+0x10]-0x8"
        );
        assert_eq!(t.found[2].detail, "Changes 3 bytes of code in Hollow.exe");
    }

    #[test]
    fn exports_and_reads_back_the_same_cheats() {
        let mut p = Profile::new(
            ProfileGame {
                name: "Hollow".into(),
                steam_app_id: None,
                exe: "Hollow.exe".into(),
                exe_size: None,
                engine: None,
            },
            None,
        );
        let patch = Cheat {
            id: String::new(),
            name: "Infinite <Ammo> & more".into(),
            description: String::new(),
            hotkey: Some("Ctrl+Shift+KeyA".into()),
            implementation: Implementation::AobPatch {
                module: "Hollow.exe".into(),
                pattern: "48 8B ?? 29 41 10".into(),
                offset: 3,
                original: "29 41 10".into(),
                patched: "90 90 90".into(),
                repair: None,
            },
        };
        let back = Cheat {
            name: "Step back".into(),
            hotkey: None,
            implementation: Implementation::AobPatch {
                module: "Hollow.exe".into(),
                pattern: "C3 29 41 10".into(),
                offset: -2,
                original: "CC CC".into(),
                patched: "90 90".into(),
                repair: None,
            },
            ..patch.clone()
        };
        let health = Cheat {
            id: String::new(),
            name: "Health".into(),
            description: String::new(),
            hotkey: Some("F5".into()),
            implementation: Implementation::PointerValue {
                module: "Hollow.exe".into(),
                offset: 0x1A2B30,
                offsets: vec![0x28, -0x8],
                value_type: ValueType::F32,
                value: None,
            },
        };
        let saves = Cheat {
            id: String::new(),
            name: "Gold in save".into(),
            description: String::new(),
            hotkey: None,
            implementation: Implementation::SaveEdit {
                root: crate::saves::locate::Root::Game,
                dir: "save".into(),
                pattern: "*.sav".into(),
                changes: vec![crate::profile::SaveChange {
                    path: "gold".into(),
                    value: "9".into(),
                }],
            },
        };
        for c in [patch.clone(), back.clone(), health.clone(), saves] {
            p.add_cheat(c).unwrap();
        }
        let out = export(&p);
        assert_eq!(out.skipped.len(), 1);
        assert!(out.skipped[0].reason.contains("save files"));

        let t = import(&out.xml, "Hollow.exe").unwrap();
        assert!(t.skipped.is_empty(), "{:?}", t.skipped);
        assert_eq!(t.found.len(), 3);
        for (got, want) in t.cheats().zip([&patch, &back, &health]) {
            assert_eq!(got.name, want.name);
            assert_eq!(got.implementation, want.implementation);
            assert_eq!(got.hotkey, want.hotkey);
        }
    }

    #[test]
    fn rejects_files_that_are_not_tables() {
        assert!(
            import("<html></html>", "a.exe")
                .unwrap_err()
                .contains("CheatTable")
        );
        assert!(import("not xml <", "a.exe").is_err());
    }

    #[test]
    fn patterns_and_chains() {
        assert_eq!(pattern("488B??05").unwrap(), "48 8B ?? 05");
        assert_eq!(pattern("48 8b * 4? x").unwrap(), "48 8B ?? ?? ??");
        assert!(pattern("48 GG").is_err());
        assert_eq!(chain_text("g.exe", 0x10, &[]), "g.exe+0x10");
        assert_eq!(
            chain_text("g.exe", 0x10, &[0x28, -8]),
            "[[g.exe+0x10]+0x28]-0x8"
        );
        assert_eq!(key_code("Numpad1"), Some(0x61));
        assert_eq!(key_code("Ctrl"), Some(17));
        assert_eq!(key_code("KeyA"), Some(0x41));
        assert_eq!(key_code("F12"), Some(0x7B));
    }
}
