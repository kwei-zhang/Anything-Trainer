//! The Unity route: find values and code by the names in the game's C#
//! scripts instead of by scanning.
//!
//! Both of Unity's scripting backends export a C API from their DLL: Mono
//! (`mono_*` in `mono-2.0-bdwgc.dll`) and IL2CPP (`il2cpp_*` in
//! `GameAssembly.dll`). The trainer calls it from a short-lived thread in the
//! game (see [`batch`]) to list classes, fields and methods, and to learn
//! where static fields, objects and compiled methods are. Field offsets and
//! method addresses come from the runtime itself, so they are right for
//! every game version, and saved cheats find them again by name.
//!
//! 64-bit games only.

pub mod batch;
pub mod fake;

use std::cell::RefCell;
use std::collections::HashMap;

use serde::Serialize;

pub use crate::symbols::{Class, ClassInfo, Field, Hit, Index, Located, Method, value_type_of};
pub use batch::{Arg, Batch, Executor, Output, Prologue};

use crate::exports::exports;
use crate::memory::{Locator, Module, read_u64};
use crate::scanner::{Condition, Scan, ScanOptions};
use crate::value::ValueType;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Backend {
    Mono,
    Il2cpp,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Backend::Mono => "Mono",
            Backend::Il2cpp => "IL2CPP",
        }
    }
}

const MONO_DLLS: [&str; 4] = [
    "mono-2.0-bdwgc.dll",
    "mono-2.0-sgen.dll",
    "mono-2.0.dll",
    "mono.dll",
];
const IL2CPP_DLL: &str = "GameAssembly.dll";

/// The scripting runtime loaded in the game, if it is a Unity game.
pub fn detect(modules: &[Module]) -> Option<(Backend, &Module)> {
    if let Some(m) = modules
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(IL2CPP_DLL))
    {
        return Some((Backend::Il2cpp, m));
    }
    MONO_DLLS.iter().find_map(|dll| {
        modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(dll))
            .map(|m| (Backend::Mono, m))
    })
}

/// Assemblies that come with .NET or Unity rather than the game.
const LIBRARY_PREFIXES: [&str; 14] = [
    "mscorlib",
    "system",
    "mono.",
    "unity.",
    "unityengine",
    "netstandard",
    "microsoft.",
    "newtonsoft.",
    "nunit",
    "dotween",
    "sirenix.",
    "rewired",
    "il2cpp",
    "__generated",
];

/// Whether an assembly is part of the game itself.
pub fn is_game_assembly(name: &str) -> bool {
    let n = name.to_lowercase();
    !LIBRARY_PREFIXES.iter().any(|p| n.starts_with(p))
}

/// Runtime functions the route uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum F {
    Domain,
    Attach,
    Detach,
    ImageName,
    ClassName,
    ClassNamespace,
    ClassParent,
    ClassDeclaring,
    ClassImage,
    ClassFields,
    ClassMethods,
    ClassIsValueType,
    ClassFromType,
    FieldName,
    FieldOffset,
    FieldFlags,
    FieldType,
    TypeName,
    Free,
    MethodName,
    MethodFlags,
    // Mono only
    AssemblyForeach,
    AssemblyImage,
    ImageTableRows,
    ClassGet,
    MethodSignature,
    SignatureParamCount,
    SignatureReturnType,
    CompileMethod,
    ClassVtable,
    VtableStaticData,
    // IL2CPP only
    DomainAssemblies,
    ImageClassCount,
    ImageClass,
    MethodParamCount,
    MethodReturnType,
    ClassStaticData,
    FieldStaticGetValue,
}

const ALL: [F; 38] = [
    F::Domain,
    F::Attach,
    F::Detach,
    F::ImageName,
    F::ClassName,
    F::ClassNamespace,
    F::ClassParent,
    F::ClassDeclaring,
    F::ClassImage,
    F::ClassFields,
    F::ClassMethods,
    F::ClassIsValueType,
    F::ClassFromType,
    F::FieldName,
    F::FieldOffset,
    F::FieldFlags,
    F::FieldType,
    F::TypeName,
    F::Free,
    F::MethodName,
    F::MethodFlags,
    F::AssemblyForeach,
    F::AssemblyImage,
    F::ImageTableRows,
    F::ClassGet,
    F::MethodSignature,
    F::SignatureParamCount,
    F::SignatureReturnType,
    F::CompileMethod,
    F::ClassVtable,
    F::VtableStaticData,
    F::DomainAssemblies,
    F::ImageClassCount,
    F::ImageClass,
    F::MethodParamCount,
    F::MethodReturnType,
    F::ClassStaticData,
    F::FieldStaticGetValue,
];

impl F {
    /// The exported name, or None if the backend doesn't use this function.
    fn name(self, backend: Backend) -> Option<&'static str> {
        let (mono, il2cpp) = match self {
            F::Domain => ("mono_get_root_domain", "il2cpp_domain_get"),
            F::Attach => ("mono_thread_attach", "il2cpp_thread_attach"),
            F::Detach => ("mono_thread_detach", "il2cpp_thread_detach"),
            F::ImageName => ("mono_image_get_name", "il2cpp_image_get_name"),
            F::ClassName => ("mono_class_get_name", "il2cpp_class_get_name"),
            F::ClassNamespace => ("mono_class_get_namespace", "il2cpp_class_get_namespace"),
            F::ClassParent => ("mono_class_get_parent", "il2cpp_class_get_parent"),
            F::ClassDeclaring => (
                "mono_class_get_nesting_type",
                "il2cpp_class_get_declaring_type",
            ),
            F::ClassImage => ("mono_class_get_image", "il2cpp_class_get_image"),
            F::ClassFields => ("mono_class_get_fields", "il2cpp_class_get_fields"),
            F::ClassMethods => ("mono_class_get_methods", "il2cpp_class_get_methods"),
            F::ClassIsValueType => ("mono_class_is_valuetype", "il2cpp_class_is_valuetype"),
            F::ClassFromType => ("mono_class_from_mono_type", "il2cpp_class_from_type"),
            F::FieldName => ("mono_field_get_name", "il2cpp_field_get_name"),
            F::FieldOffset => ("mono_field_get_offset", "il2cpp_field_get_offset"),
            F::FieldFlags => ("mono_field_get_flags", "il2cpp_field_get_flags"),
            F::FieldType => ("mono_field_get_type", "il2cpp_field_get_type"),
            F::TypeName => ("mono_type_get_name", "il2cpp_type_get_name"),
            F::Free => ("mono_free", "il2cpp_free"),
            F::MethodName => ("mono_method_get_name", "il2cpp_method_get_name"),
            F::MethodFlags => ("mono_method_get_flags", "il2cpp_method_get_flags"),
            F::AssemblyForeach => ("mono_assembly_foreach", ""),
            F::AssemblyImage => ("mono_assembly_get_image", "il2cpp_assembly_get_image"),
            F::ImageTableRows => ("mono_image_get_table_rows", ""),
            F::ClassGet => ("mono_class_get", ""),
            F::MethodSignature => ("mono_method_signature", ""),
            F::SignatureParamCount => ("mono_signature_get_param_count", ""),
            F::SignatureReturnType => ("mono_signature_get_return_type", ""),
            F::CompileMethod => ("mono_compile_method", ""),
            F::ClassVtable => ("mono_class_vtable", ""),
            F::VtableStaticData => ("mono_vtable_get_static_field_data", ""),
            F::DomainAssemblies => ("", "il2cpp_domain_get_assemblies"),
            F::ImageClassCount => ("", "il2cpp_image_get_class_count"),
            F::ImageClass => ("", "il2cpp_image_get_class"),
            F::MethodParamCount => ("", "il2cpp_method_get_param_count"),
            F::MethodReturnType => ("", "il2cpp_method_get_return_type"),
            F::ClassStaticData => ("", "il2cpp_class_get_static_field_data"),
            F::FieldStaticGetValue => ("", "il2cpp_field_static_get_value"),
        };
        let name = match backend {
            Backend::Mono => mono,
            Backend::Il2cpp => il2cpp,
        };
        (!name.is_empty()).then_some(name)
    }

    /// Missing in some Unity versions; the route works around them.
    fn optional(self) -> bool {
        matches!(
            self,
            F::Free | F::ClassDeclaring | F::ClassStaticData | F::Detach
        )
    }
}

/// Every export a backend needs, for building fake runtimes in tests.
pub fn required_exports(backend: Backend) -> Vec<&'static str> {
    ALL.iter().filter_map(|f| f.name(backend)).collect()
}

const FIELD_STATIC: u64 = 0x10;
const FIELD_LITERAL: u64 = 0x40;
const METHOD_STATIC: u64 = 0x10;
/// Size of an object's header (class or vtable pointer, then the monitor).
pub const OBJECT_HEADER: u32 = 0x10;
/// Most fields or methods listed for one class.
const MAX_MEMBERS: usize = 4096;
/// Longest class or field name read.
const MAX_NAME: usize = 1024;

/// Where a field path starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    /// The first field is a static field of the class.
    Static,
    /// The first field belongs to an object of the class: the one at this
    /// address, or else the only one alive.
    Instance(Option<u64>),
}

/// A connection to the game's scripting runtime. Create it for a piece of
/// work and drop it afterwards; it holds a little memory in the game.
pub struct Runtime<'a> {
    exec: &'a dyn Executor,
    backend: Backend,
    module: String,
    funcs: HashMap<F, u64>,
    code: u64,
    domain: u64,
    names: RefCell<HashMap<u64, Vec<u8>>>,
}

impl Drop for Runtime<'_> {
    fn drop(&mut self) {
        self.exec.free(self.code);
    }
}

fn mask32(v: u64) -> u64 {
    v & 0xFFFF_FFFF
}

impl<'a> Runtime<'a> {
    /// Connect to the runtime of the game behind `exec`.
    pub fn new(exec: &'a dyn Executor, modules: &[Module]) -> Result<Runtime<'a>, String> {
        let (backend, module) = detect(modules)
            .ok_or("This game doesn't have Unity's Mono or IL2CPP runtime loaded.")?;
        let table = exports(exec, module)?;
        let mut funcs = HashMap::new();
        for f in ALL {
            let Some(name) = f.name(backend) else {
                continue;
            };
            match table.get(name) {
                Some(addr) => {
                    funcs.insert(f, *addr);
                }
                None if f.optional() => {}
                None => {
                    return Err(format!(
                        "{} doesn't export {name}, so this Unity version isn't supported by the Unity route. Use the scan route instead.",
                        module.name
                    ));
                }
            }
        }
        let stub = batch::stub();
        let code = exec.alloc(stub.code.len(), true)?;
        if let Err(e) = exec.write(code, &stub.code) {
            exec.free(code);
            return Err(e);
        }
        let mut rt = Runtime {
            exec,
            backend,
            module: module.name.clone(),
            funcs,
            code,
            domain: 0,
            names: RefCell::new(HashMap::new()),
        };
        rt.domain = rt.run(&Batch::new())?.domain;
        if rt.domain == 0 {
            return Err(
                "The game's scripting runtime isn't ready yet. Try again once the game shows its menu."
                    .into(),
            );
        }
        Ok(rt)
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// The runtime's DLL, like GameAssembly.dll.
    pub fn module(&self) -> &str {
        &self.module
    }

    fn f(&self, f: F) -> Result<u64, String> {
        self.funcs.get(&f).copied().ok_or_else(|| {
            format!(
                "{} doesn't export {}.",
                self.module,
                f.name(self.backend).unwrap_or("that function")
            )
        })
    }

    fn run(&self, b: &Batch) -> Result<Output, String> {
        let prologue = Prologue {
            domain: self.f(F::Domain)?,
            attach: self.f(F::Attach)?,
            detach: self.funcs.get(&F::Detach).copied().unwrap_or(0),
        };
        batch::run(self.exec, self.code, prologue, b)
    }

    /// Call `f(item[0], item[1])` for every item; with `scratch`, the second
    /// argument is instead a shared 8-byte buffer.
    fn bulk(&self, f: F, items: &[[u64; 2]], scratch: bool) -> Result<Vec<u64>, String> {
        let func = self.f(f)?;
        let mut out = Vec::with_capacity(items.len());
        for chunk in items.chunks(batch::MAX_CALLS) {
            let mut b = Batch::new();
            let s = scratch.then(|| b.buffer(vec![0; 8]));
            for item in chunk {
                let second = s.unwrap_or(Arg::Int(item[1]));
                b.call(func, &[Arg::Int(item[0]), second]);
            }
            out.extend(self.run(&b)?.results);
        }
        Ok(out)
    }

    fn map(&self, f: F, items: &[u64]) -> Result<Vec<u64>, String> {
        let items: Vec<[u64; 2]> = items.iter().map(|&i| [i, 0]).collect();
        self.bulk(f, &items, false)
    }

    /// Run an iterator function `f(obj, &iter)` to its end for every object.
    fn iterate(&self, f: F, objs: &[u64]) -> Result<Vec<Vec<u64>>, String> {
        let func = self.f(f)?;
        let mut out = vec![Vec::new(); objs.len()];
        let mut pending: Vec<(usize, u64)> = (0..objs.len()).map(|i| (i, 0)).collect();
        let mut round = 16usize;
        while !pending.is_empty() {
            let mut next = Vec::new();
            for chunk in pending.chunks((batch::MAX_CALLS / round).max(1)) {
                let mut b = Batch::new();
                for &(i, iter) in chunk {
                    let state = b.buffer(iter.to_le_bytes().to_vec());
                    for _ in 0..round {
                        b.call(func, &[Arg::Int(objs[i]), state]);
                    }
                }
                let o = self.run(&b)?;
                for (k, &(i, _)) in chunk.iter().enumerate() {
                    let results = &o.results[k * round..(k + 1) * round];
                    let n = results.iter().position(|&r| r == 0).unwrap_or(round);
                    out[i].extend_from_slice(&results[..n]);
                    if n == round && out[i].len() < MAX_MEMBERS {
                        let iter = u64::from_le_bytes(o.buffers[k][..8].try_into().unwrap());
                        next.push((i, iter));
                    }
                }
            }
            pending = next;
            round = (round * 4).min(1024);
        }
        Ok(out)
    }

    /// Read NUL-terminated strings, caching the pages they are on for this
    /// call only: the runtime may write new strings between calls.
    fn strings(&self, ptrs: &[u64]) -> Vec<String> {
        self.names.borrow_mut().clear();
        let out = ptrs.iter().map(|&p| self.string(p)).collect();
        self.names.borrow_mut().clear();
        out
    }

    fn string(&self, ptr: u64) -> String {
        if ptr == 0 {
            return String::new();
        }
        let mut bytes = Vec::new();
        let mut at = ptr;
        while bytes.len() < MAX_NAME {
            let page = at & !0xFFF;
            let mut cache = self.names.borrow_mut();
            let data = cache.entry(page).or_insert_with(|| {
                let mut buf = vec![0u8; 0x1000];
                if self.exec.read(page, &mut buf).is_ok() {
                    return buf;
                }
                // The page may be partly readable; fall back to small reads.
                let mut small = Vec::new();
                let mut b = [0u8; 64];
                let mut a = at;
                while a < page + 0x1000 && self.exec.read(a, &mut b).is_ok() {
                    small.extend_from_slice(&b);
                    a += 64;
                }
                let mut buf = vec![0u8; (at - page) as usize];
                buf.extend(small);
                buf
            });
            let start = (at - page) as usize;
            if start >= data.len() {
                break;
            }
            let rest = &data[start..];
            match rest.iter().position(|&b| b == 0) {
                Some(n) => {
                    bytes.extend_from_slice(&rest[..n]);
                    break;
                }
                None => {
                    bytes.extend_from_slice(rest);
                    at = page + 0x1000;
                }
            }
        }
        bytes.truncate(MAX_NAME);
        String::from_utf8_lossy(&bytes).to_string()
    }

    /// Every loaded assembly's image, with its name.
    pub fn images(&self) -> Result<Vec<(u64, String)>, String> {
        let assemblies = match self.backend {
            Backend::Il2cpp => {
                let mut b = Batch::new();
                let size = b.buffer(vec![0; 8]);
                b.call(self.f(F::DomainAssemblies)?, &[Arg::Int(self.domain), size]);
                let o = self.run(&b)?;
                let n = u64::from_le_bytes(o.buffers[0][..8].try_into().unwrap()) as usize;
                if o.results[0] == 0 || n == 0 || n > 10_000 {
                    return Err("The game's runtime listed no assemblies.".into());
                }
                let mut raw = vec![0u8; n * 8];
                self.exec.read(o.results[0], &mut raw)?;
                raw.chunks(8)
                    .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                    .collect::<Vec<_>>()
            }
            Backend::Mono => {
                const CAP: usize = 4096;
                let mut b = Batch::new();
                let mut list = vec![0u8; 16 + 8 * CAP];
                list[8..16].copy_from_slice(&(CAP as u64).to_le_bytes());
                let list = b.buffer(list);
                let collect = self.code + batch::stub().collect as u64;
                b.call(self.f(F::AssemblyForeach)?, &[Arg::Int(collect), list]);
                let o = self.run(&b)?;
                let raw = &o.buffers[0];
                let n = (u64::from_le_bytes(raw[..8].try_into().unwrap()) as usize).min(CAP);
                (0..n)
                    .map(|i| u64::from_le_bytes(raw[16 + 8 * i..24 + 8 * i].try_into().unwrap()))
                    .collect()
            }
        };
        let images = self.map(F::AssemblyImage, &assemblies)?;
        let images: Vec<u64> = images.into_iter().filter(|&i| i != 0).collect();
        let names = self.strings(&self.map(F::ImageName, &images)?);
        Ok(images.into_iter().zip(names).collect())
    }

    /// The images whose name matches `assembly` (with or without ".dll"),
    /// or the game's own images when `assembly` is None.
    fn images_for(&self, assembly: Option<&str>) -> Result<Vec<(u64, String)>, String> {
        let all = self.images()?;
        let want = assembly.map(|a| a.trim().trim_end_matches(".dll").to_lowercase());
        let picked: Vec<(u64, String)> = all
            .iter()
            .filter(|(_, n)| match &want {
                Some(w) => n.trim_end_matches(".dll").to_lowercase() == *w,
                None => is_game_assembly(n),
            })
            .cloned()
            .collect();
        if picked.is_empty() {
            let names: Vec<&str> = all.iter().map(|(_, n)| n.as_str()).take(30).collect();
            return Err(match assembly {
                Some(a) => format!(
                    "The game has no assembly called {a}. Loaded: {}.",
                    names.join(", ")
                ),
                None => "The game has no assemblies of its own loaded yet.".into(),
            });
        }
        Ok(picked)
    }

    /// The classes defined in `images`.
    pub fn classes(&self, images: &[(u64, String)]) -> Result<Vec<ClassInfo>, String> {
        let mut ptrs = match self.backend {
            Backend::Il2cpp => {
                let ids: Vec<u64> = images.iter().map(|(p, _)| *p).collect();
                let counts = self.map(F::ImageClassCount, &ids)?;
                let items: Vec<[u64; 2]> = ids
                    .iter()
                    .zip(&counts)
                    .flat_map(|(&img, &n)| (0..n.min(200_000)).map(move |i| [img, i]))
                    .collect();
                self.bulk(F::ImageClass, &items, false)?
            }
            Backend::Mono => {
                const TYPEDEF: u64 = 2;
                let items: Vec<[u64; 2]> = images.iter().map(|(p, _)| [*p, TYPEDEF]).collect();
                let rows = self.bulk(F::ImageTableRows, &items, false)?;
                let items: Vec<[u64; 2]> = images
                    .iter()
                    .zip(&rows)
                    .flat_map(|((img, _), &n)| {
                        (1..=mask32(n).min(200_000)).map(move |i| [*img, 0x0200_0000 | i])
                    })
                    .collect();
                self.bulk(F::ClassGet, &items, false)?
            }
        };
        ptrs.retain(|&p| p != 0);
        ptrs.dedup();
        let mut classes = self.describe(&ptrs)?;
        classes.retain(|c| !c.name.starts_with('<') && !c.name.is_empty());
        Ok(classes)
    }

    /// Names, parents and images of classes.
    fn describe(&self, ptrs: &[u64]) -> Result<Vec<ClassInfo>, String> {
        let names = self.strings(&self.map(F::ClassName, ptrs)?);
        let spaces = self.strings(&self.map(F::ClassNamespace, ptrs)?);
        let parents = self.map(F::ClassParent, ptrs)?;
        let declaring = if self.funcs.contains_key(&F::ClassDeclaring) {
            self.map(F::ClassDeclaring, ptrs)?
        } else {
            vec![0; ptrs.len()]
        };
        let image_ptrs = self.map(F::ClassImage, ptrs)?;
        let mut unique: Vec<u64> = image_ptrs.clone();
        unique.sort_unstable();
        unique.dedup();
        let image_names: HashMap<u64, String> = unique
            .iter()
            .copied()
            .zip(self.strings(&self.map(F::ImageName, &unique)?))
            .collect();

        let index: HashMap<u64, usize> = ptrs.iter().enumerate().map(|(i, &p)| (p, i)).collect();
        // Nested classes: "Outer+Inner", with the outer class's namespace.
        let full = |mut i: usize| {
            let mut name = names[i].clone();
            let mut space = spaces[i].clone();
            for _ in 0..8 {
                let Some(&outer) = index.get(&declaring[i]) else {
                    break;
                };
                name = format!("{}+{name}", names[outer]);
                space = spaces[outer].clone();
                i = outer;
            }
            (space, name)
        };
        Ok(ptrs
            .iter()
            .enumerate()
            .map(|(i, &ptr)| {
                let (namespace, name) = full(i);
                ClassInfo {
                    ptr,
                    image: image_names.get(&image_ptrs[i]).cloned().unwrap_or_default(),
                    namespace,
                    name,
                    parent: parents[i],
                }
            })
            .collect())
    }

    /// Fields of each class (declared there, not inherited).
    pub fn fields(&self, classes: &[u64]) -> Result<Vec<Vec<Field>>, String> {
        let lists = self.iterate(F::ClassFields, classes)?;
        let all: Vec<u64> = lists.iter().flatten().copied().collect();
        let names = self.strings(&self.map(F::FieldName, &all)?);
        let offsets = self.map(F::FieldOffset, &all)?;
        let flags = self.map(F::FieldFlags, &all)?;
        let types = self.map(F::FieldType, &all)?;
        let type_names = self.type_names(&types)?;
        let mut fields = all.iter().enumerate().map(|(i, &ptr)| {
            let flags = mask32(flags[i]);
            let offset = match self.backend {
                Backend::Mono => mask32(offsets[i]),
                Backend::Il2cpp => offsets[i],
            };
            Field {
                ptr,
                name: names[i].clone(),
                type_name: type_names[i].clone(),
                type_ptr: types[i],
                // Thread-local statics report -1; constants have no storage.
                offset: (flags & FIELD_LITERAL == 0 && offset < 0x7FFF_FFFF)
                    .then_some(offset as u32),
                is_static: flags & FIELD_STATIC != 0,
            }
        });
        Ok(lists
            .iter()
            .map(|l| fields.by_ref().take(l.len()).collect())
            .collect())
    }

    /// Names of runtime types, freeing the runtime's copies.
    fn type_names(&self, types: &[u64]) -> Result<Vec<String>, String> {
        let ptrs = self.map(F::TypeName, types)?;
        let names = self.strings(&ptrs);
        if self.funcs.contains_key(&F::Free) {
            let owned: Vec<u64> = ptrs.into_iter().filter(|&p| p != 0).collect();
            self.map(F::Free, &owned)?;
        }
        Ok(names)
    }

    /// Methods of each class (declared there, not inherited).
    pub fn methods(&self, classes: &[u64]) -> Result<Vec<Vec<Method>>, String> {
        let lists = self.iterate(F::ClassMethods, classes)?;
        let all: Vec<u64> = lists.iter().flatten().copied().collect();
        let names = self.strings(&self.map(F::MethodName, &all)?);
        let items: Vec<[u64; 2]> = all.iter().map(|&m| [m, 0]).collect();
        let flags = self.bulk(F::MethodFlags, &items, true)?;
        let (params, returns) = match self.backend {
            Backend::Il2cpp => {
                let params: Vec<u64> = self
                    .map(F::MethodParamCount, &all)?
                    .into_iter()
                    .map(|p| p & 0xFF)
                    .collect();
                (params, self.map(F::MethodReturnType, &all)?)
            }
            Backend::Mono => {
                let sigs = self.map(F::MethodSignature, &all)?;
                let params = self
                    .map(F::SignatureParamCount, &sigs)?
                    .into_iter()
                    .map(mask32)
                    .collect();
                (params, self.map(F::SignatureReturnType, &sigs)?)
            }
        };
        let return_names = self.type_names(&returns)?;
        let mut methods = all.iter().enumerate().map(|(i, &ptr)| Method {
            ptr,
            name: names[i].clone(),
            params: params[i] as u32,
            returns: return_names[i].clone(),
            is_static: mask32(flags[i]) & METHOD_STATIC != 0,
        });
        Ok(lists
            .iter()
            .map(|l| methods.by_ref().take(l.len()).collect())
            .collect())
    }

    /// Every class of the game's own assemblies, with fields and methods.
    pub fn index(&self) -> Result<Index, String> {
        let images = self.images_for(None)?;
        let infos = self.classes(&images)?;
        let ptrs: Vec<u64> = infos.iter().map(|c| c.ptr).collect();
        let fields = self.fields(&ptrs)?;
        let methods = self.methods(&ptrs)?;
        Ok(Index {
            classes: infos
                .into_iter()
                .zip(fields)
                .zip(methods)
                .map(|((info, fields), methods)| Class {
                    info,
                    fields,
                    methods,
                })
                .collect(),
        })
    }

    /// The class called `name` ("Namespace.Class" or "Class") in `assembly`,
    /// or in the game's own assemblies.
    pub fn find_class(&self, assembly: Option<&str>, name: &str) -> Result<ClassInfo, String> {
        let images = self.images_for(assembly)?;
        let classes = self.classes(&images)?;
        let mut found: Vec<&ClassInfo> = classes
            .iter()
            .filter(|c| c.full_name().eq_ignore_ascii_case(name.trim()))
            .collect();
        if found.is_empty() {
            found = classes.iter().filter(|c| c.is_named(name)).collect();
        }
        match found.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(format!(
                "There is no class called {name}{}.",
                assembly.map(|a| format!(" in {a}")).unwrap_or_default()
            )),
            many => Err(format!(
                "{name} could be {}. Use the full name.",
                many.iter()
                    .map(|c| format!("{} [{}]", c.full_name(), c.image))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// `class` and its base classes, nearest first.
    pub fn lineage(&self, class: u64) -> Result<Vec<ClassInfo>, String> {
        let mut ptrs = vec![class];
        for _ in 0..32 {
            let parent = self.map(F::ClassParent, &[*ptrs.last().unwrap()])?[0];
            if parent == 0 {
                break;
            }
            ptrs.push(parent);
        }
        self.describe(&ptrs)
    }

    /// A class's fields including inherited ones, nearest class first.
    pub fn all_fields(&self, class: u64) -> Result<Vec<(ClassInfo, Field)>, String> {
        let lineage = self.lineage(class)?;
        let ptrs: Vec<u64> = lineage.iter().map(|c| c.ptr).collect();
        let fields = self.fields(&ptrs)?;
        Ok(lineage
            .into_iter()
            .zip(fields)
            .flat_map(|(c, fs)| fs.into_iter().map(move |f| (c.clone(), f)))
            .collect())
    }

    /// The field called `name` in `class` or a base class.
    pub fn field_named(&self, class: &ClassInfo, name: &str) -> Result<Field, String> {
        let fields = self.all_fields(class.ptr)?;
        fields
            .iter()
            .find(|(_, f)| f.name == name)
            .or_else(|| fields.iter().find(|(_, f)| f.is_named(name)))
            .map(|(_, f)| f.clone())
            .ok_or_else(|| {
                let names: Vec<&str> = fields
                    .iter()
                    .map(|(_, f)| f.display_name())
                    .take(40)
                    .collect();
                format!(
                    "{} has no field called {name}. Its fields: {}.",
                    class.full_name(),
                    names.join(", ")
                )
            })
    }

    /// The class of a field's type, and whether it is a struct.
    fn type_class(&self, field: &Field) -> Result<(ClassInfo, bool), String> {
        let class = self.map(F::ClassFromType, &[field.type_ptr])?[0];
        if class == 0 {
            return Err(format!("The type of {} can't be read.", field.name));
        }
        let valuetype = self.map(F::ClassIsValueType, &[class])?[0] & 0xFF != 0;
        let info = self
            .describe(&[class])?
            .pop()
            .ok_or("The field's type can't be read.")?;
        Ok((info, valuetype))
    }

    /// Where `class`'s static fields are stored, if the runtime says.
    pub fn static_data(&self, class: u64) -> Result<Option<u64>, String> {
        let data = match self.backend {
            Backend::Mono => {
                let vtable = self.bulk(F::ClassVtable, &[[self.domain, class]], false)?[0];
                if vtable == 0 {
                    return Err("The runtime couldn't set up the class's static data.".into());
                }
                self.map(F::VtableStaticData, &[vtable])?[0]
            }
            Backend::Il2cpp if self.funcs.contains_key(&F::ClassStaticData) => {
                self.map(F::ClassStaticData, &[class])?[0]
            }
            Backend::Il2cpp => return Ok(None),
        };
        Ok((data != 0).then_some(data))
    }

    /// The 8-byte value of a static field, through the runtime.
    fn static_value(&self, field: u64) -> Result<u64, String> {
        let mut b = Batch::new();
        let out = b.buffer(vec![0; 8]);
        b.call(self.f(F::FieldStaticGetValue)?, &[Arg::Int(field), out]);
        let o = self.run(&b)?;
        Ok(u64::from_le_bytes(o.buffers[0][..8].try_into().unwrap()))
    }

    /// The first 8 bytes of every object of `class`: its class pointer
    /// (IL2CPP) or vtable (Mono).
    pub fn object_header(&self, class: u64) -> Result<u64, String> {
        match self.backend {
            Backend::Il2cpp => Ok(class),
            Backend::Mono => {
                let vtable = self.bulk(F::ClassVtable, &[[self.domain, class]], false)?[0];
                if vtable == 0 {
                    Err("The runtime couldn't set up the class.".into())
                } else {
                    Ok(vtable)
                }
            }
        }
    }

    /// Live objects of exactly `class` (not subclasses), found by scanning
    /// the game's memory for its header. Unity objects that were destroyed
    /// are left out.
    pub fn instances(&self, class: &ClassInfo) -> Result<Vec<u64>, String> {
        let header = self.object_header(class.ptr)?;
        let native = self
            .all_fields(class.ptr)?
            .into_iter()
            .find(|(_, f)| f.name == "m_CachedPtr" && !f.is_static)
            .and_then(|(_, f)| f.offset);
        let mut options = ScanOptions::new(ValueType::U64);
        options.alignment = Some(8);
        let scan = Scan::first(
            self.exec,
            options,
            &Condition::Exact {
                value: header.to_string(),
            },
        )?;
        let regions = self.exec.regions()?;
        let in_image = |a: u64| {
            regions
                .iter()
                .any(|r| r.image && a >= r.base && a < r.end())
        };
        let mut out = Vec::new();
        for hit in scan.hits(0, usize::MAX) {
            let a = hit.addr;
            if in_image(a) || read_u64(self.exec, a + 8).ok() != Some(0) {
                continue;
            }
            if let Some(off) = native
                && read_u64(self.exec, a + u64::from(off)).ok().unwrap_or(0) == 0
            {
                continue;
            }
            out.push(a);
        }
        Ok(out)
    }

    /// Follow `path` (field names) from `root` of `class`.
    pub fn locate(
        &self,
        assembly: Option<&str>,
        class: &str,
        root: Root,
        path: &[String],
    ) -> Result<Located, String> {
        let start = self.find_class(assembly, class)?;
        let (first, rest) = path.split_first().ok_or("The field path is empty.")?;
        let mut field = self.field_named(&start, first)?;
        let locator;
        match root {
            Root::Static => {
                if !field.is_static {
                    return Err(format!(
                        "{}.{first} isn't static; start from an object of the class instead.",
                        start.full_name()
                    ));
                }
                let offset = field
                    .offset
                    .ok_or_else(|| format!("{first} is a constant or thread-local field."))?;
                match self.static_data(start.ptr)? {
                    Some(data) => locator = Locator::fixed(data + u64::from(offset)),
                    None if self.backend == Backend::Il2cpp && !rest.is_empty() => {
                        // No address for static data: take the object the
                        // static field holds right now.
                        let obj = self.static_value(field.ptr)?;
                        if obj == 0 {
                            return Err(format!(
                                "{}.{first} is empty right now (the game hasn't created it yet).",
                                start.full_name()
                            ));
                        }
                        let (holder, _) = self.type_class(&field)?;
                        field = self.field_named(&holder, &rest[0])?;
                        let offset = self.instance_offset(&field)?;
                        locator = Locator {
                            base: obj + u64::from(offset),
                            hops: Vec::new(),
                            pointer_size: 8,
                            guard: Some((obj, read_u64(self.exec, obj)?)),
                            checks: Vec::new(),
                        };
                        return self.walk(start, field, locator, &rest[1..]);
                    }
                    None => {
                        return Err(
                            "This game's runtime doesn't say where static fields are stored; use a path through an object instead."
                                .into(),
                        );
                    }
                }
            }
            Root::Instance(object) => {
                let offset = self.instance_offset(&field)?;
                let obj = match object {
                    Some(o) => o,
                    None => match self.instances(&start)?.as_slice() {
                        [one] => *one,
                        [] => {
                            return Err(format!(
                                "No {} object exists right now. Get to where the game uses it, or start from a static field.",
                                start.full_name()
                            ));
                        }
                        many => {
                            return Err(format!(
                                "{} {} objects exist. Pick one by address, or start from a static field that leads to the right one.",
                                many.len(),
                                start.full_name()
                            ));
                        }
                    },
                };
                locator = Locator {
                    base: obj + u64::from(offset),
                    hops: Vec::new(),
                    pointer_size: 8,
                    guard: Some((obj, read_u64(self.exec, obj)?)),
                    checks: Vec::new(),
                };
            }
        }
        self.walk(start, field, locator, rest)
    }

    fn instance_offset(&self, field: &Field) -> Result<u32, String> {
        if field.is_static {
            return Err(format!(
                "{} is static; start the path from the class instead.",
                field.name
            ));
        }
        field
            .offset
            .ok_or_else(|| format!("{} has no storage.", field.name))
    }

    /// Continue a path: each next field is in the previous field's type.
    fn walk(
        &self,
        start: ClassInfo,
        mut field: Field,
        mut locator: Locator,
        rest: &[String],
    ) -> Result<Located, String> {
        for name in rest {
            let (holder, valuetype) = self.type_class(&field)?;
            let next = self.field_named(&holder, name)?;
            let offset = u64::from(self.instance_offset(&next)?);
            if valuetype {
                // A struct is stored inline; its field offsets count an
                // object header it doesn't have.
                let inner = offset.saturating_sub(u64::from(OBJECT_HEADER));
                match locator.hops.last_mut() {
                    Some(last) => *last += inner,
                    None => locator.base += inner,
                }
            } else {
                locator.hops.push(offset);
            }
            field = next;
        }
        let value_type = field.value_type();
        Ok(Located {
            locator,
            class: start,
            field,
            value_type,
        })
    }

    /// The method called `name` in `class` or a base class, with `params`
    /// parameters when given.
    pub fn find_method(
        &self,
        class: &ClassInfo,
        name: &str,
        params: Option<u32>,
    ) -> Result<(ClassInfo, Method), String> {
        let lineage = self.lineage(class.ptr)?;
        let ptrs: Vec<u64> = lineage.iter().map(|c| c.ptr).collect();
        let methods = self.methods(&ptrs)?;
        for (owner, list) in lineage.iter().zip(&methods) {
            let matching: Vec<&Method> = list
                .iter()
                .filter(|m| m.name.eq_ignore_ascii_case(name.trim()))
                .filter(|m| params.is_none_or(|p| m.params == p))
                .collect();
            match matching.as_slice() {
                [] => continue,
                [one] => return Ok((owner.clone(), (*one).clone())),
                many => {
                    let counts: Vec<String> = many.iter().map(|m| m.params.to_string()).collect();
                    return Err(format!(
                        "{}.{name} has overloads with {} parameters; say which.",
                        owner.full_name(),
                        counts.join(", ")
                    ));
                }
            }
        }
        Err(format!(
            "{} has no method called {name}{}.",
            class.full_name(),
            params
                .map(|p| format!(" with {p} parameters"))
                .unwrap_or_default()
        ))
    }

    /// Where a method's machine code starts. On Mono this compiles the
    /// method if the game hasn't run it yet.
    pub fn method_code(&self, method: &Method) -> Result<u64, String> {
        let code = match self.backend {
            Backend::Il2cpp => read_u64(self.exec, method.ptr)?,
            Backend::Mono => self.map(F::CompileMethod, &[method.ptr])?[0],
        };
        if code == 0 {
            return Err(format!(
                "{} has no compiled code (it may be generic or abstract).",
                method.name
            ));
        }
        Ok(code)
    }
}

#[cfg(test)]
mod tests;
