//! A pretend Unity game for tests: memory plus a runtime that answers the
//! Mono or IL2CPP calls a batch makes, the way the real routine would run
//! them, from a small model of classes, fields and methods.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use super::Backend;
use super::batch::Executor;
use crate::exports::fake_dll;
use crate::memory::{FakeMemory, MemorySource, Module, Region, read_u64};

pub const DLL_BASE: u64 = 0x7FF8_0000_0000;
const CLASSES: u64 = 0x6000_0000;
const FIELDS: u64 = 0x6100_0000;
const METHODS: u64 = 0x6200_0000;
const FIELD_TYPES: u64 = 0x6300_0000;
const RETURN_TYPES: u64 = 0x6400_0000;
const SIGNATURES: u64 = 0x6500_0000;
const IMAGES: u64 = 0x6600_0000;
const ASSEMBLIES: u64 = 0x6700_0000;
const VTABLES: u64 = 0x6800_0000;
const STATICS: u64 = 0x6900_0000;
const DOMAIN: u64 = 0x6A00_0000;
const THREAD: u64 = 0x6A00_1000;
const ASSEMBLY_LIST: u64 = 0x6B00_0000;
const STRINGS: u64 = 0x7000_0000;
const STRINGS_SIZE: usize = 1 << 20;
const HEAP: u64 = 0x2_0000_0000;
const ALLOC: u64 = 0x3_0000_0000;
/// Garbage the runtime leaves in the upper half of 32-bit results.
const GARBAGE: u64 = 0xDEAD_BEEF_0000_0000;

#[derive(Debug, Clone, Default)]
pub struct FakeField {
    pub name: String,
    pub type_name: String,
    /// The class of the field's type, for classes in the model.
    pub type_class: Option<usize>,
    pub offset: u32,
    pub is_static: bool,
}

impl FakeField {
    pub fn new(name: &str, type_name: &str, offset: u32) -> FakeField {
        FakeField {
            name: name.into(),
            type_name: type_name.into(),
            type_class: None,
            offset,
            is_static: false,
        }
    }

    pub fn of_class(mut self, class: usize) -> FakeField {
        self.type_class = Some(class);
        self
    }

    pub fn statik(mut self) -> FakeField {
        self.is_static = true;
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct FakeMethod {
    pub name: String,
    pub params: u32,
    pub returns: String,
    /// Where its machine code is.
    pub code: u64,
    pub is_static: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FakeClass {
    pub namespace: String,
    pub name: String,
    /// Index into the runtime's images.
    pub image: usize,
    pub parent: Option<usize>,
    pub declaring: Option<usize>,
    pub valuetype: bool,
    pub fields: Vec<FakeField>,
    pub methods: Vec<FakeMethod>,
}

impl FakeClass {
    pub fn new(image: usize, namespace: &str, name: &str) -> FakeClass {
        FakeClass {
            namespace: namespace.into(),
            name: name.into(),
            image,
            ..FakeClass::default()
        }
    }
}

pub struct FakeRuntime {
    pub mem: FakeMemory,
    pub backend: Backend,
    images: Vec<String>,
    classes: Vec<FakeClass>,
    funcs: HashMap<u64, String>,
    dll_size: u64,
    next_alloc: AtomicU64,
    allocs: Mutex<HashMap<u64, usize>>,
    next_string: AtomicU64,
    next_object: AtomicU64,
    /// Threads started in the game so far.
    pub threads: AtomicUsize,
    /// Strings handed back to the runtime with its free function.
    pub frees: AtomicUsize,
}

pub fn class_handle(i: usize) -> u64 {
    CLASSES + i as u64 * 0x100
}

pub fn vtable_handle(i: usize) -> u64 {
    VTABLES + i as u64 * 0x100
}

pub fn static_data(i: usize) -> u64 {
    STATICS + i as u64 * 0x1000
}

impl FakeRuntime {
    /// A game with `images` and `classes`. With `static_data` false, an
    /// IL2CPP runtime doesn't export il2cpp_class_get_static_field_data.
    pub fn new(
        backend: Backend,
        images: &[&str],
        classes: Vec<FakeClass>,
        static_data_export: bool,
    ) -> FakeRuntime {
        let mut names: Vec<&str> = super::required_exports(backend);
        if !static_data_export {
            names.retain(|n| *n != "il2cpp_class_get_static_field_data");
        }
        let dll = fake_dll(&names);
        let mem = FakeMemory::new();
        let dll_size = dll.len() as u64;
        mem.add_region(DLL_BASE, dll, false, true);
        let funcs = names
            .iter()
            .enumerate()
            .map(|(i, n)| (DLL_BASE + 0x1000 + 0x10 * i as u64, n.to_string()))
            .collect();
        let n = classes.len().max(1) as u64;
        // Method handles hold their code pointer first, as IL2CPP's do.
        let mut methods = vec![0u8; (n * 0x1000) as usize];
        for (c, class) in classes.iter().enumerate() {
            for (k, m) in class.methods.iter().enumerate() {
                let at = c * 0x1000 + k * 0x10;
                methods[at..at + 8].copy_from_slice(&m.code.to_le_bytes());
            }
        }
        mem.add_region(METHODS, methods, false, false);
        mem.add_region(STATICS, vec![0u8; (n * 0x1000) as usize], true, false);
        let mut list = vec![0u8; images.len().max(1) * 8];
        for i in 0..images.len() {
            list[i * 8..i * 8 + 8].copy_from_slice(&(ASSEMBLIES + i as u64 * 0x100).to_le_bytes());
        }
        mem.add_region(ASSEMBLY_LIST, list, false, false);
        mem.add_region(STRINGS, vec![0u8; STRINGS_SIZE], false, false);
        FakeRuntime {
            mem,
            backend,
            images: images.iter().map(|s| s.to_string()).collect(),
            classes,
            funcs,
            dll_size,
            next_alloc: AtomicU64::new(ALLOC),
            allocs: Mutex::new(HashMap::new()),
            next_string: AtomicU64::new(STRINGS),
            next_object: AtomicU64::new(HEAP),
            threads: AtomicUsize::new(0),
            frees: AtomicUsize::new(0),
        }
    }

    /// The game's loaded modules: its exe and the runtime's DLL.
    pub fn modules(&self) -> Vec<Module> {
        let dll = match self.backend {
            Backend::Mono => "mono-2.0-bdwgc.dll",
            Backend::Il2cpp => "GameAssembly.dll",
        };
        vec![
            Module {
                name: "Game.exe".into(),
                base: 0x1_4000_0000,
                size: 0x1000,
                path: "C:\\Games\\Game\\Game.exe".into(),
            },
            Module {
                name: dll.into(),
                base: DLL_BASE,
                size: self.dll_size,
                path: format!("C:\\Games\\Game\\{dll}"),
            },
        ]
    }

    /// The first 8 bytes of an object of class `i`.
    pub fn header(&self, i: usize) -> u64 {
        match self.backend {
            Backend::Il2cpp => class_handle(i),
            Backend::Mono => vtable_handle(i),
        }
    }

    /// Create an object of class `i` with `size` bytes, fields written from
    /// `values` (offset, bytes). Returns its address.
    pub fn object(&self, i: usize, size: usize, values: &[(u32, Vec<u8>)]) -> u64 {
        let at = self.next_object.fetch_add(0x1000, Ordering::SeqCst);
        let mut bytes = vec![0u8; size.max(0x10)];
        bytes[..8].copy_from_slice(&self.header(i).to_le_bytes());
        for (off, v) in values {
            let o = *off as usize;
            bytes[o..o + v.len()].copy_from_slice(v);
        }
        self.mem.add_region(at, bytes, true, false);
        at
    }

    fn string(&self, s: &str) -> u64 {
        let at = self
            .next_string
            .fetch_add(s.len() as u64 + 1, Ordering::SeqCst);
        assert!(at + s.len() as u64 + 1 < STRINGS + STRINGS_SIZE as u64);
        self.mem.poke(at, s.as_bytes());
        at
    }

    fn class_index(&self, handle: u64) -> Option<usize> {
        let i = handle.checked_sub(CLASSES)? / 0x100;
        (handle >= CLASSES && handle.is_multiple_of(0x100) && (i as usize) < self.classes.len())
            .then_some(i as usize)
    }

    /// (class, member) of a field, method, type or signature handle.
    fn member(handle: u64, base: u64) -> (usize, usize) {
        let off = handle - base;
        ((off / 0x1000) as usize, ((off % 0x1000) / 0x10) as usize)
    }

    fn classes_of(&self, image: u64) -> Vec<usize> {
        let i = ((image - IMAGES) / 0x100) as usize;
        (0..self.classes.len())
            .filter(|&c| self.classes[c].image == i)
            .collect()
    }

    fn next_in(&self, iter: u64, count: usize, handle: impl Fn(usize) -> u64) -> u64 {
        let i = read_u64(&self.mem, iter).unwrap() as usize;
        if i < count {
            self.mem.poke(iter, &(i as u64 + 1).to_le_bytes());
            handle(i)
        } else {
            0
        }
    }

    fn call(&self, name: &str, a: [u64; 4]) -> u64 {
        let class = |h: u64| &self.classes[self.class_index(h).expect("a class handle")];
        let field = |h: u64| {
            let (c, j) = Self::member(h, FIELDS);
            &self.classes[c].fields[j]
        };
        let method = |h: u64, base: u64| {
            let (c, k) = Self::member(h, base);
            &self.classes[c].methods[k]
        };
        let name = name
            .strip_prefix("mono_")
            .or_else(|| name.strip_prefix("il2cpp_"))
            .unwrap_or(name);
        match name {
            "get_root_domain" | "domain_get" => DOMAIN,
            "thread_attach" => {
                assert_eq!(a[0], DOMAIN, "attach gets the domain");
                THREAD
            }
            "thread_detach" => {
                assert_eq!(a[0], THREAD, "detach gets the thread");
                0
            }
            "domain_get_assemblies" => {
                self.mem
                    .poke(a[1], &(self.images.len() as u64).to_le_bytes());
                ASSEMBLY_LIST
            }
            "assembly_foreach" => {
                // a[0] is the routine's collect callback; do what it does.
                let list = a[1];
                for i in 0..self.images.len() {
                    let n = read_u64(&self.mem, list).unwrap();
                    let cap = read_u64(&self.mem, list + 8).unwrap();
                    if n < cap {
                        self.mem.poke(
                            list + 16 + 8 * n,
                            &(ASSEMBLIES + i as u64 * 0x100).to_le_bytes(),
                        );
                        self.mem.poke(list, &(n + 1).to_le_bytes());
                    }
                }
                0
            }
            "assembly_get_image" => IMAGES + (a[0] - ASSEMBLIES),
            "image_get_name" => self.string(&self.images[((a[0] - IMAGES) / 0x100) as usize]),
            "image_get_class_count" => self.classes_of(a[0]).len() as u64,
            "image_get_class" => self
                .classes_of(a[0])
                .get(a[1] as usize)
                .map_or(0, |&c| class_handle(c)),
            "image_get_table_rows" => {
                assert_eq!(a[1], 2, "the TypeDef table");
                GARBAGE | (self.classes_of(a[0]).len() as u64 + 1)
            }
            "class_get" => {
                let row = (a[1] & 0xFF_FFFF) as usize;
                if row < 2 {
                    return 0; // <Module>
                }
                self.classes_of(a[0])
                    .get(row - 2)
                    .map_or(0, |&c| class_handle(c))
            }
            "class_get_name" => self.string(&class(a[0]).name),
            "class_get_namespace" => self.string(&class(a[0]).namespace),
            "class_get_parent" => class(a[0]).parent.map_or(0, class_handle),
            "class_get_nesting_type" | "class_get_declaring_type" => {
                class(a[0]).declaring.map_or(0, class_handle)
            }
            "class_get_image" => IMAGES + class(a[0]).image as u64 * 0x100,
            "class_is_valuetype" => GARBAGE | u64::from(class(a[0]).valuetype),
            "class_get_fields" => {
                let c = self.class_index(a[0]).unwrap();
                self.next_in(a[1], self.classes[c].fields.len(), |j| {
                    FIELDS + c as u64 * 0x1000 + j as u64 * 0x10
                })
            }
            "class_get_methods" => {
                let c = self.class_index(a[0]).unwrap();
                self.next_in(a[1], self.classes[c].methods.len(), |k| {
                    METHODS + c as u64 * 0x1000 + k as u64 * 0x10
                })
            }
            "class_from_mono_type" | "class_from_type" => {
                let (c, j) = Self::member(a[0], FIELD_TYPES);
                self.classes[c].fields[j].type_class.map_or(0, class_handle)
            }
            "field_get_name" => self.string(&field(a[0]).name),
            "field_get_offset" => {
                let off = u64::from(field(a[0]).offset);
                match self.backend {
                    Backend::Mono => GARBAGE | off,
                    Backend::Il2cpp => off,
                }
            }
            "field_get_flags" => GARBAGE | 0x6 | if field(a[0]).is_static { 0x10 } else { 0 },
            "field_get_type" => FIELD_TYPES + (a[0] - FIELDS),
            "type_get_name" => {
                let name = if a[0] >= RETURN_TYPES {
                    method(a[0] - RETURN_TYPES + METHODS, METHODS)
                        .returns
                        .clone()
                } else {
                    field(a[0] - FIELD_TYPES + FIELDS).type_name.clone()
                };
                self.string(&name)
            }
            "free" => {
                self.frees.fetch_add(1, Ordering::SeqCst);
                0
            }
            "method_get_name" => self.string(&method(a[0], METHODS).name),
            "method_get_flags" => {
                self.mem.poke(a[1], &0x20u32.to_le_bytes());
                GARBAGE
                    | 0x6
                    | if method(a[0], METHODS).is_static {
                        0x10
                    } else {
                        0
                    }
            }
            "method_get_param_count" => 0xAB00 | u64::from(method(a[0], METHODS).params),
            "method_get_return_type" => RETURN_TYPES + (a[0] - METHODS),
            "method_signature" => SIGNATURES + (a[0] - METHODS),
            "signature_get_param_count" => {
                GARBAGE | u64::from(method(a[0] - SIGNATURES + METHODS, METHODS).params)
            }
            "signature_get_return_type" => RETURN_TYPES + (a[0] - SIGNATURES),
            "compile_method" => method(a[0], METHODS).code,
            "class_vtable" => {
                assert_eq!(a[0], DOMAIN, "vtables are per domain");
                vtable_handle(self.class_index(a[1]).unwrap())
            }
            "vtable_get_static_field_data" => static_data(((a[0] - VTABLES) / 0x100) as usize),
            "class_get_static_field_data" => static_data(self.class_index(a[0]).unwrap()),
            "field_static_get_value" => {
                let (c, j) = Self::member(a[0], FIELDS);
                let at = static_data(c) + u64::from(self.classes[c].fields[j].offset);
                let v = read_u64(&self.mem, at).unwrap();
                self.mem.poke(a[1], &v.to_le_bytes());
                0
            }
            other => panic!("the fake runtime doesn't know {other}"),
        }
    }
}

impl MemorySource for FakeRuntime {
    fn regions(&self) -> Result<Vec<Region>, String> {
        self.mem.regions()
    }
    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        self.mem.read(addr, buf)
    }
    fn write(&self, addr: u64, data: &[u8]) -> Result<(), String> {
        self.mem.write(addr, data)
    }
}

impl Executor for FakeRuntime {
    fn alloc(&self, size: usize, executable: bool) -> Result<u64, String> {
        let size = size.max(8);
        let at = self.next_alloc.fetch_add(
            (size as u64).div_ceil(0x1_0000) * 0x1_0000,
            Ordering::SeqCst,
        );
        self.mem.add_region(at, vec![0u8; size], true, executable);
        self.allocs.lock().unwrap().insert(at, size);
        Ok(at)
    }

    fn free(&self, addr: u64) {
        // Regions can't be removed; clear it so scans don't see old data.
        if let Some(size) = self.allocs.lock().unwrap().remove(&addr) {
            self.mem.poke(addr, &vec![0u8; size]);
        }
    }

    fn run_thread(&self, _start: u64, param: u64, _timeout: Duration) -> Result<(), String> {
        self.threads.fetch_add(1, Ordering::SeqCst);
        let get = |at: u64| read_u64(&self.mem, param + at).unwrap();
        let name = |f: u64| {
            self.funcs
                .get(&f)
                .unwrap_or_else(|| panic!("{f:#x} isn't an exported function"))
                .clone()
        };
        let mut domain = 0;
        if get(0x08) != 0 {
            domain = self.call(&name(get(0x08)), [0; 4]);
            self.mem.poke(param + 0x20, &domain.to_le_bytes());
        }
        if get(0x10) != 0 {
            let thread = self.call(&name(get(0x10)), [domain, 0, 0, 0]);
            self.mem.poke(param + 0x28, &thread.to_le_bytes());
        }
        for i in 0..get(0) {
            let e = 0x40 + 0x30 * i;
            let args = [get(e + 8), get(e + 0x10), get(e + 0x18), get(e + 0x20)];
            let r = self.call(&name(get(e)), args);
            self.mem.poke(param + e + 0x28, &r.to_le_bytes());
        }
        if get(0x18) != 0 {
            self.call(&name(get(0x18)), [get(0x28), 0, 0, 0]);
        }
        self.mem.poke(param + 0x30, &1u64.to_le_bytes());
        Ok(())
    }
}
