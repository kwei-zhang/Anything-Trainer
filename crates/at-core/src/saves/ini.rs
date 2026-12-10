//! INI and `key = value` text: GameMaker's ini files, Godot's ConfigFile
//! and text resources, and many hand-written formats. Paths are
//! `section.key`, or `key` before any section.

use super::{Leaf, Scalar, Style as Any, join};

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    /// Written in double quotes.
    quoted: bool,
    /// Digits after the point when the number was written with them
    /// ("100.000000" keeps six).
    decimals: Option<usize>,
}

fn scalar(raw: &str) -> Scalar {
    match raw {
        "true" | "True" | "TRUE" => return Scalar::Bool(true),
        "false" | "False" | "FALSE" => return Scalar::Bool(false),
        _ => {}
    }
    if let Ok(i) = raw.parse::<i64>() {
        return Scalar::Int(i);
    }
    if raw.contains(['.', 'e', 'E'])
        && let Ok(f) = raw.parse::<f64>()
        && f.is_finite()
    {
        return Scalar::Float(f);
    }
    Scalar::Str(raw.to_string())
}

/// The leaves of `text`, or None when it doesn't look like key = value
/// lines.
pub fn leaves(text: &str) -> Option<Vec<Leaf>> {
    let mut out = Vec::new();
    let mut section = String::new();
    let mut offset = 0;
    let mut other = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let body = line.trim_end_matches(['\r', '\n']);
        let t = body.trim();
        if t.is_empty() || t.starts_with([';', '#']) {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            // Godot text resources: [gd_resource ...] / [resource].
            section = t[1..t.len() - 1]
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();
            continue;
        }
        let Some(eq) = body.find('=') else {
            other += 1;
            continue;
        };
        let key = body[..eq].trim();
        if key.is_empty() || key.contains(char::is_whitespace) && !key.contains('/') {
            other += 1;
            continue;
        }
        let after = &body[eq + 1..];
        let lead = after.len() - after.trim_start().len();
        let raw = after.trim();
        let vstart = start + eq + 1 + lead;
        let (value, quoted, len) = if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
            let inner = &raw[1..raw.len() - 1];
            let v = match scalar(inner) {
                // Quoted numbers stay text, kept as numbers when edited.
                Scalar::Int(_) | Scalar::Float(_) => Scalar::Str(inner.to_string()),
                other => other,
            };
            (v, true, raw.len())
        } else {
            (scalar(raw), false, raw.len())
        };
        let shown = if quoted { &raw[1..raw.len() - 1] } else { raw };
        let decimals = shown
            .split_once('.')
            .filter(|(a, b)| {
                a.trim_start_matches('-')
                    .bytes()
                    .all(|c| c.is_ascii_digit())
                    && b.bytes().all(|c| c.is_ascii_digit())
            })
            .map(|(_, b)| b.len());
        out.push(Leaf {
            path: join(&section, key),
            value,
            span: vstart..vstart + len,
            style: Any::Ini(Style { quoted, decimals }),
            lengths: Vec::new(),
        });
    }
    (!out.is_empty() && other <= out.len()).then_some(out)
}

pub fn encode(style: &Style, v: &Scalar) -> Result<Vec<u8>, String> {
    let number = |f: f64| match style.decimals {
        Some(d) => format!("{f:.d$}"),
        None => format!("{f}"),
    };
    let text = match v {
        Scalar::Str(s) => {
            // Keep a number's look: "100.000000" stays six decimals.
            match (s.parse::<f64>(), style.decimals) {
                (Ok(f), Some(_)) => number(f),
                _ => s.clone(),
            }
        }
        Scalar::Int(i) => match style.decimals {
            Some(_) => number(*i as f64),
            None => i.to_string(),
        },
        Scalar::Float(f) => number(*f),
        Scalar::Bool(b) => b.to_string(),
        Scalar::Null => return Err("can't write null here.".into()),
    };
    if text.contains(['\n', '\r']) || (style.quoted && text.contains('"')) {
        return Err("the value can't contain line breaks or quotes.".into());
    }
    Ok(if style.quoted {
        format!("\"{text}\"")
    } else {
        text
    }
    .into_bytes())
}
