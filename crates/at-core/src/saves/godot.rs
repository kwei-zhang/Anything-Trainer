//! Godot's binary Variant encoding, as written by `store_var` (each value
//! after a 4-byte length) and `var_to_bytes` (no length). Godot 3 and 4
//! number the types differently; both are tried.

use super::{Leaf, Scalar, Style as Any, index, join};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    /// A whole variant: header and value. `type_id` is the type id for
    /// text (String or StringName).
    Int,
    Float,
    Bool,
    Text {
        type_id: u32,
    },
    /// An element of a packed array: the bare value.
    I32,
    I64,
    F32,
    F64,
}

const FLAG_64: u32 = 1 << 16;
const MAX_DEPTH: usize = 256;

#[derive(Clone, Copy, PartialEq)]
enum Version {
    Three,
    Four,
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    v: Version,
    out: Vec<Leaf>,
    /// Position of the enclosing store_var length, if any.
    frame: Option<usize>,
}

enum Key {
    Text(String),
    Int(i64),
    Other,
}

impl Parser<'_> {
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("Godot variant: {what} at byte {}", self.i))
    }

    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        if self.i + n > self.b.len() {
            return self.err("the data ends early");
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn string(&mut self) -> Result<String, String> {
        let n = self.u32()? as usize;
        let s = String::from_utf8(self.take(n)?.to_vec())
            .map_err(|_| "Godot variant: text isn't UTF-8".to_string())?;
        let pad = (4 - n % 4) % 4;
        self.take(pad)?;
        Ok(s)
    }

    fn leaf(&mut self, path: &str, value: Scalar, start: usize, style: Style) {
        if path.is_empty() {
            return;
        }
        self.out.push(Leaf {
            path: path.to_string(),
            value,
            span: start..self.i,
            style: Any::Godot(style),
            lengths: self.frame.map(|p| (p, 4)).into_iter().collect(),
        });
    }

    /// Type info of a typed array or dictionary half.
    fn container_type(&mut self, kind: u32) -> Result<(), String> {
        match kind {
            0 => {}
            1 => {
                self.u32()?;
            }
            _ => {
                self.string()?;
            }
        }
        Ok(())
    }

    fn value(&mut self, path: &str, depth: usize) -> Result<Key, String> {
        if depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        let start = self.i;
        let header = self.u32()?;
        let (ty, wide) = match self.v {
            Version::Four => (header & 0xFF, header & FLAG_64 != 0),
            Version::Three => (header & 0xFFFF, header & FLAG_64 != 0),
        };
        // Floats in vectors and matrices: 4 bytes, or 8 in double builds.
        let real = if wide { 8 } else { 4 };
        let g4 = self.v == Version::Four;
        let (dict, array) = if g4 { (27, 28) } else { (18, 19) };
        match ty {
            0 => {}
            1 => {
                let b = self.u32()? != 0;
                self.leaf(path, Scalar::Bool(b), start, Style::Bool);
            }
            2 => {
                let v = if wide {
                    i64::from_le_bytes(self.take(8)?.try_into().unwrap())
                } else {
                    i64::from(self.u32()? as i32)
                };
                self.leaf(path, Scalar::Int(v), start, Style::Int);
                return Ok(Key::Int(v));
            }
            3 => {
                let v = if wide {
                    f64::from_le_bytes(self.take(8)?.try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
                };
                if v.is_finite() {
                    self.leaf(path, Scalar::Float(v), start, Style::Float);
                }
            }
            4 => {
                let s = self.string()?;
                self.leaf(
                    path,
                    Scalar::Str(s.clone()),
                    start,
                    Style::Text { type_id: 4 },
                );
                return Ok(Key::Text(s));
            }
            21 if g4 => {
                let s = self.string()?;
                self.leaf(
                    path,
                    Scalar::Str(s.clone()),
                    start,
                    Style::Text { type_id: 21 },
                );
                return Ok(Key::Text(s));
            }
            t if t == dict => {
                if g4 {
                    self.container_type((header >> 16) & 3)?;
                    self.container_type((header >> 18) & 3)?;
                }
                let n = self.u32()? & 0x7FFF_FFFF;
                for k in 0..n as usize {
                    let key = self.value("", depth + 1)?;
                    let p = if path.is_empty() {
                        String::new()
                    } else {
                        match key {
                            Key::Text(s) => join(path, &s),
                            Key::Int(i) => join(path, &i.to_string()),
                            Key::Other => join(path, &format!("{{{k}}}")),
                        }
                    };
                    self.value(&p, depth + 1)?;
                }
            }
            t if t == array => {
                if g4 {
                    self.container_type((header >> 16) & 3)?;
                }
                let n = self.u32()? & 0x7FFF_FFFF;
                for k in 0..n as usize {
                    let p = if path.is_empty() {
                        String::new()
                    } else {
                        index(path, k)
                    };
                    self.value(&p, depth + 1)?;
                }
            }
            _ => self.other(ty, header, real, depth, path)?,
        }
        Ok(Key::Other)
    }

    /// Values that aren't listed: skipped by size.
    fn other(
        &mut self,
        ty: u32,
        header: u32,
        real: usize,
        depth: usize,
        path: &str,
    ) -> Result<(), String> {
        let wide = header & FLAG_64 != 0;
        // Sizes of values with a fixed size.
        let fixed: Option<usize> = match (self.v, ty) {
            (Version::Four, 5) => Some(2 * real),
            (Version::Four, 6) => Some(8),
            (Version::Four, 7) => Some(4 * real),
            (Version::Four, 8) => Some(16),
            (Version::Four, 9) => Some(3 * real),
            (Version::Four, 10) => Some(12),
            (Version::Four, 11) => Some(6 * real),
            (Version::Four, 12) => Some(4 * real),
            (Version::Four, 13) => Some(16),
            (Version::Four, 14) => Some(4 * real),
            (Version::Four, 15) => Some(4 * real),
            (Version::Four, 16) => Some(6 * real),
            (Version::Four, 17) => Some(9 * real),
            (Version::Four, 18) => Some(12 * real),
            (Version::Four, 19) => Some(16 * real),
            (Version::Four, 20) => Some(16),
            (Version::Four, 23) => Some(8),
            (Version::Four, 25) => Some(0),
            (Version::Three, 5) => Some(8),
            (Version::Three, 6) => Some(16),
            (Version::Three, 7) => Some(12),
            (Version::Three, 8) => Some(24),
            (Version::Three, 9) => Some(16),
            (Version::Three, 10) => Some(16),
            (Version::Three, 11) => Some(24),
            (Version::Three, 12) => Some(36),
            (Version::Three, 13) => Some(48),
            (Version::Three, 14) => Some(16),
            (Version::Three, 16) => Some(0),
            _ => None,
        };
        if let Some(n) = fixed {
            self.take(n)?;
            return Ok(());
        }
        let g4 = self.v == Version::Four;
        let node_path = if g4 { 22 } else { 15 };
        let object = if g4 { 24 } else { 17 };
        match ty {
            t if t == node_path => {
                let names = self.u32()?;
                if names & 0x8000_0000 == 0 {
                    // Old format: the path as one string.
                    self.i -= 4;
                    self.string()?;
                    return Ok(());
                }
                let mut sub = self.u32()?;
                let flags = self.u32()?;
                if flags & 2 != 0 {
                    sub += 1;
                }
                for _ in 0..(names & 0x7FFF_FFFF) + sub {
                    self.string()?;
                }
            }
            t if t == object => {
                if wide {
                    self.take(8)?;
                } else {
                    let class = self.string()?;
                    if !class.is_empty() {
                        let n = self.u32()?;
                        for _ in 0..n {
                            self.string()?;
                            self.value("", depth + 1)?;
                        }
                    }
                }
            }
            26 if g4 => {
                self.string()?;
                self.take(8)?;
            }
            _ => self.packed(ty, wide, path)?,
        }
        Ok(())
    }

    fn packed(&mut self, ty: u32, wide: bool, path: &str) -> Result<(), String> {
        let g4 = self.v == Version::Four;
        let real = if wide { 8 } else { 4 };
        // (first packed type id in this version)
        let base = if g4 { 29 } else { 20 };
        let k = ty.checked_sub(base).map(|k| (g4, k));
        let elem = match k {
            Some((_, 0)) => 1,
            Some((_, 1)) => 4,
            Some((true, 2)) => 8,
            Some((true, 3)) => 4,
            Some((true, 4)) => 8,
            Some((true, 5)) | Some((false, 3)) => {
                let n = self.u32()?;
                for _ in 0..n {
                    self.string()?;
                }
                return Ok(());
            }
            Some((false, 2)) => 4,
            Some((true, 6)) | Some((false, 4)) => 2 * real,
            Some((true, 7)) | Some((false, 5)) => 3 * real,
            Some((true, 8)) | Some((false, 6)) => 16,
            Some((true, 9)) => 4 * real,
            _ => return self.err(&format!("unknown type {ty}")),
        };
        // Numbers in packed arrays are listed one by one.
        let number = match k {
            Some((_, 1)) => Some(Style::I32),
            Some((true, 2)) => Some(Style::I64),
            Some((true, 3)) | Some((false, 2)) => Some(Style::F32),
            Some((true, 4)) => Some(Style::F64),
            _ => None,
        };
        let n = self.u32()? as usize;
        let len = n
            .checked_mul(elem)
            .ok_or("Godot variant: array too large")?;
        if self.i + len > self.b.len() {
            return self.err("the data ends early");
        }
        match number {
            Some(style) if !path.is_empty() => {
                for e in 0..n {
                    let start = self.i;
                    let b = self.take(elem)?;
                    let value = match style {
                        Style::I32 => {
                            Scalar::Int(i64::from(i32::from_le_bytes(b.try_into().unwrap())))
                        }
                        Style::I64 => Scalar::Int(i64::from_le_bytes(b.try_into().unwrap())),
                        Style::F32 => {
                            Scalar::Float(f64::from(f32::from_le_bytes(b.try_into().unwrap())))
                        }
                        _ => Scalar::Float(f64::from_le_bytes(b.try_into().unwrap())),
                    };
                    if !matches!(value, Scalar::Float(f) if !f.is_finite()) {
                        self.leaf(&index(path, e), value, start, style);
                    }
                }
            }
            _ => {
                self.take(len)?;
            }
        }
        self.take((4 - len % 4) % 4)?;
        Ok(())
    }
}

fn parse(bytes: &[u8], v: Version, framed: bool) -> Option<Vec<Leaf>> {
    let mut p = Parser {
        b: bytes,
        i: 0,
        v,
        out: Vec::new(),
        frame: None,
    };
    let mut n = 0;
    let mut starts = Vec::new();
    while p.i < bytes.len() {
        starts.push(p.i);
        if framed {
            let at = p.i;
            let len = p.u32().ok()? as usize;
            let end = p.i.checked_add(len)?;
            if end > bytes.len() || len < 4 {
                return None;
            }
            p.frame = Some(at);
            p.value(&format!("[{n}]"), 0).ok()?;
            if p.i != end {
                return None;
            }
        } else {
            p.value(&format!("[{n}]"), 0).ok()?;
        }
        n += 1;
    }
    let mut out = p.out;
    // One value: its paths don't need the [0].
    if n == 1 {
        for l in &mut out {
            l.path = l
                .path
                .strip_prefix("[0].")
                .map(str::to_string)
                .unwrap_or_else(|| l.path.clone());
        }
    }
    (!out.is_empty()).then_some(out)
}

pub fn leaves(bytes: &[u8]) -> Option<Vec<Leaf>> {
    if bytes.len() < 8 {
        return None;
    }
    for framed in [true, false] {
        for v in [Version::Four, Version::Three] {
            if let Some(l) = parse(bytes, v, framed) {
                return Some(l);
            }
        }
    }
    None
}

pub fn encode(style: Style, v: &Scalar) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match (style, v) {
        (Style::Int, Scalar::Int(i)) => match i32::try_from(*i) {
            Ok(small) => {
                out.extend(2u32.to_le_bytes());
                out.extend(small.to_le_bytes());
            }
            Err(_) => {
                out.extend((2 | FLAG_64).to_le_bytes());
                out.extend(i.to_le_bytes());
            }
        },
        (Style::Float, Scalar::Float(_) | Scalar::Int(_)) => {
            let f = match v {
                Scalar::Float(f) => *f,
                Scalar::Int(i) => *i as f64,
                _ => unreachable!(),
            };
            if f64::from(f as f32) == f {
                out.extend(3u32.to_le_bytes());
                out.extend((f as f32).to_le_bytes());
            } else {
                out.extend((3 | FLAG_64).to_le_bytes());
                out.extend(f.to_le_bytes());
            }
        }
        (Style::Bool, Scalar::Bool(b)) => {
            out.extend(1u32.to_le_bytes());
            out.extend(u32::from(*b).to_le_bytes());
        }
        (Style::Text { type_id }, Scalar::Str(s)) => {
            out.extend(type_id.to_le_bytes());
            out.extend((s.len() as u32).to_le_bytes());
            out.extend(s.as_bytes());
            out.extend(std::iter::repeat_n(0, (4 - s.len() % 4) % 4));
        }
        (Style::I32, Scalar::Int(i)) => out.extend(
            i32::try_from(*i)
                .map_err(|_| "the number is too large for this value.")?
                .to_le_bytes(),
        ),
        (Style::I64, Scalar::Int(i)) => out.extend(i.to_le_bytes()),
        (Style::F32, Scalar::Float(f)) => out.extend((*f as f32).to_le_bytes()),
        (Style::F32, Scalar::Int(i)) => out.extend((*i as f32).to_le_bytes()),
        (Style::F64, Scalar::Float(f)) => out.extend(f.to_le_bytes()),
        (Style::F64, Scalar::Int(i)) => out.extend((*i as f64).to_le_bytes()),
        _ => return Err(format!("can't write a {} here.", v.kind())),
    }
    Ok(out)
}
