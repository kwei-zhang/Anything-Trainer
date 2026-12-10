//! JSON, read with each scalar's position so edits keep the rest of the
//! text exactly as it was.

use super::{Leaf, Scalar, Style as Any, index, join};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    Integer,
    /// A number written with a fraction or exponent.
    Fraction,
    Text,
    Bool,
    Null,
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
    out: Vec<Leaf>,
}

const MAX_DEPTH: usize = 256;

impl Parser<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("JSON: {what} at byte {}", self.i))
    }

    fn leaf(&mut self, path: &str, value: Scalar, start: usize, style: Style) {
        self.out.push(Leaf {
            path: path.to_string(),
            value,
            span: start..self.i,
            style: Any::Json(style),
            lengths: Vec::new(),
        });
    }

    fn value(&mut self, path: &str, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        self.ws();
        let start = self.i;
        match self.b.get(self.i) {
            Some(b'{') => {
                self.i += 1;
                self.ws();
                if self.b.get(self.i) == Some(&b'}') {
                    self.i += 1;
                    return Ok(());
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.ws();
                    if self.b.get(self.i) != Some(&b':') {
                        return self.err("expected ':'");
                    }
                    self.i += 1;
                    self.value(&join(path, &key), depth + 1)?;
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b'}') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return self.err("expected ',' or '}'"),
                    }
                }
            }
            Some(b'[') => {
                self.i += 1;
                self.ws();
                if self.b.get(self.i) == Some(&b']') {
                    self.i += 1;
                    return Ok(());
                }
                let mut n = 0;
                loop {
                    self.value(&index(path, n), depth + 1)?;
                    n += 1;
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b',') => self.i += 1,
                        Some(b']') => {
                            self.i += 1;
                            return Ok(());
                        }
                        _ => return self.err("expected ',' or ']'"),
                    }
                }
            }
            Some(b'"') => {
                let s = self.string()?;
                self.leaf(path, Scalar::Str(s), start, Style::Text);
                Ok(())
            }
            Some(b't') | Some(b'f') | Some(b'n') => {
                for (word, value, style) in [
                    ("true", Scalar::Bool(true), Style::Bool),
                    ("false", Scalar::Bool(false), Style::Bool),
                    ("null", Scalar::Null, Style::Null),
                ] {
                    if self.b[self.i..].starts_with(word.as_bytes()) {
                        self.i += word.len();
                        self.leaf(path, value, start, style);
                        return Ok(());
                    }
                }
                self.err("unknown word")
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                while self.i < self.b.len()
                    && matches!(
                        self.b[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                let text = std::str::from_utf8(&self.b[start..self.i]).unwrap();
                let fraction = text.contains(['.', 'e', 'E']);
                let value = match text.parse::<i64>() {
                    Ok(i) if !fraction => Scalar::Int(i),
                    _ => match text.parse::<f64>() {
                        Ok(f) => Scalar::Float(f),
                        Err(_) => return self.err("bad number"),
                    },
                };
                let style = if fraction {
                    Style::Fraction
                } else {
                    Style::Integer
                };
                self.leaf(path, value, start, style);
                Ok(())
            }
            _ => self.err("unexpected character"),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        if self.b.get(self.i) != Some(&b'"') {
            return self.err("expected a string");
        }
        let start = self.i;
        self.i += 1;
        while self.i < self.b.len() {
            match self.b[self.i] {
                b'\\' => self.i += 2,
                b'"' => {
                    self.i += 1;
                    let raw = std::str::from_utf8(&self.b[start..self.i])
                        .map_err(|_| "JSON: a string isn't UTF-8".to_string())?;
                    return serde_json::from_str(raw).map_err(|e| format!("JSON: {e}"));
                }
                _ => self.i += 1,
            }
        }
        self.err("unterminated string")
    }
}

pub fn leaves(bytes: &[u8]) -> Result<Vec<Leaf>, String> {
    let mut p = Parser {
        b: bytes,
        i: 0,
        out: Vec::new(),
    };
    if p.b.starts_with("\u{feff}".as_bytes()) {
        p.i = 3;
    }
    p.value("", 0)?;
    p.ws();
    if p.i != p.b.len() {
        return p.err("extra text after the end");
    }
    Ok(p.out)
}

pub fn encode(style: Style, v: &Scalar) -> Result<Vec<u8>, String> {
    Ok(match (style, v) {
        (_, Scalar::Str(s)) if style == Style::Text => serde_json::to_string(s).unwrap(),
        (Style::Integer | Style::Fraction, Scalar::Int(i)) => {
            if style == Style::Fraction {
                format!("{i}.0")
            } else {
                i.to_string()
            }
        }
        (Style::Integer | Style::Fraction, Scalar::Float(f)) => {
            if !f.is_finite() {
                return Err("JSON can't hold infinity or NaN.".into());
            }
            if style == Style::Fraction {
                format!("{f:?}")
            } else {
                format!("{f}")
            }
        }
        (Style::Bool, Scalar::Bool(b)) => b.to_string(),
        _ => return Err(format!("can't write a {} here.", v.kind())),
    }
    .into_bytes())
}
