//! The view of a process's memory that scans and patches work on.
//!
//! `at-mem` implements [`MemorySource`] for a live Windows process; tests use
//! [`FakeMemory`].

use serde::Serialize;

/// One run of pages with the same protection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Region {
    pub base: u64,
    pub size: u64,
    pub writable: bool,
    pub executable: bool,
    /// Backed by an executable or DLL image.
    pub image: bool,
}

impl Region {
    pub fn end(&self) -> u64 {
        self.base + self.size
    }
}

/// A loaded executable or DLL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Module {
    pub name: String,
    pub base: u64,
    pub size: u64,
    pub path: String,
}

impl Module {
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.base + self.size
    }
}

/// "game.exe+0x1A2B" for an address inside a module, else the plain address.
pub fn describe_address(modules: &[Module], addr: u64) -> String {
    match modules.iter().find(|m| m.contains(addr)) {
        Some(m) => format!("{}+0x{:X}", m.name, addr - m.base),
        None => crate::value::format_address(addr),
    }
}

/// Where a value is, as a chain of pointers that is followed again on every
/// use, so it keeps finding the value when the objects on the way change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Locator {
    /// Start address.
    pub base: u64,
    /// For each hop: read a pointer at the current address, then add this.
    pub hops: Vec<u64>,
    /// Size of the pointers `hops` reads: 8 in 64-bit games, 4 in 32-bit
    /// ones. `guard` and `checks` always compare 8 bytes; only the 64-bit
    /// engine routes use them.
    #[serde(skip_serializing_if = "is_eight")]
    pub pointer_size: u8,
    /// Only follow the chain while this 8-byte value is at this address,
    /// such as an object's class pointer, so a freed object is never written.
    pub guard: Option<(u64, u64)>,
    /// Checks on the objects the chain passes through.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<Check>,
}

/// After hop `hop` reads a pointer, the 8 bytes at that pointer plus
/// `offset` must be `expect`: the object there is still of the same class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub hop: usize,
    pub offset: u64,
    pub expect: u64,
}

impl Locator {
    pub fn fixed(addr: u64) -> Locator {
        Locator {
            base: addr,
            hops: Vec::new(),
            pointer_size: 8,
            guard: None,
            checks: Vec::new(),
        }
    }

    /// The address the chain leads to now.
    pub fn resolve(&self, mem: &dyn MemorySource) -> Result<u64, String> {
        if let Some((at, expect)) = self.guard
            && read_u64(mem, at)? != expect
        {
            return Err("The object this value belongs to no longer exists.".into());
        }
        let mut addr = self.base;
        for (i, hop) in self.hops.iter().enumerate() {
            let p = read_ptr(mem, addr, self.pointer_size)?;
            if p == 0 {
                return Err("A pointer on the way to the value is empty right now.".into());
            }
            for c in self.checks.iter().filter(|c| c.hop == i) {
                if read_u64(mem, p.wrapping_add(c.offset))? != c.expect {
                    return Err(
                        "An object on the way to the value is a different one right now.".into(),
                    );
                }
            }
            addr = p.wrapping_add(*hop);
        }
        Ok(addr)
    }
}

pub fn read_u64(mem: &dyn MemorySource, addr: u64) -> Result<u64, String> {
    let mut b = [0u8; 8];
    mem.read(addr, &mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// A pointer of `size` bytes: 4 in 32-bit games, otherwise 8.
pub fn read_ptr(mem: &dyn MemorySource, addr: u64, size: u8) -> Result<u64, String> {
    if size == 4 {
        let mut b = [0u8; 4];
        mem.read(addr, &mut b)?;
        Ok(u64::from(u32::from_le_bytes(b)))
    } else {
        read_u64(mem, addr)
    }
}

fn is_eight(n: &u8) -> bool {
    *n == 8
}

/// Readable memory of a process. Every method may be called from many threads.
pub trait MemorySource: Sync {
    /// Committed, readable regions, in address order.
    fn regions(&self) -> Result<Vec<Region>, String>;
    /// Fill `buf` from `addr`. Fails if any byte is unreadable.
    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String>;
    /// Write `data` at `addr`, changing page protection for the write if needed.
    fn write(&self, addr: u64, data: &[u8]) -> Result<(), String>;
}

/// In-memory stand-in for a process, for tests.
#[derive(Debug, Default)]
pub struct FakeMemory {
    regions: std::sync::RwLock<Vec<(Region, Vec<u8>)>>,
}

impl FakeMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_region(&self, base: u64, bytes: Vec<u8>, writable: bool, executable: bool) {
        let region = Region {
            base,
            size: bytes.len() as u64,
            writable,
            executable,
            image: executable,
        };
        let mut regions = self.regions.write().unwrap();
        regions.push((region, bytes));
        regions.sort_by_key(|(r, _)| r.base);
    }

    /// Write without any checks, as the game itself would.
    pub fn poke(&self, addr: u64, data: &[u8]) {
        self.write(addr, data).expect("poke inside a region");
    }
}

impl MemorySource for FakeMemory {
    fn regions(&self) -> Result<Vec<Region>, String> {
        Ok(self
            .regions
            .read()
            .unwrap()
            .iter()
            .map(|(r, _)| *r)
            .collect())
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let regions = self.regions.read().unwrap();
        let (r, bytes) = regions
            .iter()
            .find(|(r, _)| addr >= r.base && addr + buf.len() as u64 <= r.end())
            .ok_or_else(|| format!("cannot read {addr:#x}"))?;
        let start = (addr - r.base) as usize;
        buf.copy_from_slice(&bytes[start..start + buf.len()]);
        Ok(())
    }

    fn write(&self, addr: u64, data: &[u8]) -> Result<(), String> {
        let mut regions = self.regions.write().unwrap();
        let (r, bytes) = regions
            .iter_mut()
            .find(|(r, _)| addr >= r.base && addr + data.len() as u64 <= r.end())
            .ok_or_else(|| format!("cannot write {addr:#x}"))?;
        let start = (addr - r.base) as usize;
        bytes[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locators_follow_pointers_and_check_guards() {
        let mem = FakeMemory::new();
        // A static slot at 0x1000 points to an object at 0x2000 whose
        // field +0x18 points to a struct at 0x3000 with the value at +0x10.
        let mut statics = vec![0u8; 0x10];
        statics[..8].copy_from_slice(&0x2000u64.to_le_bytes());
        mem.add_region(0x1000, statics, true, false);
        let mut obj = vec![0u8; 0x20];
        obj[..8].copy_from_slice(&0xC1A55u64.to_le_bytes());
        obj[0x18..0x20].copy_from_slice(&0x3000u64.to_le_bytes());
        mem.add_region(0x2000, obj, true, false);
        mem.add_region(0x3000, vec![0u8; 0x20], true, false);

        let chain = Locator {
            base: 0x1000,
            hops: vec![0x18, 0x10],
            pointer_size: 8,
            guard: None,
            checks: Vec::new(),
        };
        assert_eq!(chain.resolve(&mem).unwrap(), 0x3010);
        assert_eq!(Locator::fixed(0x1234).resolve(&mem).unwrap(), 0x1234);

        let guarded = Locator {
            base: 0x2018,
            hops: vec![0x10],
            pointer_size: 8,
            guard: Some((0x2000, 0xC1A55)),
            checks: Vec::new(),
        };
        assert_eq!(guarded.resolve(&mem).unwrap(), 0x3010);
        // The object the static slot points to must keep its class.
        let checked = Locator {
            checks: vec![Check {
                hop: 0,
                offset: 0,
                expect: 0xC1A55,
            }],
            ..chain.clone()
        };
        assert_eq!(checked.resolve(&mem).unwrap(), 0x3010);
        mem.poke(0x2000, &0u64.to_le_bytes());
        assert!(guarded.resolve(&mem).is_err());
        assert!(checked.resolve(&mem).unwrap_err().contains("different"));
        mem.poke(0x1000, &0u64.to_le_bytes());
        assert!(chain.resolve(&mem).unwrap_err().contains("empty"));
    }

    #[test]
    fn locators_read_4_byte_pointers_in_32_bit_games() {
        let mem = FakeMemory::new();
        // "game.exe"+0x40 holds a 4-byte pointer to an object whose +0x8
        // points to the player; gold is at +0x2C. The bytes after each
        // 4-byte pointer are junk a 64-bit read would pick up.
        let mut statics = vec![0xEEu8; 0x50];
        statics[0x40..0x44].copy_from_slice(&0x2000u32.to_le_bytes());
        mem.add_region(0x40_0000, statics, true, false);
        let mut obj = vec![0xEEu8; 0x10];
        obj[0x8..0xC].copy_from_slice(&0x3000u32.to_le_bytes());
        mem.add_region(0x2000, obj, true, false);
        mem.add_region(0x3000, vec![0u8; 0x40], true, false);

        let chain = Locator {
            base: 0x40_0040,
            hops: vec![0x8, 0x2C],
            pointer_size: 4,
            guard: None,
            checks: Vec::new(),
        };
        assert_eq!(chain.resolve(&mem).unwrap(), 0x302C);
        let wide = Locator {
            pointer_size: 8,
            ..chain.clone()
        };
        assert_ne!(wide.resolve(&mem).ok(), Some(0x302C));
        assert!(
            !serde_json::to_string(&Locator::fixed(1))
                .unwrap()
                .contains("pointerSize")
        );
        assert!(
            serde_json::to_string(&chain)
                .unwrap()
                .contains("\"pointerSize\":4")
        );
    }
}
