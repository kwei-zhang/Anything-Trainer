//! Byte patches with a journal, so every change can be undone.

use serde::Serialize;

use crate::memory::MemorySource;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRecord {
    pub id: u32,
    pub address: u64,
    pub original: Vec<u8>,
    pub patched: Vec<u8>,
    pub label: String,
}

impl PatchRecord {
    fn overlaps(&self, addr: u64, len: usize) -> bool {
        addr < self.address + self.patched.len() as u64 && self.address < addr + len as u64
    }
}

/// Applied patches, newest last.
#[derive(Debug, Default)]
pub struct Journal {
    next_id: u32,
    applied: Vec<PatchRecord>,
}

impl Journal {
    pub fn new() -> Self {
        Journal {
            next_id: 1,
            applied: Vec::new(),
        }
    }

    pub fn patches(&self) -> &[PatchRecord] {
        &self.applied
    }

    /// Write `bytes` at `addr`, remembering what was there.
    pub fn apply(
        &mut self,
        mem: &dyn MemorySource,
        addr: u64,
        bytes: &[u8],
        label: &str,
    ) -> Result<u32, String> {
        if bytes.is_empty() {
            return Err("A patch needs at least one byte.".into());
        }
        if let Some(p) = self.applied.iter().find(|p| p.overlaps(addr, bytes.len())) {
            return Err(format!(
                "This overlaps patch #{} ({}). Undo it first.",
                p.id, p.label
            ));
        }
        let mut original = vec![0u8; bytes.len()];
        mem.read(addr, &mut original)
            .map_err(|e| format!("Couldn't read the bytes to patch: {e}"))?;
        if original == bytes {
            return Err("Memory already holds these bytes.".into());
        }
        mem.write(addr, bytes)?;
        let mut check = vec![0u8; bytes.len()];
        mem.read(addr, &mut check)?;
        if check != bytes {
            // Put back whatever we can before reporting.
            let _ = mem.write(addr, &original);
            return Err("The patch didn't stick: memory reads back different bytes.".into());
        }
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.applied.push(PatchRecord {
            id,
            address: addr,
            original,
            patched: bytes.to_vec(),
            label: label.to_string(),
        });
        Ok(id)
    }

    /// Restore the original bytes of patch `id`. The record is dropped even
    /// when restoring fails, since memory no longer matches it.
    pub fn revert(&mut self, mem: &dyn MemorySource, id: u32) -> Result<(), String> {
        let i = self
            .applied
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| format!("No patch #{id}."))?;
        let p = self.applied.remove(i);
        restore(mem, &p)
    }

    /// Undo every patch, newest first. Returns one message per failure.
    pub fn revert_all(&mut self, mem: &dyn MemorySource) -> Vec<String> {
        let mut errors = Vec::new();
        while let Some(p) = self.applied.pop() {
            if let Err(e) = restore(mem, &p) {
                errors.push(format!("Patch #{} ({}): {e}", p.id, p.label));
            }
        }
        errors
    }
}

fn restore(mem: &dyn MemorySource, p: &PatchRecord) -> Result<(), String> {
    let mut current = vec![0u8; p.patched.len()];
    mem.read(p.address, &mut current)
        .map_err(|e| format!("Couldn't read the patched bytes: {e}"))?;
    if current != p.patched {
        return Err(
            "The game changed these bytes after the patch, so they were left alone.".into(),
        );
    }
    mem.write(p.address, &p.original)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::FakeMemory;

    fn code() -> FakeMemory {
        let mem = FakeMemory::new();
        mem.add_region(
            0x1000,
            vec![0x29, 0xC8, 0x89, 0x01, 0xC3, 0x90, 0x90, 0x90],
            false,
            true,
        );
        mem
    }

    fn bytes(mem: &FakeMemory) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        mem.read(0x1000, &mut b).unwrap();
        b
    }

    #[test]
    fn apply_and_revert() {
        let mem = code();
        let mut j = Journal::new();
        let id = j.apply(&mem, 0x1000, &[0x90, 0x90], "no damage").unwrap();
        assert_eq!(&bytes(&mem)[..2], &[0x90, 0x90]);
        assert_eq!(j.patches()[0].original, vec![0x29, 0xC8]);
        j.revert(&mem, id).unwrap();
        assert_eq!(&bytes(&mem)[..2], &[0x29, 0xC8]);
        assert!(j.patches().is_empty());
    }

    #[test]
    fn refuses_overlaps_and_no_ops() {
        let mem = code();
        let mut j = Journal::new();
        j.apply(&mem, 0x1000, &[0x90, 0x90], "a").unwrap();
        assert!(j.apply(&mem, 0x1001, &[0xCC], "b").is_err());
        assert!(j.apply(&mem, 0x1005, &[0x90], "c").is_err(), "already 90");
        assert!(j.apply(&mem, 0x1002, &[0x90], "d").is_ok());
    }

    #[test]
    fn revert_all_restores_newest_first_and_leaves_changed_bytes() {
        let mem = code();
        let original = bytes(&mem);
        let mut j = Journal::new();
        j.apply(&mem, 0x1000, &[0x90, 0x90], "a").unwrap();
        j.apply(&mem, 0x1004, &[0xCC], "b").unwrap();
        assert!(j.revert_all(&mem).is_empty());
        assert_eq!(bytes(&mem), original);

        j.apply(&mem, 0x1000, &[0x90, 0x90], "a").unwrap();
        mem.poke(0x1000, &[0xEB, 0xFE]);
        let errors = j.revert_all(&mem);
        assert_eq!(errors.len(), 1);
        assert_eq!(&bytes(&mem)[..2], &[0xEB, 0xFE]);
    }
}
