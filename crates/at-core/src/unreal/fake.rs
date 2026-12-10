//! A made-up Unreal game in memory, for tests: the engine's globals in an
//! executable's data, and names, objects, classes and properties on a heap,
//! laid out like one of several engine versions.

use std::collections::HashMap;

use crate::memory::{FakeMemory, MemorySource, Module};

/// Where an engine version keeps things.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flavor {
    pub label: &'static str,
    /// FNamePool (4.23+) rather than TNameEntryArray.
    pub pool: bool,
    /// Properties are FFields (4.25+) rather than UObjects.
    pub fields: bool,
    pub super_struct: u64,
    pub children: u64,
    pub prop_class: u64,
    pub prop_next: u64,
    pub prop_name: u64,
    pub element_size: u64,
    pub prop_offset: u64,
    pub prop_size: u64,
    pub item_size: u64,
    pub doubles: bool,
}

impl Flavor {
    pub const UE4_22: Flavor = Flavor {
        label: "UE4.22",
        pool: false,
        fields: false,
        super_struct: 0x30,
        children: 0x38,
        prop_class: 0x10,
        prop_next: 0x28,
        prop_name: 0x18,
        element_size: 0x34,
        prop_offset: 0x44,
        prop_size: 0x70,
        item_size: 0x18,
        doubles: false,
    };
    pub const UE4_27: Flavor = Flavor {
        label: "UE4.27",
        pool: true,
        fields: true,
        super_struct: 0x40,
        children: 0x50,
        prop_class: 0x8,
        prop_next: 0x20,
        prop_name: 0x28,
        element_size: 0x3C,
        prop_offset: 0x4C,
        prop_size: 0x78,
        item_size: 0x18,
        doubles: false,
    };
    pub const UE5_3: Flavor = Flavor {
        label: "UE5.3",
        pool: true,
        fields: true,
        super_struct: 0x40,
        children: 0x50,
        prop_class: 0x8,
        prop_next: 0x18,
        prop_name: 0x20,
        element_size: 0x34,
        prop_offset: 0x44,
        prop_size: 0x70,
        item_size: 0x18,
        doubles: true,
    };
    pub const ALL: [Flavor; 3] = [Flavor::UE4_22, Flavor::UE4_27, Flavor::UE5_3];
}

pub const MODULE: u64 = 0x1_4000_0000;
const MODULE_SIZE: u64 = 0x4_0000;
const OBJECT_ARRAY: u64 = MODULE + 0x2010;
const NAME_ARRAY_SLOT: u64 = MODULE + 0x3000;
pub const WORLD_SLOT: u64 = MODULE + 0x3800;
const NAME_POOL: u64 = MODULE + 0x1_0000;
const HEAP: u64 = 0x2_0000_0000;
const HEAP_SIZE: u64 = 0x80_0000;
const NAME_BLOCK: u64 = 0x3_0000_0000;
const NAME_BLOCK_SIZE: u64 = 0x2_0000;
const ITEMS: u64 = 0x1000;
const STRUCT_SIZE: u64 = 0x200;

/// A property's type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Int,
    Float,
    Double,
    Byte,
    /// A whole-byte bool.
    Bool,
    /// A bool sharing its byte: the mask of its bit.
    Bit(u8),
    Str,
    /// A pointer to an object of this class.
    Object(u64),
    /// This struct, of this size, inline.
    Struct(u64, u32),
    Array(Box<Type>),
}

impl Type {
    fn class_name(&self) -> &'static str {
        match self {
            Type::Int => "IntProperty",
            Type::Float => "FloatProperty",
            Type::Double => "DoubleProperty",
            Type::Byte => "ByteProperty",
            Type::Bool | Type::Bit(_) => "BoolProperty",
            Type::Str => "StrProperty",
            Type::Object(_) => "ObjectProperty",
            Type::Struct(..) => "StructProperty",
            Type::Array(_) => "ArrayProperty",
        }
    }

    fn size(&self) -> u32 {
        match self {
            Type::Int | Type::Float => 4,
            Type::Double | Type::Object(_) => 8,
            Type::Byte | Type::Bool | Type::Bit(_) => 1,
            Type::Str | Type::Array(_) => 0x10,
            Type::Struct(_, n) => *n,
        }
    }
}

pub struct FakeUnreal {
    pub mem: FakeMemory,
    pub flavor: Flavor,
    heap_next: u64,
    names: HashMap<String, u32>,
    name_cursor: u64,
    name_chunk: u64,
    items: u64,
    objects: u32,
    packages: HashMap<String, u64>,
    type_classes: HashMap<&'static str, u64>,
    pub class_class: u64,
    pub object_class: u64,
    pub struct_class: u64,
    pub script_struct_class: u64,
    pub package_class: u64,
    pub vector: u64,
}

impl FakeUnreal {
    pub fn new(flavor: Flavor) -> FakeUnreal {
        let mem = FakeMemory::new();
        mem.add_region(MODULE, vec![0; MODULE_SIZE as usize], true, false);
        mem.add_region(HEAP, vec![0; HEAP_SIZE as usize], true, false);
        if flavor.pool {
            mem.add_region(NAME_BLOCK, vec![0; NAME_BLOCK_SIZE as usize], true, false);
        }
        let mut f = FakeUnreal {
            mem,
            flavor,
            heap_next: HEAP + 0x1000,
            names: HashMap::new(),
            name_cursor: 0,
            name_chunk: 0,
            items: 0,
            objects: 0,
            packages: HashMap::new(),
            type_classes: HashMap::new(),
            class_class: 0,
            object_class: 0,
            struct_class: 0,
            script_struct_class: 0,
            package_class: 0,
            vector: 0,
        };
        if flavor.pool {
            f.w64(NAME_POOL + 0x10, NAME_BLOCK);
        } else {
            let array = f.alloc(0x400);
            f.name_chunk = f.alloc(16 * 1024 * 8);
            f.w64(array, f.name_chunk);
            f.w64(NAME_ARRAY_SLOT, array);
        }
        f.name("None");
        f.name("ByteProperty");

        // Something in the data that looks a little like the globals.
        let decoy = f.alloc(0x40);
        f.w64(MODULE + 0x1000, decoy);
        f.w32(MODULE + 0x1010, 0x200);
        f.w32(MODULE + 0x1014, 0x150);

        // GUObjectArray.ObjObjects
        let table = f.alloc(0x10);
        f.items = f.alloc(ITEMS * flavor.item_size);
        f.w64(table, f.items);
        f.w64(OBJECT_ARRAY, table);
        f.w32(OBJECT_ARRAY + 16, 0x2_0000);
        f.w32(OBJECT_ARRAY + 24, 2);
        f.w32(OBJECT_ARRAY + 28, 1);

        let class = f.raw_object(0, "Class", 0, STRUCT_SIZE);
        f.w64(class + 0x10, class);
        f.class_class = class;
        let package = f.raw_object(class, "Package", 0, STRUCT_SIZE);
        f.package_class = package;
        let core = f.package("/Script/CoreUObject");
        f.w64(class + 0x20, core);
        f.w64(package + 0x20, core);
        let object = f.raw_object(class, "Object", core, STRUCT_SIZE);
        f.object_class = object;
        f.w64(package + flavor.super_struct, object);
        let field = f.class_with(class, "/Script/CoreUObject", "Field", Some(object), &[]);
        let strukt = f.class_with(class, "/Script/CoreUObject", "Struct", Some(field), &[]);
        f.struct_class = strukt;
        f.w64(class + flavor.super_struct, strukt);
        f.script_struct_class = f.class_with(
            class,
            "/Script/CoreUObject",
            "ScriptStruct",
            Some(strukt),
            &[],
        );
        f.class_with(class, "/Script/CoreUObject", "Function", Some(strukt), &[]);
        let (t, s) = if flavor.doubles {
            (Type::Double, 8)
        } else {
            (Type::Float, 4)
        };
        f.vector = f.script_struct(
            "/Script/CoreUObject",
            "Vector",
            &[("X", t.clone(), 0), ("Y", t.clone(), s), ("Z", t, 2 * s)],
        );
        let v = Type::Struct(f.vector, 3 * s);
        f.script_struct(
            "/Script/CoreUObject",
            "Transform",
            &[
                ("Rotation", v.clone(), 0),
                ("Translation", v.clone(), 0x20),
                ("Scale3D", v, 0x40),
            ],
        );
        for name in ["Engine", "GameEngine", "Level", "Model", "Brush", "Info"] {
            f.class("/Script/Engine", name, None, &[]);
        }
        for i in 0..240 {
            let o = f.raw_object(object, "Filler", core, 0x30);
            f.w32(o + 0x1C, i + 1);
        }
        f
    }

    pub fn modules(&self) -> Vec<Module> {
        vec![
            Module {
                name: "Game-Win64-Shipping.exe".into(),
                base: MODULE,
                size: MODULE_SIZE,
                path: r"C:\Games\Game\Binaries\Win64\Game-Win64-Shipping.exe".into(),
            },
            Module {
                name: "KERNEL32.DLL".into(),
                base: 0x7FF8_0000_0000,
                size: 0x1000,
                path: r"C:\Windows\System32\kernel32.dll".into(),
            },
        ]
    }

    pub fn w64(&self, addr: u64, v: u64) {
        self.mem.poke(addr, &v.to_le_bytes());
    }

    pub fn w32(&self, addr: u64, v: u32) {
        self.mem.poke(addr, &v.to_le_bytes());
    }

    pub fn wf32(&self, addr: u64, v: f32) {
        self.mem.poke(addr, &v.to_le_bytes());
    }

    pub fn alloc(&mut self, size: u64) -> u64 {
        let a = self.heap_next;
        self.heap_next = (a + size).next_multiple_of(0x10);
        assert!(self.heap_next <= HEAP + HEAP_SIZE, "fake heap is full");
        a
    }

    /// The index of `text` in the name table, added if new.
    pub fn name(&mut self, text: &str) -> u32 {
        if let Some(&i) = self.names.get(text) {
            return i;
        }
        let bytes = text.as_bytes();
        let index = if self.flavor.pool {
            let at = NAME_BLOCK + self.name_cursor;
            self.mem
                .poke(at, &((bytes.len() as u16) << 6).to_le_bytes());
            self.mem.poke(at + 2, bytes);
            let index = (self.name_cursor / 2) as u32;
            self.name_cursor = (self.name_cursor + 2 + bytes.len() as u64).next_multiple_of(2);
            self.w32(NAME_POOL + 12, self.name_cursor as u32);
            index
        } else {
            let index = self.names.len() as u32;
            let entry = self.alloc(0x10 + bytes.len() as u64 + 1);
            self.w32(entry, index << 1);
            self.mem.poke(entry + 0x10, bytes);
            self.w64(self.name_chunk + u64::from(index) * 8, entry);
            index
        };
        self.names.insert(text.to_string(), index);
        index
    }

    fn raw_object(&mut self, class: u64, name: &str, outer: u64, size: u64) -> u64 {
        let a = self.alloc(size.max(0x30));
        let index = self.objects;
        assert!(u64::from(index) < ITEMS, "fake object array is full");
        let name = self.name(name);
        self.w64(a, MODULE + 0x100);
        self.w32(a + 0xC, index);
        self.w64(a + 0x10, class);
        self.w32(a + 0x18, name);
        self.w64(a + 0x20, outer);
        self.w64(self.items + u64::from(index) * self.flavor.item_size, a);
        self.objects += 1;
        self.w32(OBJECT_ARRAY + 20, self.objects);
        a
    }

    pub fn package(&mut self, name: &str) -> u64 {
        if let Some(&p) = self.packages.get(name) {
            return p;
        }
        let p = self.raw_object(self.package_class, name, 0, 0x40);
        self.packages.insert(name.to_string(), p);
        p
    }

    /// A class whose class is `meta` (Class, BlueprintGeneratedClass…).
    pub fn class_with(
        &mut self,
        meta: u64,
        package: &str,
        name: &str,
        parent: Option<u64>,
        props: &[(&str, Type, u32)],
    ) -> u64 {
        let outer = self.package(package);
        let c = self.raw_object(meta, name, outer, STRUCT_SIZE);
        let parent = parent.unwrap_or(self.object_class);
        if parent != 0 && parent != c {
            self.w64(c + self.flavor.super_struct, parent);
        }
        self.add_props(c, props);
        c
    }

    pub fn class(
        &mut self,
        package: &str,
        name: &str,
        parent: Option<u64>,
        props: &[(&str, Type, u32)],
    ) -> u64 {
        self.class_with(self.class_class, package, name, parent, props)
    }

    pub fn script_struct(&mut self, package: &str, name: &str, props: &[(&str, Type, u32)]) -> u64 {
        let outer = self.package(package);
        let s = self.raw_object(self.script_struct_class, name, outer, STRUCT_SIZE);
        self.add_props(s, props);
        s
    }

    /// A live object of `class`.
    pub fn spawn(&mut self, class: u64, name: &str) -> u64 {
        let level = self.package("/Game/Maps/Level1");
        self.raw_object(class, name, level, 0x400)
    }

    pub fn set_flags(&self, obj: u64, flags: u32) {
        self.w32(obj + 0x8, flags);
    }

    pub fn set_world(&self, world: u64) {
        self.w64(WORLD_SLOT, world);
    }

    /// Make the TArray at `at` hold `count` items of `size` bytes; returns
    /// where they are.
    pub fn tarray(&mut self, at: u64, size: u64, count: u32) -> u64 {
        let data = self.alloc(size * u64::from(count).max(1));
        self.w64(at, data);
        self.w32(at + 8, count);
        self.w32(at + 12, count);
        data
    }

    fn type_class(&mut self, name: &'static str) -> u64 {
        if let Some(&c) = self.type_classes.get(name) {
            return c;
        }
        let c = if self.flavor.fields {
            let c = self.alloc(0x40);
            let n = self.name(name);
            self.w32(c, n);
            c
        } else {
            self.class("/Script/CoreUObject", name, None, &[])
        };
        self.type_classes.insert(name, c);
        c
    }

    fn add_props(&mut self, owner: u64, props: &[(&str, Type, u32)]) {
        let mut slot = owner + self.flavor.children;
        for (name, ty, offset) in props {
            let p = self.prop(owner, name, ty, *offset);
            self.w64(slot, p);
            slot = p + self.flavor.prop_next;
        }
    }

    fn prop(&mut self, owner: u64, name: &str, ty: &Type, offset: u32) -> u64 {
        let fl = self.flavor;
        let class = self.type_class(ty.class_name());
        let p = if fl.fields {
            let p = self.alloc(0x100);
            let n = self.name(name);
            self.w64(p + fl.prop_class, class);
            self.w64(p + 0x10, owner);
            self.w32(p + fl.prop_name, n);
            p
        } else {
            self.raw_object(class, name, owner, 0x100)
        };
        self.w32(p + fl.element_size - 4, 1);
        self.w32(p + fl.element_size, ty.size());
        self.w32(p + fl.prop_offset, offset);
        let extra = p + fl.prop_size;
        match ty {
            Type::Bool => self.w32(extra, u32::from_le_bytes([1, 0, 1, 0xFF])),
            Type::Bit(m) => self.w32(extra, u32::from_le_bytes([1, 0, *m, *m])),
            Type::Object(c) | Type::Struct(c, _) => self.w64(extra, *c),
            Type::Array(inner) => {
                let i = self.prop(owner, name, inner, 0);
                self.w64(extra, i);
            }
            _ => {}
        }
        p
    }

    /// Read a value, as the game would.
    pub fn r32(&self, addr: u64) -> u32 {
        let mut b = [0u8; 4];
        self.mem.read(addr, &mut b).unwrap();
        u32::from_le_bytes(b)
    }
}
