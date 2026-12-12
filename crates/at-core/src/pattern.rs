//! Byte patterns with wildcards ("48 8B ?? 05"), for finding code that
//! survives game updates.

use serde::Serialize;

use crate::memory::{MemorySource, Module, Region, describe_address};

const CHUNK: u64 = 16 * 1024 * 1024;
/// Most matches a pattern scan returns.
pub const MAX_MATCHES: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern {
    /// `None` is a wildcard byte.
    bytes: Vec<Option<u8>>,
}

impl Pattern {
    /// Parse space-separated hex bytes; `?` or `??` is any byte.
    pub fn parse(text: &str) -> Result<Pattern, String> {
        let bytes = text
            .split_whitespace()
            .map(|t| match t {
                "?" | "??" => Ok(None),
                _ => u8::from_str_radix(t, 16)
                    .map(Some)
                    .map_err(|_| format!("'{t}' is not a hex byte or ??.")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        if bytes.is_empty() {
            return Err("Enter a pattern, like 48 8B 05 ?? ?? ?? ??.".into());
        }
        if bytes.iter().all(Option::is_none) {
            return Err("A pattern needs at least one byte that isn't ??.".into());
        }
        Ok(Pattern { bytes })
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// The pattern's bytes; `None` is a wildcard.
    pub fn bytes(&self) -> &[Option<u8>] {
        &self.bytes
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Offsets in `hay` where the pattern matches.
    pub fn find_all<'a>(&'a self, hay: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
        let (anchor_at, anchor) = self
            .bytes
            .iter()
            .enumerate()
            .find_map(|(i, b)| b.map(|b| (i, b)))
            .expect("parse guarantees a fixed byte");
        let len = self.bytes.len();
        memchr::memchr_iter(anchor, hay).filter_map(move |pos| {
            let start = pos.checked_sub(anchor_at)?;
            let window = hay.get(start..start + len)?;
            self.bytes
                .iter()
                .zip(window)
                .all(|(p, b)| p.is_none_or(|p| p == *b))
                .then_some(start)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatternMatch {
    pub address: u64,
    /// "game.exe+0x1A2B", or the plain address outside modules.
    pub location: String,
}

/// Where to search.
#[derive(Debug, Clone)]
pub enum Scope<'a> {
    /// Executable memory anywhere in the process.
    Code,
    /// One module's image.
    Module(&'a Module),
    /// Every readable region.
    All,
}

/// Search the process for `pattern`. Returns at most [`MAX_MATCHES`].
pub fn scan(
    mem: &dyn MemorySource,
    pattern: &Pattern,
    scope: Scope<'_>,
    modules: &[Module],
) -> Result<Vec<PatternMatch>, String> {
    let regions: Vec<Region> = mem
        .regions()?
        .into_iter()
        .filter(|r| match &scope {
            Scope::Code => r.executable,
            Scope::Module(m) => r.base < m.base + m.size && r.end() > m.base,
            Scope::All => true,
        })
        .collect();
    let overlap = pattern.len() as u64 - 1;
    let mut out = Vec::new();
    for r in regions {
        let (lo, hi) = match &scope {
            Scope::Module(m) => (r.base.max(m.base), r.end().min(m.base + m.size)),
            _ => (r.base, r.end()),
        };
        let mut start = lo;
        while start < hi {
            let len = (CHUNK + overlap).min(hi - start);
            let mut buf = vec![0u8; len as usize];
            if mem.read(start, &mut buf).is_ok() {
                for off in pattern.find_all(&buf) {
                    // Matches inside the overlap are found again by the next piece.
                    if start + len < hi && off as u64 >= CHUNK {
                        continue;
                    }
                    let address = start + off as u64;
                    out.push(PatternMatch {
                        address,
                        location: describe_address(modules, address),
                    });
                    if out.len() >= MAX_MATCHES {
                        return Ok(out);
                    }
                }
            }
            start += CHUNK;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    #[test]
    fn parses_and_matches_with_wildcards() {
        let p = Pattern::parse("8B ?? 05").unwrap();
        let hay = [0x8B, 0x01, 0x05, 0x8B, 0x02, 0x06, 0x00, 0x8B, 0xFF, 0x05];
        assert_eq!(p.find_all(&hay).collect::<Vec<_>>(), vec![0, 7]);
        let lead = Pattern::parse("? 01 05").unwrap();
        assert_eq!(lead.find_all(&hay).collect::<Vec<_>>(), vec![0]);
        assert!(Pattern::parse("?? ??").is_err());
        assert!(Pattern::parse("8G").is_err());
    }

    #[test]
    fn scans_code_and_names_module_offsets() {
        let mem = FakeMemory::new();
        let mut code = vec![0x90u8; 0x100];
        code[0x30..0x34].copy_from_slice(&[0x29, 0xC8, 0x89, 0x01]);
        mem.add_region(0x1_4000_1000, code, false, true);
        let mut data = vec![0u8; 0x100];
        data[0x10..0x14].copy_from_slice(&[0x29, 0xC8, 0x89, 0x01]);
        mem.add_region(0x2000_0000, data, true, false);
        let modules = vec![Module {
            name: "game.exe".into(),
            base: 0x1_4000_0000,
            size: 0x2000,
            path: String::new(),
        }];
        let p = Pattern::parse("29 C8 89 ??").unwrap();
        let hits = scan(&mem, &p, Scope::Code, &modules).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].location, "game.exe+0x1030");
        assert_eq!(scan(&mem, &p, Scope::All, &modules).unwrap().len(), 2);
        assert_eq!(
            scan(&mem, &p, Scope::Module(&modules[0]), &modules)
                .unwrap()
                .len(),
            1
        );
    }
}
