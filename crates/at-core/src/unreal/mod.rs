//! The Unreal route: read an Unreal Engine game's reflection data (names,
//! objects, classes and their properties) from its memory, find values by
//! name, and follow paths of properties to them.
//!
//! Nothing runs inside the game. The global name table (GNames), object
//! array (GUObjectArray) and world pointer (GWorld) are found by their shape
//! in the game executable's data. The layout of classes and properties,
//! which differs between engine versions and builds, is worked out from
//! objects every Unreal game has: CoreUObject's Class, Struct, Vector and
//! Transform. Works for 64-bit UE4 and UE5 games whose names and objects
//! aren't encrypted.

pub mod fake;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::memory::{Check, Locator, MemorySource, Module, read_u64};
pub use crate::symbols::{Class, ClassInfo, Field, Hit, Index, Located};

// UObject, the same in every UE4 and UE5 shipping build.
const OBJ_FLAGS: u64 = 0x8;
const OBJ_INDEX: u64 = 0xC;
/// Where an object's class pointer is.
pub const OBJ_CLASS: u64 = 0x10;
const OBJ_NAME: u64 = 0x18;
const OBJ_OUTER: u64 = 0x20;
const OBJ_HEADER: usize = 0x28;
/// UField::Next, for properties that are UObjects (before UE 4.25).
const UFIELD_NEXT: u64 = 0x28;

const CHUNK_OBJECTS: u64 = 64 * 1024;
const NAME_CHUNK: u64 = 16 * 1024;
const POOL_BLOCKS: u64 = 8192;
const MAX_OBJECTS: i32 = 0x1000_0000;
const MAX_MEMBERS: usize = 4096;
const MAX_NAME: usize = 1024;
const MAX_DEPTH: usize = 64;
const PAGE: u64 = 0x1000;
/// Most module data read while looking for the globals.
const MAX_DATA: usize = 256 << 20;

// EObjectFlags
const RF_CLASS_DEFAULT_OBJECT: u32 = 0x10;
const RF_ARCHETYPE_OBJECT: u32 = 0x20;
const RF_BEGIN_DESTROYED: u32 = 0x8000;
const RF_FINISH_DESTROYED: u32 = 0x10000;
/// EInternalObjectFlags::Garbage (UE5; unused in UE4).
const GARBAGE: u32 = 1 << 21;

/// Where the game keeps its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameStore {
    /// UE 4.23 and later: FNamePool. `blocks` is the address of its block
    /// pointers; an entry's length is its 2-byte header shifted right by
    /// `len_shift`.
    Pool { blocks: u64, len_shift: u32 },
    /// Earlier: TNameEntryArray. `chunks` is the address of its chunk
    /// pointers; an entry's text is `text` bytes into it.
    Array { chunks: u64, text: u64 },
}

/// Where the game keeps its objects (GUObjectArray's object list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectArray {
    pub at: u64,
    /// In chunks of 64K objects (UE 4.20 and later).
    pub chunked: bool,
    /// Size of one FUObjectItem.
    pub item_size: u64,
}

/// Where things are in this game's memory, worked out once per game run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub module: String,
    pub names: NameStore,
    pub objects: ObjectArray,
    /// GWorld, when found.
    pub world: Option<u64>,
    /// The classes of classes, structs and functions.
    pub class_class: u64,
    pub struct_class: u64,
    pub function_class: u64,
    pub world_class: Option<u64>,
    /// UStruct::SuperStruct.
    pub super_struct: u64,
    /// The first property of a struct (ChildProperties, or Children).
    pub children: u64,
    /// Properties are FFields (UE 4.25 and later), not UObjects.
    pub fields: bool,
    /// A property's class pointer, and the name in that class.
    pub prop_class: u64,
    pub class_name: u64,
    pub prop_name: u64,
    pub prop_next: u64,
    /// FProperty::ElementSize (ArrayDim is just before it).
    pub element_size: u64,
    /// FProperty::Offset_Internal.
    pub prop_offset: u64,
    /// Where a property's own data starts: the struct of a struct
    /// property, the class of an object property, a bool's masks.
    pub prop_size: u64,
    /// Vectors hold doubles (UE5).
    pub doubles: bool,
}

impl Layout {
    /// A rough engine version, from the layout.
    pub fn version(&self) -> &'static str {
        match (self.doubles, self.fields, self.names) {
            (true, _, _) => "UE5",
            (false, true, _) => "UE4.25+",
            (false, false, NameStore::Pool { .. }) => "UE4.23-4.24",
            (false, false, NameStore::Array { .. }) => "UE4 (before 4.23)",
        }
    }
}

/// Where a path starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    /// The current world (GWorld). Survives level changes.
    World,
    /// The only live object of the class, or the given one.
    Instance(Option<u64>),
}

#[derive(Debug, Clone, Copy)]
struct Obj {
    addr: u64,
    class: u64,
    name: u32,
    number: u32,
    outer: u64,
    flags: u32,
    item_flags: u32,
}

impl Obj {
    fn is_live(&self) -> bool {
        self.flags
            & (RF_CLASS_DEFAULT_OBJECT
                | RF_ARCHETYPE_OBJECT
                | RF_BEGIN_DESTROYED
                | RF_FINISH_DESTROYED)
            == 0
            && self.item_flags & GARBAGE == 0
    }
}

struct Objects {
    list: Vec<Obj>,
    at: HashMap<u64, usize>,
}

/// Memory read a page at a time and kept, for data that doesn't change
/// while it is used: names, classes, properties.
struct Pages<'a> {
    mem: &'a dyn MemorySource,
    cache: RefCell<HashMap<u64, Option<Rc<Vec<u8>>>>>,
}

impl<'a> Pages<'a> {
    fn new(mem: &'a dyn MemorySource) -> Self {
        Pages {
            mem,
            cache: RefCell::new(HashMap::new()),
        }
    }

    fn page(&self, page: u64) -> Option<Rc<Vec<u8>>> {
        if let Some(p) = self.cache.borrow().get(&page) {
            return p.clone();
        }
        let mut buf = vec![0u8; PAGE as usize];
        let got = self.mem.read(page, &mut buf).ok().map(|_| Rc::new(buf));
        let mut cache = self.cache.borrow_mut();
        if cache.len() > 64 * 1024 {
            cache.clear();
        }
        cache.insert(page, got.clone());
        got
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), String> {
        let mut done = 0;
        while done < buf.len() {
            let a = addr.wrapping_add(done as u64);
            let page = a & !(PAGE - 1);
            let data = self
                .page(page)
                .ok_or_else(|| format!("cannot read {a:#x}"))?;
            let start = (a - page) as usize;
            let n = (PAGE as usize - start).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&data[start..start + n]);
            done += n;
        }
        Ok(())
    }

    fn u64(&self, addr: u64) -> Result<u64, String> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn u32(&self, addr: u64) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
}

fn le_u64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn le_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

/// The game's executable: its data holds the engine's globals.
fn main_module(modules: &[Module]) -> Result<&Module, String> {
    let exes: Vec<&Module> = modules
        .iter()
        .filter(|m| m.name.to_ascii_lowercase().ends_with(".exe"))
        .collect();
    exes.iter()
        .find(|m| m.name.contains("-Shipping") || m.name.contains("-Win64-"))
        .or(exes.first())
        .copied()
        .ok_or_else(|| "The game's executable isn't among its modules.".to_string())
}

/// The writable parts of `module`, read.
fn module_data(mem: &dyn MemorySource, module: &Module) -> Result<Vec<(u64, Vec<u8>)>, String> {
    let end = module.base + module.size;
    let mut out = Vec::new();
    let mut total = 0;
    for r in mem.regions()? {
        if !r.writable || r.end() <= module.base || r.base >= end {
            continue;
        }
        let stop = r.end().min(end);
        let mut a = r.base.max(module.base);
        while a < stop && total < MAX_DATA {
            let n = (stop - a).min(1 << 20) as usize;
            let mut buf = vec![0u8; n];
            if mem.read(a, &mut buf).is_ok() {
                out.push((a, buf));
                total += n;
            }
            a += n as u64;
        }
    }
    if out.is_empty() {
        return Err(format!("Couldn't read {}'s data.", module.name));
    }
    Ok(out)
}

/// The length in an FNamePool entry header.
fn pool_len(header: u16, shift: u32) -> usize {
    let mask = if shift == 6 { 0x3FF } else { 0x7FFF };
    usize::from((header >> shift) & mask)
}

/// Whether a name block starts with "None" and "ByteProperty", as every
/// game's does, and with which header layout.
fn pool_header(b: &[u8]) -> Option<u32> {
    [6, 1].into_iter().find(|&shift| {
        let (h0, h1) = (le_u16(b, 0), le_u16(b, 6));
        h0 & 1 == 0
            && pool_len(h0, shift) == 4
            && &b[2..6] == b"None"
            && h1 & 1 == 0
            && pool_len(h1, shift) == 12
            && &b[8..20] == b"ByteProperty"
    })
}

fn find_pool(pages: &Pages, data: &[(u64, Vec<u8>)]) -> Option<NameStore> {
    for (base, buf) in data {
        // FNamePool: lock (8), current block (4), cursor (4), blocks.
        for i in (0..buf.len().saturating_sub(0x18)).step_by(8) {
            let current = le_u32(buf, i + 8) as usize;
            let cursor = le_u32(buf, i + 12);
            let first = le_u64(buf, i + 16);
            if first == 0 || first & 1 != 0 || current >= POOL_BLOCKS as usize || cursor > 0x40000 {
                continue;
            }
            let last = i + 16 + current * 8;
            if last + 8 > buf.len() || le_u64(buf, last) == 0 {
                continue;
            }
            if last + 16 <= buf.len() && le_u64(buf, last + 8) != 0 {
                continue;
            }
            let mut b = [0u8; 24];
            if pages.read(first, &mut b).is_ok()
                && let Some(len_shift) = pool_header(&b)
            {
                return Some(NameStore::Pool {
                    blocks: base + i as u64 + 16,
                    len_shift,
                });
            }
        }
    }
    None
}

fn find_name_array(
    pages: &Pages,
    mem: &dyn MemorySource,
    module: &Module,
    data: &[(u64, Vec<u8>)],
) -> Option<NameStore> {
    let regions = mem.regions().ok()?;
    let heap = |v: u64| {
        v != 0
            && v.is_multiple_of(8)
            && !module.contains(v)
            && regions
                .binary_search_by(|r| {
                    if r.end() <= v {
                        std::cmp::Ordering::Less
                    } else if r.base > v {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok()
    };
    let mut tries = 0;
    for (_, buf) in data {
        for i in (0..buf.len().saturating_sub(8)).step_by(8) {
            let v = le_u64(buf, i);
            if !heap(v) {
                continue;
            }
            tries += 1;
            if tries > 200_000 {
                return None;
            }
            let Ok(chunk) = pages.u64(v) else { continue };
            if !heap(chunk) {
                continue;
            }
            let (Ok(e0), Ok(e1)) = (pages.u64(chunk), pages.u64(chunk + 8)) else {
                continue;
            };
            if !heap(e0) || !heap(e1) {
                continue;
            }
            for text in [0x10, 0x0C, 0x14, 0x08, 0x04, 0x00] {
                let mut a = [0u8; 5];
                let mut b = [0u8; 13];
                if pages.read(e0 + text, &mut a).is_ok()
                    && &a == b"None\0"
                    && pages.read(e1 + text, &mut b).is_ok()
                    && &b == b"ByteProperty\0"
                {
                    return Some(NameStore::Array { chunks: v, text });
                }
            }
        }
    }
    None
}

/// Whether the first objects at `items` know their own places in the array.
fn items_check(pages: &Pages, items: u64, stride: u64) -> bool {
    let mut good = 0;
    for k in 1..=16u64 {
        let Ok(obj) = pages.u64(items + k * stride) else {
            return false;
        };
        if obj == 0 {
            continue;
        }
        if pages.u32(obj + OBJ_INDEX).ok() != Some(k as u32) {
            return false;
        }
        good += 1;
    }
    good >= 8
}

fn find_objects(pages: &Pages, data: &[(u64, Vec<u8>)]) -> Option<ObjectArray> {
    for chunked in [true, false] {
        for (base, buf) in data {
            for i in (0..buf.len().saturating_sub(0x20)).step_by(8) {
                let ptr = le_u64(buf, i);
                if ptr == 0 || !ptr.is_multiple_of(8) {
                    continue;
                }
                let items = if chunked {
                    // Objects, PreAllocatedObjects, MaxElements, NumElements,
                    // MaxChunks, NumChunks.
                    let max = le_u32(buf, i + 16) as i32;
                    let num = le_u32(buf, i + 20) as i32;
                    let max_chunks = le_u32(buf, i + 24) as i32;
                    let chunks = le_u32(buf, i + 28) as i32;
                    let per = CHUNK_OBJECTS as i32;
                    let ok = (0x100..=max).contains(&num)
                        && max <= MAX_OBJECTS
                        && max_chunks == (max + per - 1) / per
                        && (1..=max_chunks).contains(&chunks)
                        && i64::from(num) <= i64::from(chunks) * i64::from(per);
                    if !ok {
                        continue;
                    }
                    match pages.u64(ptr) {
                        Ok(c) if c != 0 => c,
                        _ => continue,
                    }
                } else {
                    // Objects, MaxElements, NumElements.
                    let max = le_u32(buf, i + 8) as i32;
                    let num = le_u32(buf, i + 12) as i32;
                    if !(0x100..=max).contains(&num) || max > MAX_OBJECTS {
                        continue;
                    }
                    ptr
                };
                for stride in [0x18, 0x10, 0x20] {
                    if items_check(pages, items, stride) {
                        return Some(ObjectArray {
                            at: base + i as u64,
                            chunked,
                            item_size: stride,
                        });
                    }
                }
            }
        }
    }
    None
}

impl ObjectArray {
    /// (index, object, internal flags) for every slot in use.
    fn items(&self, mem: &dyn MemorySource) -> Result<Vec<(u32, u64, u32)>, String> {
        let stride = self.item_size as usize;
        let mut out = Vec::new();
        let mut take = |items: u64, count: u64, first: u64| -> Result<(), String> {
            let mut buf = vec![0u8; count as usize * stride];
            mem.read(items, &mut buf)?;
            for k in 0..count as usize {
                let obj = le_u64(&buf, k * stride);
                if obj != 0 {
                    out.push(((first + k as u64) as u32, obj, le_u32(&buf, k * stride + 8)));
                }
            }
            Ok(())
        };
        let mut head = [0u8; 0x20];
        mem.read(self.at, &mut head)?;
        let ptr = le_u64(&head, 0);
        if self.chunked {
            let num = u64::from(le_u32(&head, 20));
            let chunks = u64::from(le_u32(&head, 28));
            for c in 0..chunks {
                let first = c * CHUNK_OBJECTS;
                if first >= num {
                    break;
                }
                let chunk = read_u64(mem, ptr + c * 8)?;
                if chunk != 0 {
                    take(chunk, (num - first).min(CHUNK_OBJECTS), first)?;
                }
            }
        } else {
            let num = u64::from(le_u32(&head, 12));
            let mut first = 0;
            while first < num {
                let n = (num - first).min(CHUNK_OBJECTS);
                take(ptr + first * self.item_size, n, first)?;
                first += n;
            }
        }
        Ok(out)
    }
}

/// What a property holds, as far as paths care.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// A number or a whole-byte bool.
    Value,
    /// One bit of a byte shared with other bools.
    Bits,
    /// A pointer to an object of (at least) this class.
    Object(u64),
    /// A struct stored inline.
    Struct(u64),
    /// A TArray of these.
    Array(Box<Prop>),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Prop {
    ptr: u64,
    name: String,
    type_name: String,
    offset: u32,
    element_size: u32,
    dim: u32,
    kind: Kind,
}

impl Prop {
    fn field(&self) -> Field {
        Field {
            ptr: self.ptr,
            name: self.name.clone(),
            type_name: self.type_name.clone(),
            type_ptr: match self.kind {
                Kind::Object(c) | Kind::Struct(c) => c,
                _ => 0,
            },
            offset: Some(self.offset),
            is_static: false,
        }
    }

    fn is_named(&self, query: &str) -> bool {
        self.field().is_named(query)
    }
}

/// "Name[3]" is ("Name", Some(3)).
fn split_step(step: &str) -> Result<(&str, Option<u64>), String> {
    let step = step.trim();
    match step.strip_suffix(']').and_then(|s| s.split_once('[')) {
        Some((name, index)) => {
            let i = index
                .trim()
                .parse()
                .map_err(|_| format!("“{step}”: the index must be a whole number."))?;
            Ok((name.trim(), Some(i)))
        }
        None => Ok((step, None)),
    }
}

/// Engine and engine-plugin script modules, left out of searches unless
/// asked for.
const ENGINE_MODULES: &[&str] = &[
    "CoreUObject",
    "Engine",
    "UMG",
    "Slate",
    "SlateCore",
    "InputCore",
    "AIModule",
    "NavigationSystem",
    "GameplayTasks",
    "GameplayTags",
    "GameplayAbilities",
    "EnhancedInput",
    "PhysicsCore",
    "Landscape",
    "Foliage",
    "Renderer",
    "DeveloperSettings",
    "PacketHandler",
    "Paper2D",
    "PropertyPath",
    "AssetRegistry",
    "JsonUtilities",
    "LevelSequence",
    "CinematicCamera",
    "AnimGraphRuntime",
    "AnimationCore",
    "ClothingSystemRuntimeInterface",
    "ClothingSystemRuntimeCommon",
    "HeadMountedDisplay",
    "ImageWriteQueue",
    "SignificanceManager",
    "EngineSettings",
    "EngineMessages",
    "SessionMessages",
    "UdpMessaging",
    "TcpMessaging",
    "Overlay",
    "MRMesh",
    "CableComponent",
    "ProceduralMeshComponent",
    "PropertyAccess",
    "TemplateSequence",
    "WebBrowser",
    "WebBrowserWidget",
    "ModularGameplay",
    "GameFeatures",
    "StateTreeModule",
    "SmartObjectsModule",
];

const ENGINE_MODULE_PREFIXES: &[&str] = &[
    "Online",
    "Movie",
    "Media",
    "Niagara",
    "Chaos",
    "Metasound",
    "Audio",
    "Interchange",
    "Mass",
    "Geometry",
    "Control",
    "Rig",
    "Net",
    "Iris",
    "XR",
    "OpenXR",
    "Oculus",
    "Steam",
    "Android",
    "Apple",
    "IOS",
    "Live",
    "Editor",
    "Typed",
    "Common",
    "Dataflow",
    "Water",
    "Sound",
];

/// Whether a package holds the game's own classes: its C++ modules,
/// blueprints and content plugins, not the engine's.
pub fn is_game_package(package: &str) -> bool {
    if let Some(module) = package.strip_prefix("/Script/") {
        return !ENGINE_MODULES.contains(&module)
            && !ENGINE_MODULE_PREFIXES.iter().any(|p| module.starts_with(p));
    }
    !["/Engine/", "/Temp/", "/Niagara/", "/Paper2D/", "/Memory/"]
        .iter()
        .any(|p| package.starts_with(p))
}

/// A connection to an Unreal game's reflection data.
pub struct Unreal<'a> {
    mem: &'a dyn MemorySource,
    pages: Pages<'a>,
    layout: Layout,
    names: RefCell<HashMap<u32, String>>,
    objects: RefCell<Option<Rc<Objects>>>,
    props: RefCell<HashMap<u64, Rc<Vec<Prop>>>>,
}

impl<'a> Unreal<'a> {
    /// Find the engine's globals and work out the layout. Takes a few
    /// seconds in a big game.
    pub fn new(mem: &'a dyn MemorySource, modules: &[Module]) -> Result<Unreal<'a>, String> {
        let module = main_module(modules)?;
        let pages = Pages::new(mem);
        let data = module_data(mem, module)?;
        let names = find_pool(&pages, &data)
            .or_else(|| find_name_array(&pages, mem, module, &data))
            .ok_or("Couldn't find the game's name table (it may be encrypted or an unsupported Unreal version). Use the scan route.")?;
        let objects = find_objects(&pages, &data)
            .ok_or("Couldn't find the game's object array (it may be encrypted or an unsupported Unreal version). Use the scan route.")?;
        let layout = Layout {
            module: module.name.clone(),
            names,
            objects,
            world: None,
            class_class: 0,
            struct_class: 0,
            function_class: 0,
            world_class: None,
            super_struct: 0,
            children: 0,
            fields: false,
            prop_class: 0,
            class_name: 0,
            prop_name: 0,
            prop_next: 0,
            element_size: 0,
            prop_offset: 0,
            prop_size: 0,
            doubles: false,
        };
        let mut ue = Unreal::with_layout(mem, layout);
        ue.pages = pages;
        ue.learn(&data)?;
        // Learning read properties with a partial layout.
        ue.props.borrow_mut().clear();
        Ok(ue)
    }

    /// Use a layout found before in the same game run.
    pub fn with_layout(mem: &'a dyn MemorySource, layout: Layout) -> Unreal<'a> {
        Unreal {
            mem,
            pages: Pages::new(mem),
            layout,
            names: RefCell::new(HashMap::new()),
            objects: RefCell::new(None),
            props: RefCell::new(HashMap::new()),
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    fn q(&self, addr: u64) -> Result<u64, String> {
        self.pages.u64(addr)
    }

    fn d(&self, addr: u64) -> Result<u32, String> {
        self.pages.u32(addr)
    }

    /// The name with this index.
    fn name(&self, index: u32) -> Result<String, String> {
        if let Some(n) = self.names.borrow().get(&index) {
            return Ok(n.clone());
        }
        let bad = || format!("name {index:#x} doesn't exist");
        let text = match self.layout.names {
            NameStore::Pool { blocks, len_shift } => {
                let block = u64::from(index >> 16);
                if block >= POOL_BLOCKS {
                    return Err(bad());
                }
                let base = self.q(blocks + block * 8)?;
                if base == 0 {
                    return Err(bad());
                }
                let entry = base + u64::from(index & 0xFFFF) * 2;
                let mut h = [0u8; 2];
                self.pages.read(entry, &mut h)?;
                let header = u16::from_le_bytes(h);
                let len = pool_len(header, len_shift);
                if len == 0 || len > MAX_NAME {
                    return Err(bad());
                }
                if header & 1 == 0 {
                    let mut b = vec![0u8; len];
                    self.pages.read(entry + 2, &mut b)?;
                    String::from_utf8_lossy(&b).into_owned()
                } else {
                    let mut b = vec![0u8; len * 2];
                    self.pages.read(entry + 2, &mut b)?;
                    let wide: Vec<u16> = b
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .collect();
                    String::from_utf16_lossy(&wide)
                }
            }
            NameStore::Array { chunks, text } => {
                let i = u64::from(index);
                let chunk = self.q(chunks + (i / NAME_CHUNK) * 8)?;
                if chunk == 0 {
                    return Err(bad());
                }
                let entry = self.q(chunk + (i % NAME_CHUNK) * 8)?;
                if entry == 0 {
                    return Err(bad());
                }
                let mut b = vec![0u8; 256];
                self.pages.read(entry + text, &mut b)?;
                if b[0] != 0 && b[1] == 0 {
                    let wide: Vec<u16> = b
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes(*c))
                        .take_while(|&c| c != 0)
                        .collect();
                    String::from_utf16_lossy(&wide)
                } else {
                    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
                    String::from_utf8_lossy(&b[..end]).into_owned()
                }
            }
        };
        self.names.borrow_mut().insert(index, text.clone());
        Ok(text)
    }

    /// An FName's text, with its number: "Actor_3".
    fn fname(&self, index: u32, number: u32) -> Result<String, String> {
        let base = self.name(index)?;
        Ok(if number == 0 {
            base
        } else {
            format!("{base}_{}", number - 1)
        })
    }

    /// The FName stored at `addr`, if it is one.
    fn fname_at(&self, addr: u64) -> Option<String> {
        let index = self.d(addr).ok()?;
        let number = self.d(addr + 4).ok()?;
        self.fname(index, number).ok()
    }

    /// Every object in the game, read once per connection.
    fn objects(&self) -> Result<Rc<Objects>, String> {
        if let Some(o) = self.objects.borrow().as_ref() {
            return Ok(Rc::clone(o));
        }
        let items = self.layout.objects.items(self.mem)?;
        let mut list = Vec::with_capacity(items.len());
        let mut at = HashMap::with_capacity(items.len());
        let mut head = [0u8; OBJ_HEADER];
        for (index, addr, item_flags) in items {
            if self.mem.read(addr, &mut head).is_err() || le_u32(&head, OBJ_INDEX as usize) != index
            {
                continue;
            }
            at.insert(addr, list.len());
            list.push(Obj {
                addr,
                class: le_u64(&head, OBJ_CLASS as usize),
                name: le_u32(&head, OBJ_NAME as usize),
                number: le_u32(&head, OBJ_NAME as usize + 4),
                outer: le_u64(&head, OBJ_OUTER as usize),
                flags: le_u32(&head, OBJ_FLAGS as usize),
                item_flags,
            });
        }
        let objects = Rc::new(Objects { list, at });
        *self.objects.borrow_mut() = Some(Rc::clone(&objects));
        Ok(objects)
    }

    fn obj_name(&self, o: &Obj) -> String {
        self.fname(o.name, o.number)
            .unwrap_or_else(|_| "?".to_string())
    }

    /// The name of the object at `addr`.
    pub fn object_name(&self, addr: u64) -> Result<String, String> {
        let mut head = [0u8; OBJ_HEADER];
        self.mem.read(addr, &mut head)?;
        self.fname(
            le_u32(&head, OBJ_NAME as usize),
            le_u32(&head, OBJ_NAME as usize + 4),
        )
    }

    /// The outermost object's name, like "/Script/MyGame".
    fn package(&self, objects: &Objects, o: &Obj) -> String {
        let mut cur = *o;
        for _ in 0..MAX_DEPTH {
            match objects.at.get(&cur.outer) {
                Some(&i) if cur.outer != 0 => cur = objects.list[i],
                _ => break,
            }
        }
        self.obj_name(&cur)
    }

    fn super_of(&self, strukt: u64) -> u64 {
        self.q(strukt + self.layout.super_struct).unwrap_or(0)
    }

    /// Whether `class` is `target` or derives from it.
    fn is_a(&self, class: u64, target: u64, memo: &mut HashMap<u64, bool>) -> bool {
        if let Some(&b) = memo.get(&class) {
            return b;
        }
        let mut c = class;
        let mut found = false;
        for _ in 0..MAX_DEPTH {
            if c == 0 {
                break;
            }
            if c == target {
                found = true;
                break;
            }
            c = self.super_of(c);
        }
        memo.insert(class, found);
        found
    }

    /// Work out the layout of classes and properties.
    fn learn(&mut self, data: &[(u64, Vec<u8>)]) -> Result<(), String> {
        let objects = self.objects()?;
        let no = |what: &str| {
            format!(
                "Couldn't find {what} in the game's objects (unsupported Unreal version?). Use the scan route."
            )
        };
        let class_class = objects
            .list
            .iter()
            .find(|o| o.class == o.addr && self.obj_name(o) == "Class")
            .ok_or_else(|| no("the Class class"))?
            .addr;
        let class_named = |name: &str| {
            objects
                .list
                .iter()
                .find(|o| o.class == class_class && self.obj_name(o) == name)
                .map(|o| o.addr)
        };
        let struct_class = class_named("Struct").ok_or_else(|| no("the Struct class"))?;
        let field_class = class_named("Field").ok_or_else(|| no("the Field class"))?;
        let function_class = class_named("Function").ok_or_else(|| no("the Function class"))?;
        let script_struct =
            class_named("ScriptStruct").ok_or_else(|| no("the ScriptStruct class"))?;
        let world_class = class_named("World");
        self.layout.class_class = class_class;
        self.layout.struct_class = struct_class;
        self.layout.function_class = function_class;
        self.layout.world_class = world_class;

        self.layout.super_struct = (0x28..=0x90)
            .step_by(8)
            .find(|&off| {
                self.q(class_class + off).ok() == Some(struct_class)
                    && self.q(struct_class + off).ok() == Some(field_class)
            })
            .ok_or_else(|| no("where a class's parent is"))?;

        let core_struct = |name: &str| {
            objects
                .list
                .iter()
                .find(|o| {
                    o.class == script_struct
                        && self.obj_name(o) == name
                        && self.package(&objects, o) == "/Script/CoreUObject"
                })
                .map(|o| o.addr)
        };
        let vector = core_struct("Vector").ok_or_else(|| no("the Vector struct"))?;
        let transform = core_struct("Transform").ok_or_else(|| no("the Transform struct"))?;

        // The first property of Vector is X, a float or double, then Y.
        let floats = |n: Option<String>| {
            matches!(n.as_deref(), Some("FloatProperty") | Some("DoubleProperty"))
        };
        let sup = self.layout.super_struct;
        let mut found = false;
        'search: for off in (sup + 8..=sup + 0x40).step_by(8) {
            let Ok(p) = self.q(vector + off) else {
                continue;
            };
            if p == 0 {
                continue;
            }
            // Properties that are UObjects.
            if self.fname_at(p + OBJ_NAME).as_deref() == Some("X")
                && floats(
                    self.q(p + OBJ_CLASS)
                        .ok()
                        .and_then(|c| self.fname_at(c + OBJ_NAME)),
                )
            {
                self.layout.fields = false;
                self.layout.children = off;
                self.layout.prop_class = OBJ_CLASS;
                self.layout.class_name = OBJ_NAME;
                self.layout.prop_name = OBJ_NAME;
                self.layout.prop_next = UFIELD_NEXT;
                found = true;
                break;
            }
            // FFields.
            for name_off in (0x8..=0x40).step_by(8) {
                if self.fname_at(p + name_off).as_deref() != Some("X") {
                    continue;
                }
                let class_off = (0x8..name_off)
                    .step_by(8)
                    .find(|&o| floats(self.q(p + o).ok().and_then(|c| self.fname_at(c))));
                let next_off = (0x8..=0x40).step_by(8).find(|&o| {
                    self.q(p + o)
                        .ok()
                        .filter(|&y| y != 0)
                        .and_then(|y| self.fname_at(y + name_off))
                        .as_deref()
                        == Some("Y")
                });
                if let (Some(c), Some(n)) = (class_off, next_off) {
                    self.layout.fields = true;
                    self.layout.children = off;
                    self.layout.prop_class = c;
                    self.layout.class_name = 0;
                    self.layout.prop_name = name_off;
                    self.layout.prop_next = n;
                    found = true;
                    break 'search;
                }
            }
        }
        if !found {
            return Err(no("the properties of Vector"));
        }

        let chain = self.chain(vector)?;
        let [x, y, z] = chain[..] else {
            return Err(no("Vector's X, Y and Z"));
        };
        let i32_at = |p: u64, off: u64| self.d(p + off).ok();
        let (offset, size) = (0x28..0xC0)
            .step_by(4)
            .find_map(|off| {
                let s = i32_at(y, off)?;
                ((s == 4 || s == 8) && i32_at(x, off)? == 0 && i32_at(z, off)? == 2 * s)
                    .then_some((off, s))
            })
            .ok_or_else(|| no("where a property's offset is"))?;
        let element_size = (0x2C..0xC0)
            .step_by(4)
            .find(|&off| {
                off != offset
                    && [x, y, z].iter().all(|&p| i32_at(p, off) == Some(size))
                    && i32_at(x, off - 4) == Some(1)
            })
            .ok_or_else(|| no("where a property's size is"))?;
        self.layout.prop_offset = offset;
        self.layout.element_size = element_size;
        self.layout.doubles = size == 8;

        let translation = self
            .chain(transform)?
            .into_iter()
            .find(|&p| self.fname_at(p + self.layout.prop_name).as_deref() == Some("Translation"))
            .ok_or_else(|| no("Transform's Translation"))?;
        let start = (offset + 4).next_multiple_of(8);
        self.layout.prop_size = (start..=offset + 0x80)
            .step_by(8)
            .find(|&off| self.q(translation + off).ok() == Some(vector))
            .ok_or_else(|| no("where a struct property's type is"))?;

        // GWorld holds the live world.
        if let Some(wc) = world_class {
            let worlds: Vec<u64> = objects
                .list
                .iter()
                .filter(|o| o.class == wc && o.is_live())
                .map(|o| o.addr)
                .collect();
            self.layout.world = data.iter().find_map(|(base, buf)| {
                (0..buf.len().saturating_sub(7))
                    .step_by(8)
                    .find(|&i| worlds.contains(&le_u64(buf, i)))
                    .map(|i| base + i as u64)
            });
        }
        Ok(())
    }

    /// The property pointers of a struct (its own, not inherited).
    fn chain(&self, strukt: u64) -> Result<Vec<u64>, String> {
        let mut out = Vec::new();
        let mut p = self.q(strukt + self.layout.children)?;
        while p != 0 && out.len() < MAX_MEMBERS {
            out.push(p);
            p = self.q(p + self.layout.prop_next)?;
        }
        Ok(out)
    }

    /// The class name of a property: "IntProperty".
    fn prop_type(&self, p: u64) -> Option<String> {
        let class = self.q(p + self.layout.prop_class).ok()?;
        self.fname_at(class + self.layout.class_name)
    }

    fn prop(&self, p: u64, class: &str) -> Result<Prop, String> {
        let l = &self.layout;
        let name = self.fname_at(p + l.prop_name).unwrap_or_else(|| "?".into());
        let extra = p + l.prop_size;
        let mut kind = Kind::Value;
        let named = |a: u64| self.object_name(a).unwrap_or_else(|_| "?".into());
        let type_name = match class {
            "IntProperty" => "int32".into(),
            "Int8Property" => "int8".into(),
            "Int16Property" => "int16".into(),
            "Int64Property" => "int64".into(),
            "UInt16Property" => "uint16".into(),
            "UInt32Property" => "uint32".into(),
            "UInt64Property" => "uint64".into(),
            "FloatProperty" => "float".into(),
            "DoubleProperty" => "double".into(),
            "ByteProperty" => match self.q(extra)? {
                0 => "uint8".into(),
                e => format!("uint8 enum {}", named(e)),
            },
            "EnumProperty" => {
                let under = self.q(extra)?;
                let base = match under {
                    0 => None,
                    u => self.prop_type(u).and_then(|t| self.prop(u, &t).ok()),
                };
                match base {
                    Some(b) if b.kind == Kind::Value => {
                        format!("{} enum {}", b.type_name, named(self.q(extra + 8)?))
                    }
                    _ => {
                        kind = Kind::Other;
                        format!("enum {}", named(self.q(extra + 8)?))
                    }
                }
            }
            "BoolProperty" => {
                let mut m = [0u8; 4];
                self.pages.read(extra, &mut m)?;
                // FieldSize, ByteOffset, ByteMask, FieldMask.
                if m[3] == 0xFF {
                    "bool".into()
                } else {
                    kind = Kind::Bits;
                    format!("bitfield bool (mask 0x{:02X})", m[2])
                }
            }
            "ObjectProperty" | "ObjectPtrProperty" | "ClassProperty" | "ClassPtrProperty" => {
                let c = self.q(extra)?;
                kind = Kind::Object(c);
                format!("{}*", named(c))
            }
            "StructProperty" => {
                let s = self.q(extra)?;
                kind = Kind::Struct(s);
                named(s)
            }
            "ArrayProperty" => {
                let inner = self.q(extra)?;
                let inner = match self.prop_type(inner) {
                    Some(t) if inner != 0 => self.prop(inner, &t)?,
                    _ => return Err(format!("{name}'s item type can't be read.")),
                };
                let t = format!("TArray<{}>", inner.type_name);
                kind = Kind::Array(Box::new(inner));
                t
            }
            "WeakObjectProperty" | "LazyObjectProperty" | "SoftObjectProperty"
            | "SoftClassProperty" => {
                kind = Kind::Other;
                format!(
                    "{}<{}>",
                    class.trim_end_matches("Property"),
                    named(self.q(extra)?)
                )
            }
            "StrProperty" => {
                kind = Kind::Other;
                "FString".into()
            }
            "NameProperty" => {
                kind = Kind::Other;
                "FName".into()
            }
            "TextProperty" => {
                kind = Kind::Other;
                "FText".into()
            }
            other => {
                kind = Kind::Other;
                other.trim_end_matches("Property").to_string()
            }
        };
        Ok(Prop {
            ptr: p,
            name,
            type_name,
            offset: self.d(p + l.prop_offset)?,
            element_size: self.d(p + l.element_size)?,
            dim: self.d(p + l.element_size - 4)?.max(1),
            kind,
        })
    }

    /// A struct's own properties.
    fn props(&self, strukt: u64) -> Result<Rc<Vec<Prop>>, String> {
        if let Some(p) = self.props.borrow().get(&strukt) {
            return Ok(Rc::clone(p));
        }
        let mut out = Vec::new();
        for p in self.chain(strukt)? {
            match self.prop_type(p) {
                Some(t) if t.ends_with("Property") => out.push(self.prop(p, &t)?),
                // Functions, in Children before UE 4.25.
                _ => {}
            }
        }
        let out = Rc::new(out);
        self.props.borrow_mut().insert(strukt, Rc::clone(&out));
        Ok(out)
    }

    fn info(&self, objects: &Objects, o: &Obj) -> ClassInfo {
        ClassInfo {
            ptr: o.addr,
            image: self.package(objects, o),
            namespace: String::new(),
            name: self.obj_name(o),
            parent: self.super_of(o.addr),
        }
    }

    /// The class or struct at `addr`.
    pub fn class_at(&self, addr: u64) -> Result<ClassInfo, String> {
        let objects = self.objects()?;
        let &i = objects
            .at
            .get(&addr)
            .ok_or_else(|| format!("{addr:#x} isn't a class."))?;
        Ok(self.info(&objects, &objects.list[i]))
    }

    /// The class of the object at `obj`.
    pub fn class_of(&self, obj: u64) -> Result<ClassInfo, String> {
        self.class_at(read_u64(self.mem, obj + OBJ_CLASS)?)
    }

    /// Classes and structs (not functions).
    fn structs(&self) -> Result<Vec<Obj>, String> {
        let objects = self.objects()?;
        let mut memo = HashMap::new();
        let mut functions = HashMap::new();
        Ok(objects
            .list
            .iter()
            .filter(|o| {
                self.is_a(o.class, self.layout.struct_class, &mut memo)
                    && !self.is_a(o.class, self.layout.function_class, &mut functions)
            })
            .copied()
            .collect())
    }

    /// The game's classes and structs with their properties; with
    /// `engine`, the engine's too.
    pub fn index(&self, engine: bool) -> Result<Index, String> {
        let objects = self.objects()?;
        let mut classes = Vec::new();
        for o in self.structs()? {
            let info = self.info(&objects, &o);
            if !engine && !is_game_package(&info.image) {
                continue;
            }
            let fields = self.props(o.addr)?.iter().map(Prop::field).collect();
            classes.push(Class {
                info,
                fields,
                methods: Vec::new(),
            });
        }
        Ok(Index { classes })
    }

    /// The class or struct called `name`, like "BP_Hero_C", "BP_Hero",
    /// "MyCharacter" or "AMyCharacter", in `package` when given.
    pub fn find_class(&self, package: Option<&str>, name: &str) -> Result<ClassInfo, String> {
        let objects = self.objects()?;
        let q = name.trim();
        let bare = q
            .strip_prefix(['A', 'U', 'F'])
            .filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase()));
        let matches = |n: &str| {
            n.eq_ignore_ascii_case(q)
                || bare.is_some_and(|b| n.eq_ignore_ascii_case(b))
                || n.strip_suffix("_C")
                    .is_some_and(|b| b.eq_ignore_ascii_case(q))
        };
        let mut found: Vec<ClassInfo> = self
            .structs()?
            .iter()
            .filter(|o| matches(&self.obj_name(o)))
            .map(|o| self.info(&objects, o))
            .filter(|c| {
                package.is_none_or(|p| {
                    c.image.eq_ignore_ascii_case(p.trim())
                        || c.image.to_lowercase().ends_with(&p.trim().to_lowercase())
                })
            })
            .collect();
        if found.len() > 1 {
            // An exact name beats a guessed prefix or suffix.
            let exact: Vec<ClassInfo> = found
                .iter()
                .filter(|c| c.name.eq_ignore_ascii_case(q))
                .cloned()
                .collect();
            if !exact.is_empty() {
                found = exact;
            }
        }
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(format!(
                "No class or struct called {q}{}. Use ue_search to find the name.",
                package.map(|p| format!(" in {p}")).unwrap_or_default()
            )),
            _ => Err(format!(
                "Several classes are called {q}, in {}; say which package.",
                found
                    .iter()
                    .map(|c| c.image.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// The class and its parents, nearest first.
    pub fn lineage(&self, class: u64) -> Result<Vec<ClassInfo>, String> {
        let mut out = Vec::new();
        let mut c = class;
        while c != 0 && out.len() < MAX_DEPTH {
            out.push(self.class_at(c)?);
            c = self.super_of(c);
        }
        Ok(out)
    }

    /// A struct's own properties as fields.
    pub fn fields(&self, class: u64) -> Result<Vec<Field>, String> {
        Ok(self.props(class)?.iter().map(Prop::field).collect())
    }

    /// The properties of a class and its parents, nearest first.
    pub fn all_fields(&self, class: u64) -> Result<Vec<(ClassInfo, Field)>, String> {
        let mut out = Vec::new();
        for c in self.lineage(class)? {
            for f in self.fields(c.ptr)? {
                out.push((c.clone(), f));
            }
        }
        Ok(out)
    }

    fn prop_named(&self, strukt: u64, name: &str) -> Result<Prop, String> {
        let mut all = Vec::new();
        let mut c = strukt;
        for _ in 0..MAX_DEPTH {
            if c == 0 {
                break;
            }
            for p in self.props(c)?.iter() {
                if p.is_named(name) {
                    return Ok(p.clone());
                }
                all.push(p.field().display_name().to_string());
            }
            c = self.super_of(c);
        }
        let class = self
            .class_at(strukt)
            .map(|c| c.name)
            .unwrap_or_else(|_| "That struct".into());
        let lower = name.to_lowercase();
        let mut close: Vec<&String> = all
            .iter()
            .filter(|n| n.to_lowercase().contains(&lower) || lower.contains(&n.to_lowercase()))
            .collect();
        if close.is_empty() {
            close = all.iter().take(16).collect();
        }
        Err(format!(
            "{class} has no property called {name}.{}",
            if close.is_empty() {
                String::new()
            } else {
                format!(
                    " It has {}.",
                    close
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
        ))
    }

    /// The live world object, through GWorld.
    pub fn world(&self) -> Result<u64, String> {
        let slot = self.layout.world.ok_or(
            "Couldn't find GWorld in this game; start from an object (root instance) instead.",
        )?;
        match read_u64(self.mem, slot)? {
            0 => Err("There is no world right now (the game is loading).".into()),
            w => Ok(w),
        }
    }

    /// Live objects of `class` or its subclasses: not class defaults,
    /// templates or destroyed objects.
    pub fn instances(&self, class: &ClassInfo) -> Result<Vec<u64>, String> {
        let objects = self.objects()?;
        let mut memo = HashMap::new();
        Ok(objects
            .list
            .iter()
            .filter(|o| o.is_live() && self.is_a(o.class, class.ptr, &mut memo))
            .map(|o| o.addr)
            .collect())
    }

    /// Follow `path` (property names, with [i] for list items) from `root`.
    /// For root instance, `class` names the class.
    pub fn locate(
        &self,
        root: Root,
        package: Option<&str>,
        class: Option<&str>,
        path: &[String],
    ) -> Result<Located, String> {
        if path.is_empty() {
            return Err("The path is empty.".into());
        }
        let (mut locator, start, mut container) = match root {
            Root::World => {
                let slot = self.layout.world.ok_or(
                    "Couldn't find GWorld in this game; start from an object (root instance) instead.",
                )?;
                let world = self.world()?;
                let class = read_u64(self.mem, world + OBJ_CLASS)?;
                let locator = Locator {
                    base: slot,
                    hops: vec![0],
                    pointer_size: 8,
                    guard: None,
                    checks: vec![Check {
                        hop: 0,
                        offset: OBJ_CLASS,
                        expect: class,
                    }],
                };
                (locator, self.class_at(class)?, world)
            }
            Root::Instance(object) => {
                let name = class.ok_or("Say which class the object is of.")?;
                let class = self.find_class(package, name)?;
                let obj = match object {
                    Some(o) => o,
                    None => match self.instances(&class)?.as_slice() {
                        [one] => *one,
                        [] => {
                            return Err(format!(
                                "No {} object exists right now. Get to where the game uses it, or start from the world.",
                                class.name
                            ));
                        }
                        many => {
                            return Err(format!(
                                "{} {} objects exist. Pick one by address, or start from the world.",
                                many.len(),
                                class.name
                            ));
                        }
                    },
                };
                let actual = read_u64(self.mem, obj + OBJ_CLASS)?;
                let locator = Locator {
                    base: obj,
                    hops: Vec::new(),
                    pointer_size: 8,
                    guard: Some((obj + OBJ_CLASS, actual)),
                    checks: Vec::new(),
                };
                (locator, class, obj)
            }
        };
        let mut strukt = read_u64(self.mem, container + OBJ_CLASS)?;
        let add = |l: &mut Locator, n: u64| match l.hops.last_mut() {
            Some(last) => *last += n,
            None => l.base += n,
        };
        let mut last = None;
        for (i, step) in path.iter().enumerate() {
            let (name, index) = split_step(step)?;
            let mut prop = self.prop_named(strukt, name)?;
            let mut at = container + u64::from(prop.offset);
            add(&mut locator, u64::from(prop.offset));
            if let Some(item) = index {
                if let Kind::Array(inner) = &prop.kind {
                    let data = read_u64(self.mem, at)?;
                    let mut n = [0u8; 4];
                    self.mem.read(at + 8, &mut n)?;
                    let count = u64::from(u32::from_le_bytes(n));
                    if item >= count {
                        return Err(format!(
                            "{name} has {count} items right now, so there is no item {item}."
                        ));
                    }
                    let inner = (**inner).clone();
                    let step = item * u64::from(inner.element_size);
                    locator.hops.push(step);
                    at = data + step;
                    prop = inner;
                } else if item < u64::from(prop.dim) {
                    let step = item * u64::from(prop.element_size);
                    add(&mut locator, step);
                    at += step;
                } else {
                    return Err(format!("{name} isn't a list."));
                }
            } else if matches!(prop.kind, Kind::Array(_)) && i + 1 < path.len() {
                return Err(format!("{name} is a list; say which item, like {name}[0]."));
            }
            if i + 1 == path.len() {
                last = Some(prop);
                break;
            }
            match prop.kind {
                Kind::Object(_) => {
                    let obj = read_u64(self.mem, at)?;
                    if obj == 0 {
                        return Err(format!("{name} is empty right now (no object there yet)."));
                    }
                    let class = read_u64(self.mem, obj + OBJ_CLASS)?;
                    locator.hops.push(0);
                    locator.checks.push(Check {
                        hop: locator.hops.len() - 1,
                        offset: OBJ_CLASS,
                        expect: class,
                    });
                    container = obj;
                    strukt = class;
                }
                Kind::Struct(s) => {
                    container = at;
                    strukt = s;
                }
                _ => {
                    return Err(format!(
                        "{name} is a {}; it has no properties to continue the path with.",
                        prop.type_name
                    ));
                }
            }
        }
        let prop = last.expect("a non-empty path ends");
        let value_type = match prop.kind {
            Kind::Value => prop.field().value_type(),
            _ => None,
        };
        Ok(Located {
            locator,
            class: start,
            field: prop.field(),
            value_type,
        })
    }
}

#[cfg(test)]
mod tests;
