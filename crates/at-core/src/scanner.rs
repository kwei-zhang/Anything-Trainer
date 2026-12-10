//! Value scanning: a first scan over memory, then next scans that narrow
//! the results as the value changes in the game.

use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::memory::{MemorySource, Region};
use crate::value::{Value, ValueType, float_tolerance};

/// Memory is read in pieces of this size. Values that straddle two pieces
/// of one region are missed, which matters only for unaligned scans.
const CHUNK: u64 = 32 * 1024 * 1024;
/// Most results a scan keeps. Past this, the scan asks for a narrower value.
pub const MAX_HITS: usize = 20_000_000;
/// Most memory an "unknown initial value" scan copies.
pub const MAX_SNAPSHOT: u64 = 1024 * 1024 * 1024;
/// Hits closer than this are read with one call in a next scan.
const MAX_SPAN: u64 = 64 * 1024;

/// What to look for. Text values are parsed for the scan's value type.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Condition {
    Exact {
        value: String,
    },
    Between {
        min: String,
        max: String,
    },
    /// First scan only: remember everything and compare later.
    Unknown,
    Increased,
    Decreased,
    Changed,
    Unchanged,
    IncreasedBy {
        value: String,
    },
    DecreasedBy {
        value: String,
    },
}

/// How a script engine keeps numbers in memory. A value is a match only
/// when the engine's type tag next to it says it is a number, which cuts
/// results down a lot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    /// Just the value.
    #[default]
    Plain,
    /// Godot 3 and 4 `Variant`: a 4-byte type (2 int, 3 float), 4 bytes
    /// of padding, then a 64-bit int or double.
    GodotVariant,
    /// GameMaker `RValue`: a double, 4 bytes of flags, then a 4-byte kind
    /// that is 0 for numbers.
    GameMakerReal,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Plain => "plain",
            Encoding::GodotVariant => "Godot Variant",
            Encoding::GameMakerReal => "GameMaker number",
        }
    }

    /// The value types this encoding holds.
    pub fn check_type(self, ty: ValueType) -> Result<(), String> {
        match self {
            Encoding::Plain => Ok(()),
            Encoding::GodotVariant if matches!(ty, ValueType::I64 | ValueType::F64) => Ok(()),
            Encoding::GodotVariant => Err(
                "Godot keeps numbers as 64-bit: use i64 for whole numbers and f64 for decimals."
                    .into(),
            ),
            Encoding::GameMakerReal if ty == ValueType::F64 => Ok(()),
            Encoding::GameMakerReal => {
                Err("GameMaker keeps numbers as doubles: use the f64 type.".into())
            }
        }
    }

    /// Whether the engine's tag around `buf[off..]` marks a number of
    /// type `ty`.
    #[inline]
    pub fn tagged(self, ty: ValueType, buf: &[u8], off: usize) -> bool {
        let u32_at = |o: usize| {
            buf.get(o..o + 4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        };
        match self {
            Encoding::Plain => true,
            Encoding::GodotVariant => {
                let want = if ty.is_float() { 3 } else { 2 };
                off >= 8 && u32_at(off - 8) == Some(want)
            }
            Encoding::GameMakerReal => u32_at(off + 12).is_some_and(|k| k & 0x00FF_FFFF == 0),
        }
    }

    /// Where to read the tag of the value at `addr`, and how many bytes.
    pub fn tag_span(self, addr: u64) -> Option<(u64, usize)> {
        match self {
            Encoding::Plain => None,
            Encoding::GodotVariant => Some((addr.checked_sub(8)?, 16)),
            Encoding::GameMakerReal => Some((addr, 16)),
        }
    }

    /// Whether the value at `addr` still carries the engine's number tag.
    pub fn still_tagged(self, mem: &dyn MemorySource, ty: ValueType, addr: u64) -> bool {
        let Some((at, len)) = self.tag_span(addr) else {
            return true;
        };
        let mut buf = vec![0u8; len];
        mem.read(at, &mut buf).is_ok() && self.tagged(ty, &buf, (addr - at) as usize)
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions {
    pub value_type: ValueType,
    /// How the engine keeps the value. Default plain.
    #[serde(default)]
    pub encoding: Encoding,
    /// Byte alignment of candidate addresses. Defaults to the type's.
    #[serde(default)]
    pub alignment: Option<usize>,
    /// Scan only writable memory (where game state lives). Default true.
    #[serde(default = "yes")]
    pub writable_only: bool,
}

fn yes() -> bool {
    true
}

impl ScanOptions {
    pub fn new(value_type: ValueType) -> Self {
        ScanOptions {
            value_type,
            encoding: Encoding::Plain,
            alignment: None,
            writable_only: true,
        }
    }

    fn align(&self) -> usize {
        self.alignment
            .filter(|a| *a > 0)
            .unwrap_or(self.value_type.default_alignment())
    }
}

#[derive(Debug, Clone, Copy)]
enum Matcher {
    Exact(Value, f64),
    Between(Value, Value),
    Increased,
    Decreased,
    Changed,
    Unchanged,
    IncreasedBy(Value, f64),
    DecreasedBy(Value, f64),
}

impl Matcher {
    fn compile(ty: ValueType, c: &Condition) -> Result<Option<Matcher>, String> {
        let tol = |t: &str| {
            if ty.is_float() {
                float_tolerance(t)
            } else {
                0.0
            }
        };
        Ok(Some(match c {
            Condition::Unknown => return Ok(None),
            Condition::Exact { value } => Matcher::Exact(ty.parse(value)?, tol(value)),
            Condition::Between { min, max } => {
                let (lo, hi) = (ty.parse(min)?, ty.parse(max)?);
                if lo > hi {
                    return Err("The first value must not be larger than the second.".into());
                }
                Matcher::Between(lo, hi)
            }
            Condition::Increased => Matcher::Increased,
            Condition::Decreased => Matcher::Decreased,
            Condition::Changed => Matcher::Changed,
            Condition::Unchanged => Matcher::Unchanged,
            // Deltas are parsed as plain numbers: they may exceed the type's range sign-wise.
            Condition::IncreasedBy { value } => Matcher::IncreasedBy(delta(ty, value)?, tol(value)),
            Condition::DecreasedBy { value } => Matcher::DecreasedBy(delta(ty, value)?, tol(value)),
        }))
    }

    fn needs_previous(self) -> bool {
        !matches!(self, Matcher::Exact(..) | Matcher::Between(..))
    }

    #[inline]
    fn matches(self, ty: ValueType, cur: &[u8], prev: Option<&[u8]>) -> bool {
        let size = ty.size();
        match self {
            Matcher::Changed => return prev.is_some_and(|p| p[..size] != cur[..size]),
            Matcher::Unchanged => return prev.is_some_and(|p| p[..size] == cur[..size]),
            _ => {}
        }
        let c = ty.decode(cur);
        match self {
            Matcher::Exact(v, tol) => close(c, v, tol),
            Matcher::Between(lo, hi) => c >= lo && c <= hi,
            Matcher::Increased => prev.is_some_and(|p| c > ty.decode(p)),
            Matcher::Decreased => prev.is_some_and(|p| c < ty.decode(p)),
            Matcher::IncreasedBy(d, tol) => {
                prev.is_some_and(|p| close(sub(c, ty.decode(p)), d, tol))
            }
            Matcher::DecreasedBy(d, tol) => {
                prev.is_some_and(|p| close(sub(ty.decode(p), c), d, tol))
            }
            Matcher::Changed | Matcher::Unchanged => unreachable!(),
        }
    }
}

fn delta(ty: ValueType, text: &str) -> Result<Value, String> {
    let v = if ty.is_float() {
        ValueType::F64
    } else {
        ValueType::I64
    }
    .parse(text)?;
    Ok(v)
}

#[inline]
fn sub(a: Value, b: Value) -> Value {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Value::Int(x - y),
        _ => Value::Float(a.as_f64() - b.as_f64()),
    }
}

#[inline]
fn close(a: Value, b: Value, tol: f64) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        _ => {
            let d = (a.as_f64() - b.as_f64()).abs();
            d.is_finite() && d < tol + f64::EPSILON * b.as_f64().abs()
        }
    }
}

#[derive(Debug)]
enum Stage {
    /// Copies of memory, for an "unknown initial value" first scan.
    Snapshot(Vec<(u64, Vec<u8>)>),
    /// Matching addresses and the value each had at the last scan.
    Hits { addrs: Vec<u64>, values: Vec<u8> },
}

/// One result: an address and its value at the last scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub addr: u64,
    pub previous: Vec<u8>,
}

/// A scan in progress.
#[derive(Debug)]
pub struct Scan {
    options: ScanOptions,
    stage: Stage,
    scans: u32,
}

/// Split regions into readable pieces. Regions start on page boundaries,
/// and `CHUNK` is a multiple of every alignment, so pieces keep alignment.
fn chunks(regions: &[Region], writable_only: bool) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for r in regions.iter().filter(|r| r.writable || !writable_only) {
        let mut start = r.base;
        while start < r.end() {
            let len = CHUNK.min(r.end() - start);
            out.push((start, len));
            start += len;
        }
    }
    out
}

fn too_many() -> String {
    format!(
        "More than {MAX_HITS} results. Scan for a more specific value, or use a different value type."
    )
}

impl Scan {
    /// Run a first scan over the process.
    pub fn first(
        mem: &dyn MemorySource,
        options: ScanOptions,
        condition: &Condition,
    ) -> Result<Scan, String> {
        let ty = options.value_type;
        let size = ty.size();
        let align = options.align();
        let enc = options.encoding;
        enc.check_type(ty)?;
        let matcher = Matcher::compile(ty, condition)?;
        if matcher.is_some_and(Matcher::needs_previous) {
            return Err(
                "A first scan needs a value. Use “Unknown initial value” if you don't know it."
                    .into(),
            );
        }
        let regions = mem.regions()?;
        let pieces = chunks(&regions, options.writable_only);

        let Some(matcher) = matcher else {
            let total: u64 = pieces.iter().map(|(_, len)| len).sum();
            if total > MAX_SNAPSHOT {
                return Err(format!(
                    "The game uses {} MB of writable memory, more than the {} MB an unknown-value scan can copy. Scan for an exact value instead.",
                    total / (1024 * 1024),
                    MAX_SNAPSHOT / (1024 * 1024)
                ));
            }
            let snapshot: Vec<(u64, Vec<u8>)> = pieces
                .par_iter()
                .filter_map(|&(base, len)| {
                    let mut buf = vec![0u8; len as usize];
                    mem.read(base, &mut buf).ok().map(|_| (base, buf))
                })
                .collect();
            return Ok(Scan {
                options,
                stage: Stage::Snapshot(snapshot),
                scans: 1,
            });
        };

        // Exact integer values can be found with a fast byte search.
        let needle = match matcher {
            Matcher::Exact(v @ Value::Int(_), _) => Some(ty.encode(v)),
            _ => None,
        };
        let found = AtomicUsize::new(0);
        let parts: Vec<Option<(Vec<u64>, Vec<u8>)>> = pieces
            .par_iter()
            .map(|&(base, len)| {
                if found.load(Ordering::Relaxed) > MAX_HITS {
                    return None;
                }
                let mut buf = vec![0u8; len as usize];
                if mem.read(base, &mut buf).is_err() {
                    return Some((Vec::new(), Vec::new()));
                }
                let mut addrs = Vec::new();
                let mut values = Vec::new();
                let mut take = |off: usize| {
                    addrs.push(base + off as u64);
                    values.extend_from_slice(&buf[off..off + size]);
                };
                if let Some(needle) = &needle {
                    for off in memchr::memmem::find_iter(&buf, needle) {
                        if off % align == 0 && enc.tagged(ty, &buf, off) {
                            take(off);
                        }
                    }
                } else {
                    let mut off = 0;
                    while off + size <= buf.len() {
                        if matcher.matches(ty, &buf[off..], None) && enc.tagged(ty, &buf, off) {
                            take(off);
                        }
                        off += align;
                    }
                }
                found.fetch_add(addrs.len(), Ordering::Relaxed);
                Some((addrs, values))
            })
            .collect();
        if found.load(Ordering::Relaxed) > MAX_HITS || parts.iter().any(Option::is_none) {
            return Err(too_many());
        }
        let (addrs, values) = concat(parts.into_iter().flatten());
        Ok(Scan {
            options,
            stage: Stage::Hits { addrs, values },
            scans: 1,
        })
    }

    /// Narrow the results to those that now meet `condition`.
    pub fn next(&mut self, mem: &dyn MemorySource, condition: &Condition) -> Result<(), String> {
        let ty = self.options.value_type;
        let size = ty.size();
        let align = self.options.align();
        let enc = self.options.encoding;
        let matcher = Matcher::compile(ty, condition)?.ok_or(
            "“Unknown initial value” works only as the first scan. Start a new scan to use it.",
        )?;

        let (addrs, values) = match &self.stage {
            Stage::Snapshot(chunks) => {
                let found = AtomicUsize::new(0);
                let parts: Vec<Option<(Vec<u64>, Vec<u8>)>> = chunks
                    .par_iter()
                    .map(|(base, old)| {
                        if found.load(Ordering::Relaxed) > MAX_HITS {
                            return None;
                        }
                        let mut cur = vec![0u8; old.len()];
                        if mem.read(*base, &mut cur).is_err() {
                            return Some((Vec::new(), Vec::new()));
                        }
                        let mut addrs = Vec::new();
                        let mut values = Vec::new();
                        let mut off = 0;
                        while off + size <= cur.len() {
                            if matcher.matches(ty, &cur[off..], Some(&old[off..]))
                                && enc.tagged(ty, &cur, off)
                            {
                                addrs.push(base + off as u64);
                                values.extend_from_slice(&cur[off..off + size]);
                            }
                            off += align;
                        }
                        found.fetch_add(addrs.len(), Ordering::Relaxed);
                        Some((addrs, values))
                    })
                    .collect();
                if found.load(Ordering::Relaxed) > MAX_HITS || parts.iter().any(Option::is_none) {
                    return Err(too_many());
                }
                concat(parts.into_iter().flatten())
            }
            Stage::Hits { addrs, values } => {
                let groups = group(addrs, size as u64);
                let parts: Vec<(Vec<u64>, Vec<u8>)> = groups
                    .par_iter()
                    .map(|&(i, j)| {
                        let start = addrs[i];
                        let span = (addrs[j - 1] + size as u64 - start) as usize;
                        let mut buf = vec![0u8; span];
                        let whole = mem.read(start, &mut buf).is_ok();
                        let mut out_a = Vec::new();
                        let mut out_v = Vec::new();
                        for k in i..j {
                            let off = (addrs[k] - start) as usize;
                            let cur = if whole {
                                &buf[off..off + size]
                            } else {
                                // Part of the span is gone; read this value alone.
                                if mem.read(addrs[k], &mut buf[off..off + size]).is_err() {
                                    continue;
                                }
                                &buf[off..off + size]
                            };
                            let prev = &values[k * size..(k + 1) * size];
                            if matcher.matches(ty, cur, Some(prev)) {
                                out_a.push(addrs[k]);
                                out_v.extend_from_slice(cur);
                            }
                        }
                        (out_a, out_v)
                    })
                    .collect();
                concat(parts.into_iter())
            }
        };
        self.stage = Stage::Hits { addrs, values };
        self.scans += 1;
        Ok(())
    }

    pub fn options(&self) -> ScanOptions {
        self.options
    }

    pub fn value_type(&self) -> ValueType {
        self.options.value_type
    }

    /// How many scans have run (1 after the first scan).
    pub fn scans(&self) -> u32 {
        self.scans
    }

    /// True while results are a memory copy, not a list of addresses.
    pub fn is_snapshot(&self) -> bool {
        matches!(self.stage, Stage::Snapshot(_))
    }

    /// Number of results; for a snapshot, the number of candidate addresses.
    pub fn count(&self) -> u64 {
        match &self.stage {
            Stage::Snapshot(chunks) => {
                let (size, align) = (self.options.value_type.size(), self.options.align());
                chunks
                    .iter()
                    .map(|(_, b)| {
                        if b.len() >= size {
                            ((b.len() - size) / align + 1) as u64
                        } else {
                            0
                        }
                    })
                    .sum()
            }
            Stage::Hits { addrs, .. } => addrs.len() as u64,
        }
    }

    /// A page of results. Empty for a snapshot.
    pub fn hits(&self, offset: usize, limit: usize) -> Vec<Hit> {
        let Stage::Hits { addrs, values } = &self.stage else {
            return Vec::new();
        };
        let size = self.options.value_type.size();
        addrs
            .iter()
            .enumerate()
            .skip(offset)
            .take(limit)
            .map(|(k, &addr)| Hit {
                addr,
                previous: values[k * size..(k + 1) * size].to_vec(),
            })
            .collect()
    }
}

fn concat(parts: impl Iterator<Item = (Vec<u64>, Vec<u8>)>) -> (Vec<u64>, Vec<u8>) {
    let mut addrs = Vec::new();
    let mut values = Vec::new();
    for (a, v) in parts {
        addrs.extend(a);
        values.extend(v);
    }
    (addrs, values)
}

/// Index ranges `[i, j)` of sorted addresses close enough to read together.
fn group(addrs: &[u64], size: u64) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < addrs.len() {
        let mut j = i + 1;
        while j < addrs.len() && addrs[j] + size - addrs[i] <= MAX_SPAN && addrs[j] > addrs[j - 1] {
            j += 1;
        }
        out.push((i, j));
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    const HEAP: u64 = 0x1000_0000;

    /// A writable heap with `gold` (u32 500) at +0x40, `health` (f32 100) at +0x80,
    /// and read-only code at another address that also contains 500.
    fn game() -> FakeMemory {
        let mem = FakeMemory::new();
        let mut heap = vec![0u8; 0x1000];
        heap[0x40..0x44].copy_from_slice(&500u32.to_le_bytes());
        heap[0x200..0x204].copy_from_slice(&500u32.to_le_bytes());
        heap[0x80..0x84].copy_from_slice(&100f32.to_le_bytes());
        mem.add_region(HEAP, heap, true, false);
        let mut code = vec![0u8; 0x100];
        code[0x10..0x14].copy_from_slice(&500u32.to_le_bytes());
        mem.add_region(0x40_0000, code, false, true);
        mem
    }

    fn exact(v: &str) -> Condition {
        Condition::Exact { value: v.into() }
    }

    #[test]
    fn exact_then_next_finds_one_address() {
        let mem = game();
        let mut scan = Scan::first(&mem, ScanOptions::new(ValueType::U32), &exact("500")).unwrap();
        assert_eq!(scan.count(), 2, "code region skipped, two heap hits");

        mem.poke(HEAP + 0x40, &507u32.to_le_bytes());
        scan.next(&mem, &exact("507")).unwrap();
        assert_eq!(
            scan.hits(0, 10),
            vec![Hit {
                addr: HEAP + 0x40,
                previous: 507u32.to_le_bytes().to_vec()
            }]
        );
    }

    #[test]
    fn unknown_then_changes() {
        let mem = game();
        let mut scan =
            Scan::first(&mem, ScanOptions::new(ValueType::F32), &Condition::Unknown).unwrap();
        assert!(scan.is_snapshot());
        assert_eq!(scan.count(), 0x1000 / 4);

        mem.poke(HEAP + 0x80, &87.5f32.to_le_bytes());
        scan.next(&mem, &Condition::Decreased).unwrap();
        assert_eq!(scan.count(), 1);
        scan.next(&mem, &Condition::Unchanged).unwrap();
        assert_eq!(scan.count(), 1);

        mem.poke(HEAP + 0x80, &75f32.to_le_bytes());
        scan.next(
            &mem,
            &Condition::DecreasedBy {
                value: "12.5".into(),
            },
        )
        .unwrap();
        assert_eq!(scan.hits(0, 1)[0].addr, HEAP + 0x80);
    }

    #[test]
    fn engine_tags_narrow_results() {
        let mem = FakeMemory::new();
        let mut heap = vec![0u8; 0x1000];
        // Godot: a tagged int 500, an untagged 500, a tagged float 2.5.
        heap[0x100..0x104].copy_from_slice(&2u32.to_le_bytes());
        heap[0x108..0x110].copy_from_slice(&500i64.to_le_bytes());
        heap[0x200..0x208].copy_from_slice(&500i64.to_le_bytes());
        heap[0x300..0x304].copy_from_slice(&3u32.to_le_bytes());
        heap[0x308..0x310].copy_from_slice(&2.5f64.to_le_bytes());
        // GameMaker: 2.5 with kind 0 (a number) and 2.5 with kind 1.
        heap[0x400..0x408].copy_from_slice(&2.5f64.to_le_bytes());
        heap[0x500..0x508].copy_from_slice(&2.5f64.to_le_bytes());
        heap[0x50C..0x510].copy_from_slice(&1u32.to_le_bytes());
        mem.add_region(HEAP, heap, true, false);

        let opts = |ty, encoding| ScanOptions {
            encoding,
            ..ScanOptions::new(ty)
        };
        let plain =
            Scan::first(&mem, opts(ValueType::I64, Encoding::Plain), &exact("500")).unwrap();
        assert_eq!(plain.count(), 2);
        let godot = Scan::first(
            &mem,
            opts(ValueType::I64, Encoding::GodotVariant),
            &exact("500"),
        )
        .unwrap();
        assert_eq!(godot.hits(0, 9)[0].addr, HEAP + 0x108);
        assert_eq!(godot.count(), 1);
        let godot = Scan::first(
            &mem,
            opts(ValueType::F64, Encoding::GodotVariant),
            &exact("2.5"),
        )
        .unwrap();
        assert_eq!(godot.hits(0, 9)[0].addr, HEAP + 0x308);
        assert!(Encoding::GodotVariant.still_tagged(&mem, ValueType::F64, HEAP + 0x308));
        assert!(!Encoding::GodotVariant.still_tagged(&mem, ValueType::F64, HEAP + 0x400));

        let gm = Scan::first(
            &mem,
            opts(ValueType::F64, Encoding::GameMakerReal),
            &exact("2.5"),
        )
        .unwrap();
        let addrs: Vec<u64> = gm.hits(0, 9).iter().map(|h| h.addr).collect();
        assert!(addrs.contains(&(HEAP + 0x400)) && !addrs.contains(&(HEAP + 0x500)));

        let err = Scan::first(
            &mem,
            opts(ValueType::I32, Encoding::GodotVariant),
            &exact("1"),
        )
        .unwrap_err();
        assert!(err.contains("i64"), "{err}");
    }

    #[test]
    fn floats_match_by_typed_precision() {
        let mem = game();
        let scan = Scan::first(&mem, ScanOptions::new(ValueType::F32), &exact("100")).unwrap();
        assert_eq!(scan.count(), 1);
        let scan = Scan::first(&mem, ScanOptions::new(ValueType::F32), &exact("100.3")).unwrap();
        assert_eq!(scan.count(), 0);
    }

    #[test]
    fn between_increased_and_including_read_only() {
        let mem = game();
        let mut opts = ScanOptions::new(ValueType::U32);
        opts.writable_only = false;
        let mut scan = Scan::first(
            &mem,
            opts,
            &Condition::Between {
                min: "400".into(),
                max: "600".into(),
            },
        )
        .unwrap();
        assert_eq!(scan.count(), 3);
        mem.poke(HEAP + 0x200, &900u32.to_le_bytes());
        scan.next(&mem, &Condition::Increased).unwrap();
        assert_eq!(scan.hits(0, 5).len(), 1);
        scan.next(
            &mem,
            &Condition::IncreasedBy {
                value: "400".into(),
            },
        )
        .unwrap();
        assert_eq!(scan.count(), 0, "no change since last scan");
    }

    #[test]
    fn rejects_misplaced_conditions() {
        let mem = game();
        assert!(
            Scan::first(
                &mem,
                ScanOptions::new(ValueType::I32),
                &Condition::Increased
            )
            .is_err()
        );
        let mut scan = Scan::first(&mem, ScanOptions::new(ValueType::I32), &exact("0")).unwrap();
        assert!(scan.next(&mem, &Condition::Unknown).is_err());
        assert!(Scan::first(&mem, ScanOptions::new(ValueType::U8), &exact("300")).is_err());
    }

    #[test]
    fn unreadable_hits_are_dropped() {
        let mem = game();
        let mut scan = Scan::first(&mem, ScanOptions::new(ValueType::U32), &exact("500")).unwrap();
        // Same memory, but a source that now refuses to read: every hit goes.
        struct Gone;
        impl MemorySource for Gone {
            fn regions(&self) -> Result<Vec<Region>, String> {
                Ok(vec![])
            }
            fn read(&self, _: u64, _: &mut [u8]) -> Result<(), String> {
                Err("gone".into())
            }
            fn write(&self, _: u64, _: &[u8]) -> Result<(), String> {
                Err("gone".into())
            }
        }
        scan.next(&Gone, &Condition::Unchanged).unwrap();
        assert_eq!(scan.count(), 0);
    }

    #[test]
    fn groups_nearby_addresses() {
        assert_eq!(group(&[0, 8, 0x20000, 0x20004], 4), vec![(0, 2), (2, 4)]);
    }
}
