//! Game save files: read them as a list of named values, change some, and
//! write them back in the same format.
//!
//! Each format's reader lists the file's scalar values (numbers, strings,
//! bools) with a path, like `party._gold` or `[1].party.@gold`, and where
//! the value's bytes are. An edit re-encodes only the changed values and
//! splices them in, so everything else in the file stays byte for byte as
//! the game wrote it. Wrappers (compression, base64, Ren'Py's zip) are
//! undone on reading and redone on writing, and every edit is checked by
//! reading the result back.

mod godot;
mod ini;
mod json;
pub mod locate;
mod lzstring;
mod marshal;
mod pickle;

use std::io::{Read, Write};
use std::ops::Range;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};

/// Largest save file read.
pub const MAX_SAVE: u64 = 64 << 20;

/// A value in a save file.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl Scalar {
    pub fn text(&self) -> String {
        match self {
            Scalar::Null => "null".into(),
            Scalar::Bool(b) => b.to_string(),
            Scalar::Int(i) => i.to_string(),
            Scalar::Float(f) => format!("{f}"),
            Scalar::Str(s) => format!("{s:?}"),
        }
    }

    /// The kind, for the AI: "int", "float", "bool", "text", "null".
    pub fn kind(&self) -> &'static str {
        match self {
            Scalar::Null => "null",
            Scalar::Bool(_) => "bool",
            Scalar::Int(_) => "int",
            Scalar::Float(_) => "float",
            Scalar::Str(_) => "text",
        }
    }

    fn same(&self, other: &Scalar) -> bool {
        match (self, other) {
            (Scalar::Float(a), Scalar::Float(b)) => {
                a == b || (a - b).abs() <= 1e-6 * a.abs().max(1.0)
            }
            (Scalar::Float(a), Scalar::Int(b)) | (Scalar::Int(b), Scalar::Float(a)) => {
                (*a - *b as f64).abs() < 1e-9
            }
            // Text numbers may be written with more decimals.
            (Scalar::Str(a), Scalar::Str(b)) => {
                a == b
                    || matches!((a.trim().parse::<f64>(), b.trim().parse::<f64>()), (Ok(x), Ok(y)) if x == y)
            }
            _ => self == other,
        }
    }
}

/// How a value is written, so an edit writes it the same way.
#[derive(Debug, Clone, PartialEq)]
enum Style {
    Json(json::Style),
    Ini(ini::Style),
    Marshal(marshal::Style),
    Godot(godot::Style),
    Pickle(pickle::Style),
}

/// One value in a save file.
#[derive(Debug, Clone, PartialEq)]
pub struct Leaf {
    pub path: String,
    pub value: Scalar,
    span: Range<usize>,
    style: Style,
    /// Length fields (position, width in bytes) that count this value's
    /// bytes and must grow or shrink with it.
    lengths: Vec<(usize, u8)>,
}

/// What a save file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Json,
    /// JSON in base64.
    Base64Json,
    /// RPG Maker MV `.rpgsave`: JSON compressed with LZString, in base64.
    RpgMakerMv,
    /// RPG Maker MZ `.rmmzsave`: JSON compressed with zlib.
    RpgMakerMz,
    /// RPG Maker XP/VX/VX Ace: Ruby Marshal dumps.
    RubyMarshal,
    /// INI and similar `key = value` text: GameMaker ini files, Godot
    /// ConfigFile and text resources.
    Ini,
    /// Godot's binary Variant encoding (`store_var`, `var_to_bytes`).
    GodotVariant,
    /// Ren'Py: a zip whose `log` is a Python pickle.
    RenPy,
    /// Anything else: values are addressed by offset, like `@0x1C:i32`.
    Binary,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Format::Json => "JSON",
            Format::Base64Json => "base64 JSON",
            Format::RpgMakerMv => "RPG Maker MV save",
            Format::RpgMakerMz => "RPG Maker MZ save",
            Format::RubyMarshal => "RPG Maker XP/VX/Ace save (Ruby Marshal)",
            Format::Ini => "INI / key = value text",
            Format::GodotVariant => "Godot binary variant",
            Format::RenPy => "Ren'Py save (pickle in zip)",
            Format::Binary => "unknown binary",
        }
    }
}

/// How the readable content is wrapped in the file.
#[derive(Debug, Clone, PartialEq)]
enum Wrapper {
    None,
    Base64,
    LzString,
    /// zlib; `latin1` when the bytes were written as a string, each byte
    /// as one character encoded in UTF-8 (RPG Maker MZ).
    Zlib {
        latin1: bool,
    },
    /// The zip's entries; the content is entry `log`.
    Zip {
        entries: Vec<(String, Vec<u8>, bool)>,
    },
}

/// A save file, read.
#[derive(Debug, Clone)]
pub struct Save {
    pub format: Format,
    pub leaves: Vec<Leaf>,
    /// The content inside any wrapper.
    plain: Vec<u8>,
    wrapper: Wrapper,
    /// Notes for the player, like Ren'Py's save signatures.
    pub notes: Vec<String>,
}

/// Builds paths: `a.b[2].c`. Keys are used as they are.
fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

fn index(prefix: &str, i: usize) -> String {
    format!("{prefix}[{i}]")
}

/// Paths made unique: a repeated path gets `#2`, `#3`...
fn unique(mut leaves: Vec<Leaf>) -> Vec<Leaf> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for l in &mut leaves {
        let n = seen.entry(l.path.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            l.path = format!("{}#{n}", l.path);
        }
    }
    leaves
}

fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(bytes)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

fn deflate(bytes: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(bytes).expect("writing to memory");
    e.finish().expect("writing to memory")
}

fn is_base64(text: &str) -> bool {
    let t = text.trim();
    t.len() >= 8
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

fn read_zip(bytes: &[u8]) -> Option<Vec<(String, Vec<u8>, bool)>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).ok()?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).ok()?;
        let deflated = f.compression() != zip::CompressionMethod::Stored;
        let mut data = Vec::new();
        f.read_to_end(&mut data).ok()?;
        out.push((f.name().ok()?.to_string(), data, deflated));
    }
    Some(out)
}

fn write_zip(entries: &[(String, Vec<u8>, bool)]) -> Result<Vec<u8>, String> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data, deflated) in entries {
        let method = if *deflated {
            zip::CompressionMethod::Deflated
        } else {
            zip::CompressionMethod::Stored
        };
        let opts = zip::write::SimpleFileOptions::default().compression_method(method);
        w.start_file(name.as_str(), opts)
            .map_err(|e| e.to_string())?;
        w.write_all(data).map_err(|e| e.to_string())?;
    }
    Ok(w.finish().map_err(|e| e.to_string())?.into_inner())
}

impl Save {
    /// Read a save file's bytes.
    pub fn open(bytes: &[u8]) -> Result<Save, String> {
        Save::open_as(bytes, None)
    }

    fn open_as(bytes: &[u8], want: Option<Format>) -> Result<Save, String> {
        let ok = |f: Format| want.is_none_or(|w| w == f);
        let save = |format, plain: Vec<u8>, wrapper, leaves| Save {
            format,
            leaves: unique(leaves),
            plain,
            wrapper,
            notes: Vec::new(),
        };
        // Ren'Py: a zip with a pickled `log`.
        if ok(Format::RenPy)
            && bytes.starts_with(b"PK\x03\x04")
            && let Some(entries) = read_zip(bytes)
            && let Some((_, log, _)) = entries.iter().find(|(n, _, _)| n == "log")
        {
            let leaves = pickle::leaves(log)?;
            let plain = log.clone();
            let signed = entries.iter().any(|(n, _, _)| n == "signatures");
            let mut s = save(Format::RenPy, plain, Wrapper::Zip { entries }, leaves);
            if signed {
                s.notes.push("This Ren'Py save is signed. After an edit, Ren'Py asks whether to trust it when it is loaded; choose yes.".into());
            }
            return Ok(s);
        }
        if ok(Format::RubyMarshal) && bytes.starts_with(&[4, 8]) {
            let leaves = marshal::leaves(bytes)?;
            return Ok(save(
                Format::RubyMarshal,
                bytes.to_vec(),
                Wrapper::None,
                leaves,
            ));
        }
        // zlib (RPG Maker MZ), raw or written as a string.
        if ok(Format::RpgMakerMz) && bytes.first() == Some(&0x78) {
            let latin1 = std::str::from_utf8(bytes)
                .ok()
                .map(|s| s.chars().map(|c| c as u32).collect::<Vec<u32>>())
                .filter(|cs| cs.iter().all(|&c| c < 256))
                .map(|cs| cs.into_iter().map(|c| c as u8).collect::<Vec<u8>>());
            for (data, is_latin1) in [(Some(bytes.to_vec()), false), (latin1, true)] {
                if let Some(plain) = data.as_deref().and_then(inflate)
                    && let Ok(leaves) = json::leaves(&plain)
                {
                    return Ok(save(
                        Format::RpgMakerMz,
                        plain,
                        Wrapper::Zlib { latin1: is_latin1 },
                        leaves,
                    ));
                }
            }
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            let t = text.trim_start_matches('\u{feff}').trim_start();
            if ok(Format::Json)
                && (t.starts_with('{') || t.starts_with('['))
                && let Ok(leaves) = json::leaves(bytes)
            {
                return Ok(save(Format::Json, bytes.to_vec(), Wrapper::None, leaves));
            }
            if is_base64(text) {
                if ok(Format::Base64Json)
                    && let Ok(plain) = B64.decode(text.trim())
                    && plain.first().is_some_and(|c| matches!(c, b'{' | b'['))
                    && let Ok(leaves) = json::leaves(&plain)
                {
                    return Ok(save(Format::Base64Json, plain, Wrapper::Base64, leaves));
                }
                if ok(Format::RpgMakerMv)
                    && let Some(json) = lzstring::decompress_from_base64(text.trim())
                    && json.trim_start().starts_with(['{', '['])
                    && let Ok(leaves) = json::leaves(json.as_bytes())
                {
                    return Ok(save(
                        Format::RpgMakerMv,
                        json.into_bytes(),
                        Wrapper::LzString,
                        leaves,
                    ));
                }
            }
            if ok(Format::Ini)
                && let Some(leaves) = ini::leaves(text)
            {
                return Ok(save(Format::Ini, bytes.to_vec(), Wrapper::None, leaves));
            }
        }
        if ok(Format::GodotVariant)
            && let Some(leaves) = godot::leaves(bytes)
        {
            return Ok(save(
                Format::GodotVariant,
                bytes.to_vec(),
                Wrapper::None,
                leaves,
            ));
        }
        let mut s = save(Format::Binary, bytes.to_vec(), Wrapper::None, Vec::new());
        if bytes.starts_with(b"GDEC") {
            s.notes.push("This is an encrypted Godot file; it can't be read without the game's key. Change the value in memory instead.".into());
        }
        if want.is_some_and(|w| w != Format::Binary) {
            return Err(format!(
                "The file is no longer a {}.",
                want.unwrap().label()
            ));
        }
        Ok(s)
    }

    /// The file's raw content (inside any wrapper), for binary files.
    pub fn content(&self) -> &[u8] {
        &self.plain
    }

    pub fn leaf(&self, path: &str) -> Option<&Leaf> {
        self.leaves.iter().find(|l| l.path == path)
    }

    /// Readable text in a binary file: runs of 4 or more printable
    /// characters, with their offsets.
    pub fn strings(&self, limit: usize) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut start = None;
        for (i, &b) in self.plain.iter().chain(std::iter::once(&0)).enumerate() {
            let printable = (0x20..0x7F).contains(&b);
            match (printable, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    if i - s >= 4 {
                        out.push((s, String::from_utf8_lossy(&self.plain[s..i]).into_owned()));
                        if out.len() >= limit {
                            break;
                        }
                    }
                    start = None;
                }
                _ => {}
            }
        }
        out
    }

    /// The file with `changes` (path, new value as text) made, in the
    /// same format, checked by reading it back.
    pub fn edit(&self, changes: &[(String, String)]) -> Result<Vec<u8>, String> {
        if changes.is_empty() {
            return Err("No changes given.".into());
        }
        let mut plain = self.plain.clone();
        let mut expect = Vec::new();
        if self.format == Format::Binary {
            for (path, text) in changes {
                let (offset, ty) = binary_path(path)?;
                let bytes = ty.encode_text(text)?;
                let end = offset + bytes.len();
                if end > plain.len() {
                    return Err(format!("{path} is past the end of the file."));
                }
                plain[offset..end].copy_from_slice(&bytes);
            }
            return Ok(plain);
        }
        let mut edits: Vec<(&Leaf, Vec<u8>)> = Vec::new();
        for (path, text) in changes {
            let leaf = self.leaf(path).ok_or_else(|| {
                format!(
                    "The save has no value at {path}. Use a path exactly as read_save lists it."
                )
            })?;
            let value = coerce(&leaf.value, text).map_err(|e| format!("{path}: {e}"))?;
            let bytes = match &leaf.style {
                Style::Json(s) => json::encode(*s, &value),
                Style::Ini(s) => ini::encode(s, &value),
                Style::Marshal(s) => marshal::encode(*s, &value),
                Style::Godot(s) => godot::encode(*s, &value),
                Style::Pickle(s) => pickle::encode(*s, &value),
            }
            .map_err(|e| format!("{path}: {e}"))?;
            edits.push((leaf, bytes));
            expect.push((path.clone(), value));
        }
        edits.sort_by_key(|(l, _)| std::cmp::Reverse(l.span.start));
        for w in edits.windows(2) {
            if w[0].0.span.start == w[1].0.span.start {
                return Err(format!("{} is changed twice.", w[0].0.path));
            }
        }
        for (leaf, bytes) in &edits {
            let delta = bytes.len() as i64 - leaf.span.len() as i64;
            plain.splice(leaf.span.clone(), bytes.iter().copied());
            for &(pos, width) in &leaf.lengths {
                adjust_length(&mut plain, pos, width, delta)?;
            }
        }
        let out = match &self.wrapper {
            Wrapper::None => plain.clone(),
            Wrapper::Base64 => B64.encode(&plain).into_bytes(),
            Wrapper::LzString => {
                let text = String::from_utf8(plain.clone()).map_err(|e| e.to_string())?;
                lzstring::compress_to_base64(&text).into_bytes()
            }
            Wrapper::Zlib { latin1 } => {
                let z = deflate(&plain);
                if *latin1 {
                    z.iter()
                        .map(|&b| b as char)
                        .collect::<String>()
                        .into_bytes()
                } else {
                    z
                }
            }
            Wrapper::Zip { entries } => {
                let mut entries = entries.clone();
                for e in entries.iter_mut().filter(|e| e.0 == "log") {
                    e.1 = plain.clone();
                }
                write_zip(&entries)?
            }
        };
        // Read it back.
        let check = Save::open_as(&out, Some(self.format))
            .map_err(|e| format!("The edited file didn't read back: {e}"))?;
        for (path, value) in &expect {
            match check.leaf(path) {
                Some(l) if l.value.same(value) => {}
                Some(l) => {
                    return Err(format!(
                        "{path} read back as {} instead of {}.",
                        l.value.text(),
                        value.text()
                    ));
                }
                None => return Err(format!("{path} is missing after the edit.")),
            }
        }
        if check.leaves.len() != self.leaves.len() {
            return Err("The edit changed the file's structure; nothing was written.".into());
        }
        Ok(out)
    }
}

fn adjust_length(buf: &mut [u8], pos: usize, width: u8, delta: i64) -> Result<(), String> {
    let w = usize::from(width);
    let field = buf
        .get_mut(pos..pos + w)
        .ok_or("A length field is outside the file.")?;
    let mut b = [0u8; 8];
    b[..w].copy_from_slice(field);
    let old = u64::from_le_bytes(b) as i64;
    let new = old + delta;
    if new < 0 || (w == 4 && new > i64::from(u32::MAX)) {
        return Err("A length field would overflow.".into());
    }
    field.copy_from_slice(&(new as u64).to_le_bytes()[..w]);
    Ok(())
}

/// The new value for `old`'s place, from text.
fn coerce(old: &Scalar, text: &str) -> Result<Scalar, String> {
    let t = text.trim();
    let number = || -> Result<Scalar, String> {
        if let Ok(i) = t.parse::<i64>() {
            Ok(Scalar::Int(i))
        } else {
            t.parse::<f64>()
                .map(Scalar::Float)
                .map_err(|_| format!("'{t}' isn't a number."))
        }
    };
    match old {
        Scalar::Int(_) => number(),
        Scalar::Float(_) => t
            .parse::<f64>()
            .map(Scalar::Float)
            .map_err(|_| format!("'{t}' isn't a number.")),
        Scalar::Bool(_) => match t.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Scalar::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(Scalar::Bool(false)),
            _ => Err(format!("'{t}' isn't true or false.")),
        },
        Scalar::Str(_) => Ok(Scalar::Str(text.to_string())),
        Scalar::Null => Err("it is empty (null) and can't be changed.".into()),
    }
}

/// "@0x1C:i32" in a binary file.
pub fn binary_path(path: &str) -> Result<(usize, crate::value::ValueType), String> {
    let bad = || format!("“{path}” isn't a binary location like @0x1C:i32.");
    let rest = path.trim().strip_prefix('@').ok_or_else(bad)?;
    let (off, ty) = rest.split_once(':').ok_or_else(bad)?;
    let off = off.trim();
    let offset = match off.strip_prefix("0x").or_else(|| off.strip_prefix("0X")) {
        Some(h) => usize::from_str_radix(h, 16),
        None => off.parse(),
    }
    .map_err(|_| bad())?;
    let ty = serde_json::from_value(serde_json::Value::String(ty.trim().to_lowercase()))
        .map_err(|_| bad())?;
    Ok((offset, ty))
}

/// Values that differ between two reads of a save: (path, before, after).
pub fn changes(before: &Save, after: &Save) -> Vec<(String, Scalar, Scalar)> {
    let old: std::collections::HashMap<&str, &Scalar> = before
        .leaves
        .iter()
        .map(|l| (l.path.as_str(), &l.value))
        .collect();
    after
        .leaves
        .iter()
        .filter_map(|l| {
            let was = old.get(l.path.as_str())?;
            (!was.same(&l.value)).then(|| (l.path.clone(), (*was).clone(), l.value.clone()))
        })
        .collect()
}

/// 4-byte words that differ between two versions of a binary file:
/// (offset, before, after).
pub fn binary_changes(before: &[u8], after: &[u8]) -> Vec<(usize, [u8; 4], [u8; 4])> {
    let n = before.len().min(after.len()) / 4;
    (0..n)
        .filter_map(|i| {
            let o = i * 4;
            let a: [u8; 4] = before[o..o + 4].try_into().unwrap();
            let b: [u8; 4] = after[o..o + 4].try_into().unwrap();
            (a != b).then_some((o, a, b))
        })
        .collect()
}

/// `json` written the way RPG Maker MV writes saves (LZString base64).
pub fn rpg_maker_mv(json: &str) -> String {
    lzstring::compress_to_base64(json)
}

#[cfg(test)]
mod tests;
