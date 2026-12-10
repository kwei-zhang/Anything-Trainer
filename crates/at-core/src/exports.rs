//! Functions a loaded module exports, read from its headers in memory.

use std::collections::HashMap;

use crate::memory::{MemorySource, Module};

/// Largest export directory read at once.
const MAX_DIRECTORY: u32 = 16 << 20;

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(off..off + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(off..off + 4)?.try_into().ok()?))
}

/// Name and address of every function `module` exports by name. Forwarded
/// exports (which live in another DLL) are left out.
pub fn exports(mem: &dyn MemorySource, module: &Module) -> Result<HashMap<String, u64>, String> {
    let bad = || format!("{} doesn't have readable PE headers.", module.name);
    let mut head = vec![0u8; 0x400];
    mem.read(module.base, &mut head).map_err(|_| bad())?;
    if &head[..2] != b"MZ" {
        return Err(bad());
    }
    let nt = u32_at(&head, 0x3C).ok_or_else(bad)? as usize;
    if nt + 0x88 > head.len() || &head[nt..nt + 4] != b"PE\0\0" {
        return Err(bad());
    }
    let optional = nt + 24;
    let directories = match u16_at(&head, optional).ok_or_else(bad)? {
        0x20B => optional + 112,
        0x10B => optional + 96,
        _ => return Err(bad()),
    };
    let rva = u32_at(&head, directories).ok_or_else(bad)?;
    let size = u32_at(&head, directories + 4).ok_or_else(bad)?;
    if rva == 0 || size < 40 {
        return Ok(HashMap::new());
    }
    if size > MAX_DIRECTORY || u64::from(rva) + u64::from(size) > module.size {
        return Err(bad());
    }
    let mut dir = vec![0u8; size as usize];
    mem.read(module.base + u64::from(rva), &mut dir)
        .map_err(|_| bad())?;
    let count = u32_at(&dir, 24).ok_or_else(bad)? as usize;
    let functions = u32_at(&dir, 28).ok_or_else(bad)?;
    let names = u32_at(&dir, 32).ok_or_else(bad)?;
    let ordinals = u32_at(&dir, 36).ok_or_else(bad)?;

    // The tables usually sit inside the directory; read them from it when
    // they do and from the game otherwise.
    let table = |at: u32, len: usize| -> Result<Vec<u8>, String> {
        if at >= rva && (at - rva) as usize + len <= dir.len() {
            let start = (at - rva) as usize;
            return Ok(dir[start..start + len].to_vec());
        }
        let mut buf = vec![0u8; len];
        mem.read(module.base + u64::from(at), &mut buf)
            .map_err(|_| bad())?;
        Ok(buf)
    };
    let name_table = table(names, count * 4)?;
    let ordinal_table = table(ordinals, count * 2)?;
    let function_count = u32_at(&dir, 20).ok_or_else(bad)? as usize;
    let function_table = table(functions, function_count * 4)?;

    let mut out = HashMap::with_capacity(count);
    for i in 0..count {
        let name_rva = u32_at(&name_table, i * 4).ok_or_else(bad)?;
        let ordinal = u16_at(&ordinal_table, i * 2).ok_or_else(bad)? as usize;
        let Some(func) = u32_at(&function_table, ordinal * 4) else {
            continue;
        };
        if func >= rva && func < rva + size {
            continue; // forwarded
        }
        let name = if name_rva >= rva && name_rva < rva + size {
            let start = (name_rva - rva) as usize;
            let end = dir[start..]
                .iter()
                .position(|&b| b == 0)
                .map_or(dir.len(), |n| start + n);
            String::from_utf8_lossy(&dir[start..end]).to_string()
        } else {
            let mut buf = [0u8; 128];
            if mem
                .read(module.base + u64::from(name_rva), &mut buf)
                .is_err()
            {
                continue;
            }
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..end]).to_string()
        };
        out.insert(name, module.base + u64::from(func));
    }
    Ok(out)
}

/// A minimal 64-bit DLL image exporting `names`, function `i` at RVA
/// `0x1000 + 0x10 * i`, for tests.
pub fn fake_dll(names: &[&str]) -> Vec<u8> {
    let mut image = vec![0u8; 0x1000 + 0x10 * names.len().max(1) + 0x1000];
    image[..2].copy_from_slice(b"MZ");
    image[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    image[0x80..0x84].copy_from_slice(b"PE\0\0");
    let optional = 0x80 + 24;
    image[optional..optional + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
    let dir_rva = (0x1000 + 0x10 * names.len().max(1)) as u32;
    let dirs = optional + 112;
    // The directory: header, then the three tables, then the names.
    let n = names.len() as u32;
    let functions = dir_rva + 40;
    let name_ptrs = functions + 4 * n;
    let ordinals = name_ptrs + 4 * n;
    let mut strings = ordinals + 2 * n;
    let d = dir_rva as usize;
    image[d + 20..d + 24].copy_from_slice(&n.to_le_bytes());
    image[d + 24..d + 28].copy_from_slice(&n.to_le_bytes());
    image[d + 28..d + 32].copy_from_slice(&functions.to_le_bytes());
    image[d + 32..d + 36].copy_from_slice(&name_ptrs.to_le_bytes());
    image[d + 36..d + 40].copy_from_slice(&ordinals.to_le_bytes());
    for (i, name) in names.iter().enumerate() {
        let f = functions as usize + 4 * i;
        image[f..f + 4].copy_from_slice(&(0x1000 + 0x10 * i as u32).to_le_bytes());
        let p = name_ptrs as usize + 4 * i;
        image[p..p + 4].copy_from_slice(&strings.to_le_bytes());
        let o = ordinals as usize + 2 * i;
        image[o..o + 2].copy_from_slice(&(i as u16).to_le_bytes());
        let s = strings as usize;
        image[s..s + name.len()].copy_from_slice(name.as_bytes());
        strings += name.len() as u32 + 1;
    }
    let size = strings - dir_rva;
    image[dirs..dirs + 4].copy_from_slice(&dir_rva.to_le_bytes());
    image[dirs + 4..dirs + 8].copy_from_slice(&size.to_le_bytes());
    image.truncate(strings as usize + 1);
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    #[test]
    fn reads_named_exports() {
        let image = fake_dll(&["mono_get_root_domain", "mono_thread_attach"]);
        let mem = FakeMemory::new();
        let base = 0x7FF0_0000_0000;
        let size = image.len() as u64;
        mem.add_region(base, image, false, true);
        let module = Module {
            name: "mono-2.0-bdwgc.dll".into(),
            base,
            size,
            path: String::new(),
        };
        let e = exports(&mem, &module).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e["mono_get_root_domain"], base + 0x1000);
        assert_eq!(e["mono_thread_attach"], base + 0x1010);
    }

    #[test]
    fn rejects_things_that_are_not_images() {
        let mem = FakeMemory::new();
        mem.add_region(0x1000, vec![0u8; 0x1000], false, false);
        let module = Module {
            name: "x.dll".into(),
            base: 0x1000,
            size: 0x1000,
            path: String::new(),
        };
        assert!(exports(&mem, &module).is_err());
    }
}
