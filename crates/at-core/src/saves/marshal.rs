//! Ruby's Marshal format (version 4.8), used by RPG Maker XP, VX and VX
//! Ace saves. A save holds several dumps one after another; paths start
//! with the dump's number, like `[7].@gold` (XP) or `[1].party.@gold`
//! (VX Ace).

use super::{Leaf, Scalar, Style as Any, index, join};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Fixnum,
    Bignum,
    Float,
    Text,
    Bool,
}

/// Ruby keeps small integers inline: from -2^30 to 2^30 - 1.
const FIX_MIN: i64 = -(1 << 30);
const FIX_MAX: i64 = (1 << 30) - 1;
const MAX_DEPTH: usize = 400;

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    symbols: Vec<String>,
    out: Vec<Leaf>,
}

/// A value's place, for building paths of hash keys.
enum Key {
    Text(String),
    Int(i64),
    Other,
}

impl Parser<'_> {
    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("Ruby Marshal: {what} at byte {}", self.i))
    }

    fn byte(&mut self) -> Result<u8, String> {
        let b = *self
            .b
            .get(self.i)
            .ok_or("Ruby Marshal: the file ends early")?;
        self.i += 1;
        Ok(b)
    }

    fn int(&mut self) -> Result<i64, String> {
        let c = self.byte()? as i8;
        Ok(match c {
            0 => 0,
            5..=127 => i64::from(c) - 5,
            -128..=-5 => i64::from(c) + 5,
            1..=4 => {
                let mut v: i64 = 0;
                for k in 0..c {
                    v |= i64::from(self.byte()?) << (8 * k);
                }
                v
            }
            _ => {
                let n = -c;
                let mut v: i64 = -1;
                for k in 0..n {
                    v &= !(0xFF << (8 * k));
                    v |= i64::from(self.byte()?) << (8 * k);
                }
                v
            }
        })
    }

    fn bytes(&mut self) -> Result<&[u8], String> {
        let n = self.int()?;
        if n < 0 || self.i + n as usize > self.b.len() {
            return self.err("bad length");
        }
        let s = &self.b[self.i..self.i + n as usize];
        self.i += n as usize;
        Ok(s)
    }

    fn symbol(&mut self) -> Result<String, String> {
        match self.byte()? {
            b':' => {
                let s = String::from_utf8_lossy(self.bytes()?).into_owned();
                self.symbols.push(s.clone());
                Ok(s)
            }
            b';' => {
                let n = self.int()?;
                self.symbols
                    .get(n as usize)
                    .cloned()
                    .ok_or_else(|| "Ruby Marshal: bad symbol link".into())
            }
            b'I' => {
                let s = self.symbol()?;
                self.ivars("", 0)?;
                Ok(s)
            }
            _ => {
                self.i -= 1;
                self.err("expected a symbol")
            }
        }
    }

    fn ivars(&mut self, path: &str, depth: usize) -> Result<(), String> {
        let n = self.int()?;
        for _ in 0..n {
            let name = self.symbol()?;
            // String encodings (`E`, `encoding`) aren't values of the game.
            let p = if path.is_empty() || name == "E" || name == "encoding" {
                String::new()
            } else {
                join(path, &name)
            };
            self.value(&p, depth + 1)?;
        }
        Ok(())
    }

    fn leaf(&mut self, path: &str, value: Scalar, start: usize, style: Style) {
        if !path.is_empty() {
            self.out.push(Leaf {
                path: path.to_string(),
                value,
                span: start..self.i,
                style: Any::Marshal(style),
                lengths: Vec::new(),
            });
        }
    }

    /// Reads a value; an empty `path` reads without listing.
    fn value(&mut self, path: &str, depth: usize) -> Result<Key, String> {
        if depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        let start = self.i;
        let t = self.byte()?;
        Ok(match t {
            b'0' => Key::Other,
            b'T' | b'F' => {
                self.leaf(path, Scalar::Bool(t == b'T'), start, Style::Bool);
                Key::Other
            }
            b'i' => {
                let v = self.int()?;
                self.leaf(path, Scalar::Int(v), start, Style::Fixnum);
                Key::Int(v)
            }
            b'l' => {
                let sign = self.byte()?;
                let n = self.int()?;
                if n < 0 || self.i + 2 * n as usize > self.b.len() {
                    return self.err("bad number length");
                }
                let mag = &self.b[self.i..self.i + 2 * n as usize];
                self.i += 2 * n as usize;
                let mut v: i128 = 0;
                for (k, &d) in mag.iter().enumerate().take(16) {
                    v |= i128::from(d) << (8 * k);
                }
                if sign == b'-' {
                    v = -v;
                }
                if let Ok(v) = i64::try_from(v)
                    && mag.len() <= 8
                {
                    self.leaf(path, Scalar::Int(v), start, Style::Bignum);
                }
                Key::Other
            }
            b'f' => {
                let s = String::from_utf8_lossy(self.bytes()?).into_owned();
                let v = match s.as_str() {
                    "inf" => f64::INFINITY,
                    "-inf" => f64::NEG_INFINITY,
                    "nan" => f64::NAN,
                    // Old Rubies put mantissa bytes after a NUL.
                    _ => s
                        .split('\0')
                        .next()
                        .unwrap_or_default()
                        .parse()
                        .unwrap_or(f64::NAN),
                };
                if v.is_finite() {
                    self.leaf(path, Scalar::Float(v), start, Style::Float);
                }
                Key::Other
            }
            b'"' => {
                let raw = self.bytes()?.to_vec();
                match String::from_utf8(raw) {
                    Ok(s) => {
                        self.leaf(path, Scalar::Str(s.clone()), start, Style::Text);
                        Key::Text(s)
                    }
                    Err(_) => Key::Other,
                }
            }
            b':' | b';' => {
                self.i -= 1;
                Key::Text(self.symbol()?)
            }
            b'@' => {
                self.int()?;
                Key::Other
            }
            b'I' => {
                let k = self.value(path, depth + 1)?;
                self.ivars("", depth)?;
                k
            }
            b'[' => {
                let n = self.int()?;
                for k in 0..n.max(0) as usize {
                    let p = if path.is_empty() {
                        String::new()
                    } else {
                        index(path, k)
                    };
                    self.value(&p, depth + 1)?;
                }
                Key::Other
            }
            b'{' | b'}' => {
                let n = self.int()?;
                for k in 0..n.max(0) as usize {
                    // Read the key first to name the value; its own
                    // leaves aren't listed.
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
                if t == b'}' {
                    self.value("", depth + 1)?;
                }
                Key::Other
            }
            b'o' => {
                self.symbol()?;
                self.ivars(path, depth)?;
                Key::Other
            }
            b'S' => {
                self.symbol()?;
                let n = self.int()?;
                for _ in 0..n {
                    let name = self.symbol()?;
                    let p = if path.is_empty() {
                        String::new()
                    } else {
                        join(path, &name)
                    };
                    self.value(&p, depth + 1)?;
                }
                Key::Other
            }
            b'u' => {
                self.symbol()?;
                self.bytes()?;
                Key::Other
            }
            b'U' | b'e' | b'C' | b'd' => {
                self.symbol()?;
                self.value(path, depth + 1)?;
                Key::Other
            }
            b'/' => {
                self.bytes()?;
                self.byte()?;
                Key::Other
            }
            b'c' | b'm' | b'M' => {
                self.bytes()?;
                Key::Other
            }
            _ => {
                self.i -= 1;
                return self.err(&format!("unknown type {t:#04x}"));
            }
        })
    }
}

pub fn leaves(bytes: &[u8]) -> Result<Vec<Leaf>, String> {
    let mut p = Parser {
        b: bytes,
        i: 0,
        symbols: Vec::new(),
        out: Vec::new(),
    };
    let mut n = 0;
    while p.i < bytes.len() {
        if !bytes[p.i..].starts_with(&[4, 8]) {
            return p.err("expected a new dump (04 08)");
        }
        p.i += 2;
        p.symbols.clear();
        p.value(&format!("[{n}]"), 0)?;
        n += 1;
    }
    Ok(p.out)
}

fn int(v: i64) -> Vec<u8> {
    match v {
        0 => vec![0],
        1..=122 => vec![(v + 5) as u8],
        -123..=-1 => vec![(v - 5) as u8],
        _ => {
            let le = v.to_le_bytes();
            let mut n = 8;
            if v > 0 {
                while n > 1 && le[n - 1] == 0 {
                    n -= 1;
                }
                let mut out = vec![n as u8];
                out.extend_from_slice(&le[..n]);
                out
            } else {
                while n > 1 && le[n - 1] == 0xFF {
                    n -= 1;
                }
                let mut out = vec![(-(n as i8)) as u8];
                out.extend_from_slice(&le[..n]);
                out
            }
        }
    }
}

pub fn encode(style: Style, v: &Scalar) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    match (style, v) {
        (Style::Fixnum, Scalar::Int(i)) => {
            if !(FIX_MIN..=FIX_MAX).contains(i) {
                return Err(format!(
                    "this value holds numbers from {FIX_MIN} to {FIX_MAX}."
                ));
            }
            out.push(b'i');
            out.extend(int(*i));
        }
        (Style::Bignum, Scalar::Int(i)) => {
            out.push(b'l');
            out.push(if *i < 0 { b'-' } else { b'+' });
            let mut mag = i.unsigned_abs().to_le_bytes().to_vec();
            while mag.len() > 2 && mag[mag.len() - 1] == 0 && mag[mag.len() - 2] == 0 {
                mag.truncate(mag.len() - 2);
            }
            out.extend(int(mag.len() as i64 / 2));
            out.extend(mag);
        }
        (Style::Float, Scalar::Float(_) | Scalar::Int(_)) => {
            let f = match v {
                Scalar::Float(f) => *f,
                Scalar::Int(i) => *i as f64,
                _ => unreachable!(),
            };
            if !f.is_finite() {
                return Err("can't write infinity or NaN.".into());
            }
            let s = format!("{f}");
            out.push(b'f');
            out.extend(int(s.len() as i64));
            out.extend(s.into_bytes());
        }
        (Style::Text, Scalar::Str(s)) => {
            out.push(b'"');
            out.extend(int(s.len() as i64));
            out.extend(s.as_bytes());
        }
        (Style::Bool, Scalar::Bool(b)) => out.push(if *b { b'T' } else { b'F' }),
        _ => return Err(format!("can't write a {} here.", v.kind())),
    }
    Ok(out)
}
