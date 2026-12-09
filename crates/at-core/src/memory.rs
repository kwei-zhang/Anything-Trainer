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
