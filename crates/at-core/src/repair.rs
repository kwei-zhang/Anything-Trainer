//! Finding a saved code patch again after the game was updated.
//!
//! When a patch is saved, [`capture`] records where it was in its module
//! and what the code around it looked like ([`RepairInfo`]). After an
//! update the byte signature may match nothing, or the bytes at the patch
//! may differ. [`find_again`] then looks for the place in the new code that
//! looks most like the old one: near the old address, and wherever runs of
//! the old bytes appear. It accepts a place only when it clearly beats every
//! other, and the instructions there have the same shape as the ones the
//! patch replaced. Patches that jump or refer to other code are never moved:
//! their bytes would point somewhere else in the new build.

use std::collections::BTreeSet;

use crate::code::{self, MAX_INSTRUCTION};
use crate::memory::{MemorySource, Module};
use crate::pattern::{self, Pattern, Scope};
use crate::profile::{Implementation, RepairInfo};
use crate::value::{format_address, format_hex_bytes, parse_hex_bytes};

/// Bytes recorded before the patch.
pub const BEFORE: usize = 32;
/// Bytes of whole instructions recorded from the patch on.
pub const AFTER: usize = 48;
/// Fewest known bytes worth comparing.
const MIN_KNOWN: usize = 16;
/// Share of known bytes a place must match.
const MIN_SCORE: f64 = 0.75;
/// How much better than the runner-up the best place must be.
const MARGIN: f64 = 0.10;
/// Every place this close to the old address is compared.
const NEAR: u64 = 0x1_0000;
/// Runs of old bytes that appear more often than this are too common to
/// suggest places.
const MAX_ANCHOR_HITS: usize = 256;
/// Most anchors taken from the old code.
const MAX_ANCHORS: usize = 12;
/// Largest module code read in one go.
const MAX_CODE: u64 = 512 * 1024 * 1024;

/// A patch found again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    /// The cheat's new implementation: new signature, offset 0, the bytes
    /// now at the patch, and fresh [`RepairInfo`].
    pub implementation: Implementation,
    pub address: u64,
    /// Share of the old code's known bytes found there, in percent.
    pub score: u32,
}

/// Record the code around a patch at `address` that replaces `len` bytes.
pub fn capture(
    mem: &dyn MemorySource,
    module: &Module,
    address: u64,
    len: usize,
    arch: &str,
) -> Result<RepairInfo, String> {
    if !module.contains(address) {
        return Err(format!(
            "{} isn't inside {}.",
            format_address(address),
            module.name
        ));
    }
    let end = module.base + module.size;
    let mut fwd = vec![0u8; ((AFTER + MAX_INSTRUCTION) as u64).min(end - address) as usize];
    mem.read(address, &mut fwd)?;
    let after = code::stable_code(&fwd, address, arch, AFTER.max(len))
        .ok_or("The code at the patch doesn't decode.")?;

    let before_len = (BEFORE as u64).min(address - module.base) as usize;
    let mut before = vec![0u8; before_len];
    if mem.read(address - before_len as u64, &mut before).is_err() {
        before.clear();
    }
    let mut context = stable_before(&before, address, arch);
    let context_at = context.len() as u32;
    context.extend(after);

    let mut taken = 0;
    let instruction = code::disassemble(&fwd, address, arch, 16)
        .into_iter()
        .take_while(|i| {
            let more = taken < len;
            taken += i.len();
            more
        })
        .map(|i| i.text)
        .collect::<Vec<_>>()
        .join("; ");
    Ok(RepairInfo {
        rva: address - module.base,
        context: code::pattern_text(&context),
        context_at,
        instruction,
    })
}

/// `bytes` end at `end_ip`. Instructions can't be decoded backwards, so take
/// the shortest junk prefix after which whole instructions end exactly at
/// `end_ip`, and make their moving parts wild; the prefix stays as it was.
fn stable_before(bytes: &[u8], end_ip: u64, arch: &str) -> Vec<Option<u8>> {
    let start_ip = end_ip - bytes.len() as u64;
    for k in 0..bytes.len() {
        if let Some(s) = code::instruction_shape(&bytes[k..], start_ip + k as u64, arch) {
            let mut out: Vec<Option<u8>> = bytes[..k].iter().map(|&b| Some(b)).collect();
            out.extend(s);
            return out;
        }
    }
    bytes.iter().map(|&b| Some(b)).collect()
}

/// The module's code, read once.
struct Code {
    chunks: Vec<(u64, Vec<u8>)>,
}

impl Code {
    fn read(mem: &dyn MemorySource, module: &Module) -> Result<Code, String> {
        let end = module.base + module.size;
        let mut chunks = Vec::new();
        let mut total = 0;
        for r in mem.regions()? {
            if !r.executable || r.end() <= module.base || r.base >= end {
                continue;
            }
            let (lo, hi) = (r.base.max(module.base), r.end().min(end));
            total += hi - lo;
            if total > MAX_CODE {
                return Err(format!("{} has too much code to search.", module.name));
            }
            let mut buf = vec![0u8; (hi - lo) as usize];
            if mem.read(lo, &mut buf).is_ok() {
                chunks.push((lo, buf));
            }
        }
        if chunks.is_empty() {
            return Err(format!("Couldn't read the code of {}.", module.name));
        }
        Ok(Code { chunks })
    }

    fn slice(&self, addr: u64, len: usize) -> Option<&[u8]> {
        self.chunks.iter().find_map(|(base, bytes)| {
            let off = addr.checked_sub(*base)? as usize;
            bytes.get(off..off.checked_add(len)?)
        })
    }

    fn byte(&self, addr: u64) -> Option<u8> {
        self.slice(addr, 1).map(|b| b[0])
    }

    fn contains(&self, addr: u64) -> bool {
        self.byte(addr).is_some()
    }
}

/// Runs of at least 4 known bytes in `template`, as (offset, bytes), spread
/// over the whole of it.
fn anchors(template: &[Option<u8>]) -> Vec<(usize, Vec<u8>)> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < template.len() {
        let start = i;
        while i < template.len() && template[i].is_some() {
            i += 1;
        }
        // Long runs give several anchors.
        let mut at = start;
        while i - at >= 4 {
            let len = (i - at).min(8);
            runs.push((
                at,
                template[at..at + len].iter().flatten().copied().collect(),
            ));
            at += len;
        }
        i += 1;
    }
    if runs.len() > MAX_ANCHORS {
        let step = runs.len() as f64 / MAX_ANCHORS as f64;
        runs = (0..MAX_ANCHORS)
            .map(|k| runs[(k as f64 * step) as usize].clone())
            .collect();
    }
    runs
}

/// Share of `template`'s known bytes that match the code at `start`.
fn score(code: &Code, template: &[Option<u8>], start: u64, known: usize) -> f64 {
    let matched = template
        .iter()
        .enumerate()
        .filter(|(i, t)| t.is_some() && code.byte(start + *i as u64) == **t)
        .count();
    matched as f64 / known as f64
}

/// Find the code an `aob_patch` cheat patches again, in a game that may
/// have been updated since it was saved.
pub fn find_again(
    mem: &dyn MemorySource,
    modules: &[Module],
    implementation: &Implementation,
    arch: &str,
) -> Result<Repaired, String> {
    let Implementation::AobPatch {
        module,
        pattern,
        offset,
        original,
        patched,
        repair,
    } = implementation
    else {
        return Err("Only code patches are found again this way.".into());
    };
    let m = modules
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(module))
        .ok_or_else(|| format!("{module} isn't loaded in the game."))?;
    let original = parse_hex_bytes(original)?;
    let patched_bytes = parse_hex_bytes(patched)?;
    if code::instruction_shape(&patched_bytes, 0, arch)
        .is_some_and(|s| s.iter().any(Option::is_none))
    {
        return Err(
            "The patch jumps to or refers to other code, so it can't be moved to the new build safely."
                .into(),
        );
    }

    // What the old code looked like, and where the patch sat in it.
    let (template, patch_at, old_rva) = match repair {
        Some(info) => (
            Pattern::parse(&info.context)?.bytes().to_vec(),
            i64::from(info.context_at),
            Some(info.rva),
        ),
        None => (Pattern::parse(pattern)?.bytes().to_vec(), *offset, None),
    };
    let known = template.iter().flatten().count();
    if known < MIN_KNOWN {
        return Err(
            "Too little of the old code was recorded to find it again by comparison.".into(),
        );
    }

    let code = Code::read(mem, m)?;
    let mut starts = BTreeSet::new();
    if let Some(rva) = old_rva {
        let old = m.base + rva;
        let (lo, hi) = (old.saturating_sub(NEAR).max(m.base), old + NEAR);
        for patch in lo..hi {
            if code.contains(patch) {
                starts.insert(patch.wrapping_add_signed(-patch_at));
            }
        }
    }
    for (at, run) in anchors(&template) {
        let mut hits = Vec::new();
        for (base, bytes) in &code.chunks {
            for pos in memchr::memmem::find_iter(bytes, &run) {
                hits.push(base + pos as u64);
                if hits.len() > MAX_ANCHOR_HITS {
                    break;
                }
            }
        }
        if hits.len() <= MAX_ANCHOR_HITS {
            starts.extend(hits.into_iter().map(|h| h - at as u64));
        }
    }

    // Score every place whose instructions at the patch have the right shape.
    let old_shape = code::instruction_shape(&original, 0, arch);
    let mut scored: Vec<(f64, u64)> = starts
        .into_iter()
        .filter_map(|start| {
            let patch = start.checked_add_signed(patch_at)?;
            let now = code.slice(patch, original.len())?;
            let same = match &old_shape {
                Some(shape) => code::instruction_shape(now, patch, arch).as_ref() == Some(shape),
                None => now == original.as_slice(),
            };
            same.then(|| (score(&code, &template, start, known), patch))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let Some(&(best, address)) = scored.first() else {
        return Err("No code in the new build has the same instructions at the patch.".into());
    };
    if best < MIN_SCORE {
        return Err(format!(
            "The closest code matches only {:.0}% of the old code.",
            best * 100.0
        ));
    }
    if let Some(&(second, other)) = scored.get(1)
        && second > best - MARGIN
    {
        return Err(format!(
            "Two places look alike ({} and {}), so it can't be told which one to patch.",
            format_address(address),
            format_address(other)
        ));
    }

    // A new signature for the new place.
    let now = code
        .slice(address, original.len())
        .ok_or("The code moved while it was read.")?
        .to_vec();
    let mut buf = [0u8; code::MAX_SIGNATURE + MAX_INSTRUCTION];
    let len = (m.base + m.size - address).min(buf.len() as u64) as usize;
    mem.read(address, &mut buf[..len])?;
    let sig = code::make_signature(&buf[..len], address, arch, |p| {
        pattern::scan(mem, p, Scope::Module(m), modules).map(|found| found.len())
    })?;
    Ok(Repaired {
        implementation: Implementation::AobPatch {
            module: m.name.clone(),
            pattern: sig,
            offset: 0,
            original: format_hex_bytes(&now),
            patched: patched.clone(),
            repair: Some(capture(mem, m, address, original.len(), arch)?),
        },
        address,
        score: (best * 100.0).round() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;
    use crate::profile::{Cheat, Engines};

    const BASE: u64 = 0x1_4000_0000;

    /// A function around `sub [rcx+0x10], eax`, the instruction a cheat
    /// NOPs. `disp` and `call` are the RIP-relative and call offsets, which
    /// change between builds; `slot` is the stack offset the instruction
    /// after it reads, which the signature covers.
    fn function(disp: u32, call: u32, target: [u8; 3], slot: u8) -> (Vec<u8>, usize) {
        let mut f = vec![
            0x48, 0x89, 0x5C, 0x24, 0x08, // mov [rsp+8], rbx
            0x57, // push rdi
            0x48, 0x83, 0xEC, 0x20, // sub rsp, 0x20
            0x48, 0x8B, 0xD9, // mov rbx, rcx
            0x8B, 0x05, // mov eax, [rip+disp]
        ];
        f.extend_from_slice(&disp.to_le_bytes());
        f.push(0xE8); // call rel32
        f.extend_from_slice(&call.to_le_bytes());
        f.extend_from_slice(&[
            0x8B, 0xC7, // mov eax, edi
            0x85, 0xC0, // test eax, eax
            0x7E, 0x05, // jle +5
        ]);
        let at = f.len();
        f.extend_from_slice(&target);
        f.extend_from_slice(&[
            0x48, 0x8B, 0x5C, 0x24, slot, // mov rbx, [rsp+slot]
            0x89, 0x43, 0x14, // mov [rbx+0x14], eax
            0x48, 0x83, 0xC4, 0x20, // add rsp, 0x20
            0x5F, // pop rdi
            0xC3, // ret
        ]);
        (f, at)
    }

    const SUB: [u8; 3] = [0x29, 0x41, 0x10];

    /// A module with `functions` placed at the given offsets in its code,
    /// padded with int3 and with a few unrelated instructions.
    fn module(functions: &[(usize, &[u8])]) -> (FakeMemory, Vec<Module>) {
        let mut code = vec![0xCCu8; 0x4000];
        for i in (0..0x4000).step_by(0x100) {
            code[i..i + 4].copy_from_slice(&[0x48, 0x31, 0xC0, 0xC3]); // xor rax, rax ; ret
        }
        for (at, f) in functions {
            code[*at..*at + f.len()].copy_from_slice(f);
        }
        let mem = FakeMemory::new();
        mem.add_region(BASE, code, false, true);
        let m = Module {
            name: "game.exe".into(),
            base: BASE,
            size: 0x4000,
            path: String::new(),
        };
        (mem, vec![m])
    }

    /// The cheat the AI would have saved in the old build.
    fn saved(mem: &FakeMemory, modules: &[Module], at: u64) -> Implementation {
        let mut buf = vec![0u8; 64];
        mem.read(at, &mut buf).unwrap();
        let sig = code::make_signature(&buf, at, "x64", |p| {
            pattern::scan(mem, p, Scope::Module(&modules[0]), modules).map(|f| f.len())
        })
        .unwrap();
        Implementation::AobPatch {
            module: "game.exe".into(),
            pattern: sig,
            offset: 0,
            original: "29 41 10".into(),
            patched: "90 90 90".into(),
            repair: Some(capture(mem, &modules[0], at, 3, "x64").unwrap()),
        }
    }

    fn resolves(mem: &FakeMemory, modules: &[Module], imp: &Implementation) -> Result<u64, String> {
        let cheat = Cheat {
            id: "gold".into(),
            name: "Infinite gold".into(),
            description: String::new(),
            hotkey: None,
            implementation: imp.clone(),
        };
        cheat
            .resolve(mem, modules, &Engines::default())
            .map(|r| r.address())
    }

    #[test]
    fn capture_records_the_code_around_the_patch() {
        let (f, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &f)]);
        let info = capture(&mem, &modules[0], BASE + 0x1000 + at as u64, 3, "x64").unwrap();
        assert_eq!(info.rva, 0x1000 + at as u64);
        assert_eq!(info.instruction, "sub [rcx+0x10], eax");
        let context = Pattern::parse(&info.context).unwrap();
        // The bytes before decode as whole instructions, so the RIP-relative
        // and call offsets are wild there too; the patch starts at its offset.
        assert_eq!(info.context_at as usize, BEFORE);
        assert_eq!(
            context.bytes()[BEFORE..BEFORE + 3],
            [Some(0x29), Some(0x41), Some(0x10)]
        );
        assert!(
            info.context.contains("8B 05 ?? ?? ?? ?? E8 ?? ?? ?? ??"),
            "{}",
            info.context
        );
    }

    #[test]
    fn finds_a_moved_and_changed_function_again() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &v1)]);
        let old = saved(&mem, &modules, BASE + 0x1000 + at as u64);

        // The update moved the function, changed its offsets and the stack
        // slot read after the patch, which the signature covered.
        let (v2, at2) = function(0x2200, 0x7A0, SUB, 0x38);
        let (mem2, modules2) = module(&[(0x1830, &v2)]);
        assert!(resolves(&mem2, &modules2, &old).is_err());

        let fixed = find_again(&mem2, &modules2, &old, "x64").unwrap();
        let new_addr = BASE + 0x1830 + at2 as u64;
        assert_eq!(fixed.address, new_addr);
        assert!(fixed.score >= 75 && fixed.score < 100, "{}", fixed.score);
        // The repaired cheat applies by itself in the new build.
        assert_eq!(
            resolves(&mem2, &modules2, &fixed.implementation),
            Ok(new_addr)
        );
        let Implementation::AobPatch {
            offset,
            original,
            patched,
            repair,
            ..
        } = &fixed.implementation
        else {
            unreachable!()
        };
        assert_eq!(
            (*offset, original.as_str(), patched.as_str()),
            (0, "29 41 10", "90 90 90")
        );
        assert_eq!(repair.as_ref().unwrap().rva, 0x1830 + at2 as u64);
    }

    #[test]
    fn found_by_anchors_far_from_the_old_place() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x100, &v1)]);
        let old = saved(&mem, &modules, BASE + 0x100 + at as u64);
        let Implementation::AobPatch { repair, .. } = &old else {
            unreachable!()
        };
        let mut far = old.clone();
        if let Implementation::AobPatch { repair: r, .. } = &mut far {
            // Pretend it used to be far away, beyond the near search.
            r.as_mut().unwrap().rva = repair.as_ref().unwrap().rva + 0x2_0000;
        }
        let (v2, at2) = function(0x2200, 0x7A0, SUB, 0x38);
        let (mem2, modules2) = module(&[(0x3500, &v2)]);
        let fixed = find_again(&mem2, &modules2, &far, "x64").unwrap();
        assert_eq!(fixed.address, BASE + 0x3500 + at2 as u64);
    }

    #[test]
    fn refuses_two_lookalikes() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &v1)]);
        let old = saved(&mem, &modules, BASE + 0x1000 + at as u64);
        let (v2, _) = function(0x2200, 0x7A0, SUB, 0x38);
        let (mem2, modules2) = module(&[(0x1200, &v2), (0x2400, &v2)]);
        let err = find_again(&mem2, &modules2, &old, "x64").unwrap_err();
        assert!(err.contains("Two places"), "{err}");
    }

    #[test]
    fn refuses_when_the_patched_instruction_changed() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &v1)]);
        let old = saved(&mem, &modules, BASE + 0x1000 + at as u64);
        // Now it adds instead of subtracting: NOPing it would do something else.
        let (v2, _) = function(0x1234, 0x500, [0x01, 0x41, 0x10], 0x30);
        let (mem2, modules2) = module(&[(0x1000, &v2)]);
        let err = find_again(&mem2, &modules2, &old, "x64").unwrap_err();
        assert!(err.contains("same instructions"), "{err}");
    }

    #[test]
    fn never_moves_patches_that_jump() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &v1)]);
        let mut old = saved(&mem, &modules, BASE + 0x1000 + at as u64);
        if let Implementation::AobPatch { patched, .. } = &mut old {
            *patched = "EB 10 90".into(); // jmp +0x10 ; nop
        }
        let err = find_again(&mem, &modules, &old, "x64").unwrap_err();
        assert!(err.contains("jumps"), "{err}");
    }

    #[test]
    fn old_cheats_with_a_short_signature_are_not_guessed() {
        let (v1, at) = function(0x1234, 0x500, SUB, 0x30);
        let (mem, modules) = module(&[(0x1000, &v1)]);
        let old = Implementation::AobPatch {
            module: "game.exe".into(),
            pattern: "29 41 10 48 8B 5C 24 30".into(),
            offset: 0,
            original: "29 41 10".into(),
            patched: "90 90 90".into(),
            repair: None,
        };
        let _ = at;
        let err = find_again(&mem, &modules, &old, "x64").unwrap_err();
        assert!(err.contains("Too little"), "{err}");
    }
}
