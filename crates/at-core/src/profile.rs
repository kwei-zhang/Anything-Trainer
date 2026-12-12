//! Trainer profiles: saved cheats for one game, as plain JSON data.
//!
//! A profile holds no scripts. Each cheat names one declarative
//! implementation that the runtime knows how to apply and undo, and it is
//! only ever applied through an attached session, which the PvP guard
//! checked first.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::identify::GameIdentity;
use crate::memory::{Locator, MemorySource, Module};
use crate::pattern::{self, Pattern, Scope};
use crate::saves::locate::{self, Places};
use crate::saves::{self, Save};
use crate::scanner::Encoding;
use crate::unity::{self, Root, Runtime};
use crate::unreal::{self, Unreal};
use crate::value::{ValueType, format_address, format_hex_bytes, parse_hex_bytes};

pub const SCHEMA: u32 = 1;
/// Longest patch a cheat may apply.
pub const MAX_PATCH: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub schema: u32,
    pub id: String,
    pub game: ProfileGame,
    pub cheats: Vec<Cheat>,
    /// Provider and model that built it, for the record.
    #[serde(default)]
    pub created_with: Option<String>,
    /// Seconds since 1970.
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileGame {
    pub name: String,
    #[serde(default)]
    pub steam_app_id: Option<u32>,
    /// Main executable's file name.
    pub exe: String,
    /// Main executable's size when the profile was made: a different size
    /// means a different game version.
    #[serde(default)]
    pub exe_size: Option<u64>,
    #[serde(default)]
    pub engine: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Cheat {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub hotkey: Option<String>,
    pub implementation: Implementation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Implementation {
    /// Replace code found by a byte pattern inside a module.
    #[serde(rename_all = "camelCase")]
    AobPatch {
        module: String,
        pattern: String,
        /// From the pattern's start to the first patched byte.
        #[serde(default)]
        offset: i64,
        /// Bytes expected there before patching, as hex.
        original: String,
        /// Bytes written while the cheat is on, as hex.
        patched: String,
        /// What the code around the patch looked like when it was saved, so
        /// it can be found again after a game update.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repair: Option<RepairInfo>,
    },
    /// Hold a field of a Unity game's C# objects, found by name through the
    /// game's scripting runtime each time.
    #[serde(rename_all = "camelCase")]
    UnityField {
        /// Assembly that defines `class`, like "Assembly-CSharp".
        assembly: String,
        /// "Namespace.Class".
        class: String,
        root: FieldRoot,
        /// Field names from `class` to the value, each in the previous
        /// field's type: ["Instance", "player", "gold"].
        path: Vec<String>,
        value_type: ValueType,
        /// Value held while the cheat is on. Without one, the value at the
        /// moment it is switched on is held.
        #[serde(default)]
        value: Option<String>,
    },
    /// Make a C# method of a Unity game return at once, found by name.
    #[serde(rename_all = "camelCase")]
    UnityMethod {
        assembly: String,
        class: String,
        method: String,
        /// Parameter count, to pick one overload.
        #[serde(default)]
        params: Option<u32>,
        action: MethodAction,
        /// The returned value, for `return_int` and `return_float`.
        #[serde(default)]
        value: Option<String>,
    },
    /// Hold a property of an Unreal game's objects, found by name through
    /// the game's reflection data each time.
    #[serde(rename_all = "camelCase")]
    UnrealField {
        root: UnrealRoot,
        /// For root `instance`: the class, like "BP_Hero_C", and its
        /// package when the name is ambiguous.
        #[serde(default)]
        class: Option<String>,
        #[serde(default)]
        package: Option<String>,
        /// Property names from the root to the value, with [i] for list
        /// items: ["OwningGameInstance", "LocalPlayers[0]", ...].
        path: Vec<String>,
        value_type: ValueType,
        #[serde(default)]
        value: Option<String>,
    },
    /// Change values in the game's newest save file, after a backup.
    /// Mode 2 games (Godot, GameMaker, RPG Maker, Ren'Py...).
    #[serde(rename_all = "camelCase")]
    SaveEdit {
        root: locate::Root,
        /// Folder under the root, with `/`: "www/save".
        #[serde(default)]
        dir: String,
        /// File name, with `*` and `?`: "file*.rpgsave".
        pattern: String,
        /// Values to set, by path as the save reader lists them.
        changes: Vec<SaveChange>,
    },
    /// A value at a fixed place in a module, or behind a chain of pointers
    /// that starts there: how Cheat Engine tables keep values.
    #[serde(rename_all = "camelCase")]
    PointerValue {
        module: String,
        /// From the module's base to the start of the chain.
        offset: u64,
        /// For each hop: read a pointer at the current address, then add
        /// this. Empty for a value at the fixed place itself.
        #[serde(default)]
        offsets: Vec<i64>,
        value_type: ValueType,
        #[serde(default)]
        value: Option<String>,
    },
    /// A value that moves between sessions, found again each time: the
    /// trainer asks the player what the game shows and scans for it.
    #[serde(rename_all = "camelCase")]
    FindValue {
        value_type: ValueType,
        #[serde(default)]
        encoding: Encoding,
        /// What the player reads in game: "your gold".
        ask: String,
        #[serde(default)]
        value: Option<String>,
    },
}

/// The code around an [`Implementation::AobPatch`] when it was saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairInfo {
    /// The patch's address minus the module's base.
    pub rva: u64,
    /// Bytes before the patch as they were, then whole instructions from
    /// the patch on with their moving parts wild: a pattern.
    pub context: String,
    /// Where the patch starts in `context`, in bytes.
    pub context_at: u32,
    /// The patched instructions as text: "sub [rcx+0x10], eax".
    #[serde(default)]
    pub instruction: String,
}

/// One value a [`Implementation::SaveEdit`] sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveChange {
    pub path: String,
    pub value: String,
}

/// Longest pointer chain a [`Implementation::PointerValue`] follows.
pub const MAX_POINTER_HOPS: usize = 16;

/// Most values one save edit changes.
pub const MAX_SAVE_CHANGES: usize = 64;

/// What a save edit did.
#[derive(Debug, Clone)]
pub struct SaveApplied {
    pub file: PathBuf,
    pub backup: PathBuf,
    /// "path: old → new", one per value.
    pub changed: Vec<String>,
}

/// Where a [`Implementation::UnrealField`] path starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrealRoot {
    /// The current world (GWorld): survives level changes.
    World,
    /// The only live object of the class.
    Instance,
}

/// Connections to a game engine's own data, for cheats that are found by
/// name.
#[derive(Default, Clone, Copy)]
pub struct Engines<'r, 'a> {
    pub unity: Option<&'r Runtime<'a>>,
    pub unreal: Option<&'r Unreal<'a>>,
    /// The game's pointer size, for pointer chains: 4 in 32-bit games;
    /// 0 means 8.
    pub pointer_size: u8,
}

impl<'r, 'a> Engines<'r, 'a> {
    pub fn unity(rt: &'r Runtime<'a>) -> Self {
        Engines {
            unity: Some(rt),
            ..Default::default()
        }
    }

    pub fn unreal(ue: &'r Unreal<'a>) -> Self {
        Engines {
            unreal: Some(ue),
            ..Default::default()
        }
    }
}

/// Where a [`Implementation::UnityField`] path starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldRoot {
    /// The first field is a static field of the class.
    Static,
    /// The first field belongs to the only live object of the class.
    Instance,
}

/// What a patched Unity method does instead of its own code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodAction {
    /// Return immediately (methods that return nothing).
    Skip,
    /// Return a whole number (int, bool: 1 is true).
    ReturnInt,
    /// Return a float.
    ReturnFloat,
}

impl MethodAction {
    /// The x64 code written over the method's start.
    pub fn code(self, value: Option<&str>) -> Result<Vec<u8>, String> {
        let need = || value.map(str::trim).ok_or("This action needs a value.");
        Ok(match self {
            MethodAction::Skip => vec![0xC3],
            MethodAction::ReturnInt => {
                let v = need()?;
                let n: i64 = v
                    .parse()
                    .map_err(|_| format!("'{v}' isn't a whole number."))?;
                let n = i32::try_from(n).map_err(|_| format!("{v} is too large."))?;
                // mov eax, n ; ret
                let mut c = vec![0xB8];
                c.extend_from_slice(&n.to_le_bytes());
                c.push(0xC3);
                c
            }
            MethodAction::ReturnFloat => {
                let v = need()?;
                let f: f32 = v.parse().map_err(|_| format!("'{v}' isn't a number."))?;
                // mov eax, bits ; movd xmm0, eax ; ret
                let mut c = vec![0xB8];
                c.extend_from_slice(&f.to_bits().to_le_bytes());
                c.extend_from_slice(&[0x66, 0x0F, 0x6E, 0xC0, 0xC3]);
                c
            }
        })
    }
}

/// A cheat located in the running game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// Write `patched` over `original` at `address` while on.
    Patch {
        address: u64,
        original: Vec<u8>,
        patched: Vec<u8>,
    },
    /// Keep writing a value where `locator` leads while on.
    Value {
        locator: Locator,
        /// Where it leads now.
        address: u64,
        value_type: ValueType,
        /// The value to hold; None holds the value found at switch-on.
        hold: Option<Vec<u8>>,
    },
}

impl Resolved {
    pub fn address(&self) -> u64 {
        match self {
            Resolved::Patch { address, .. } | Resolved::Value { address, .. } => *address,
        }
    }
}

const MAX_PATH: usize = 8;

fn names_ok(names: &[&str]) -> bool {
    names.iter().all(|n| !n.trim().is_empty() && n.len() <= 512)
}

impl Cheat {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("A cheat needs a name.".into());
        }
        match &self.implementation {
            Implementation::AobPatch {
                module,
                pattern,
                original,
                patched,
                ..
            } => {
                if module.trim().is_empty() {
                    return Err(format!(
                        "“{}” doesn't say which module to patch.",
                        self.name
                    ));
                }
                Pattern::parse(pattern)?;
                let original = parse_hex_bytes(original)?;
                let patched = parse_hex_bytes(patched)?;
                if patched.is_empty() || patched.len() > MAX_PATCH {
                    return Err(format!(
                        "“{}” must patch 1 to {MAX_PATCH} bytes.",
                        self.name
                    ));
                }
                if original.len() != patched.len() {
                    return Err(format!(
                        "“{}” has {} original bytes for {} patched bytes.",
                        self.name,
                        original.len(),
                        patched.len()
                    ));
                }
                if original == patched {
                    return Err(format!("“{}” doesn't change anything.", self.name));
                }
                Ok(())
            }
            Implementation::UnityField {
                assembly,
                class,
                path,
                value_type,
                value,
                ..
            } => {
                let mut names = vec![assembly.as_str(), class.as_str()];
                names.extend(path.iter().map(String::as_str));
                if path.is_empty() || path.len() > MAX_PATH || !names_ok(&names) {
                    return Err(format!(
                        "“{}” needs an assembly, a class and 1 to {MAX_PATH} field names.",
                        self.name
                    ));
                }
                if let Some(v) = value {
                    value_type.encode_text(v)?;
                }
                Ok(())
            }
            Implementation::UnityMethod {
                assembly,
                class,
                method,
                action,
                value,
                ..
            } => {
                if !names_ok(&[assembly, class, method]) {
                    return Err(format!(
                        "“{}” needs an assembly, a class and a method.",
                        self.name
                    ));
                }
                action.code(value.as_deref())?;
                Ok(())
            }
            Implementation::UnrealField {
                root,
                class,
                package,
                path,
                value_type,
                value,
            } => {
                let mut names: Vec<&str> = path.iter().map(String::as_str).collect();
                names.extend(class.as_deref());
                names.extend(package.as_deref());
                if path.is_empty() || path.len() > MAX_PATH || !names_ok(&names) {
                    return Err(format!(
                        "“{}” needs 1 to {MAX_PATH} property names.",
                        self.name
                    ));
                }
                if *root == UnrealRoot::Instance && class.is_none() {
                    return Err(format!(
                        "“{}” starts at an object but doesn't say of which class.",
                        self.name
                    ));
                }
                if let Some(v) = value {
                    value_type.encode_text(v)?;
                }
                Ok(())
            }
            Implementation::SaveEdit {
                dir,
                pattern,
                changes,
                ..
            } => {
                if pattern.trim().is_empty() || pattern.contains(['/', '\\']) {
                    return Err(format!(
                        "“{}” needs a file name pattern without folders, like file*.rpgsave.",
                        self.name
                    ));
                }
                if dir.split(['/', '\\']).any(|p| p == "..") {
                    return Err(format!("“{}”: the save folder can't use “..”.", self.name));
                }
                if changes.is_empty()
                    || changes.len() > MAX_SAVE_CHANGES
                    || changes.iter().any(|c| c.path.trim().is_empty())
                {
                    return Err(format!(
                        "“{}” must change 1 to {MAX_SAVE_CHANGES} values, each with a path.",
                        self.name
                    ));
                }
                Ok(())
            }
            Implementation::PointerValue {
                module,
                offsets,
                value_type,
                value,
                ..
            } => {
                if module.trim().is_empty() {
                    return Err(format!("“{}” doesn't say which module it's in.", self.name));
                }
                if offsets.len() > MAX_POINTER_HOPS {
                    return Err(format!(
                        "“{}” follows more than {MAX_POINTER_HOPS} pointers.",
                        self.name
                    ));
                }
                if let Some(v) = value {
                    value_type.encode_text(v)?;
                }
                Ok(())
            }
            Implementation::FindValue {
                value_type,
                encoding,
                ask,
                value,
            } => {
                if ask.trim().is_empty() {
                    return Err(format!(
                        "“{}” needs to say what the player reads in the game.",
                        self.name
                    ));
                }
                encoding.check_type(*value_type)?;
                if let Some(v) = value {
                    value_type.encode_text(v)?;
                }
                Ok(())
            }
        }
    }

    /// Whether it is applied in the game's memory when the trainer loads.
    /// Save edits and values found again by the player aren't.
    pub fn in_memory(&self) -> bool {
        !matches!(
            self.implementation,
            Implementation::SaveEdit { .. } | Implementation::FindValue { .. }
        )
    }

    /// Edit the newest matching save, keeping a backup in `backup_dir`.
    pub fn apply_save_edit(
        &self,
        places: &Places,
        backup_dir: &Path,
    ) -> Result<SaveApplied, String> {
        self.validate()?;
        let Implementation::SaveEdit {
            root,
            dir,
            pattern,
            changes,
        } = &self.implementation
        else {
            return Err(format!("“{}” isn't a save edit.", self.name));
        };
        let file = locate::newest(places, *root, dir, pattern)?;
        let bytes = read_save_file(&file)?;
        let save = Save::open(&bytes)?;
        let list: Vec<(String, String)> = changes
            .iter()
            .map(|c| (c.path.clone(), c.value.clone()))
            .collect();
        let out = save
            .edit(&list)
            .map_err(|e| format!("“{}” in {}: {e}", self.name, file.display()))?;
        let changed = changes
            .iter()
            .map(|c| {
                let old = save.leaf(&c.path).map_or("?".into(), |l| l.value.text());
                format!("{}: {old} → {}", c.path, c.value)
            })
            .collect();
        let backup = locate::write_with_backup(&file, &out, backup_dir)?;
        Ok(SaveApplied {
            file,
            backup,
            changed,
        })
    }

    /// Whether resolving it needs the game's Unity runtime.
    pub fn needs_unity(&self) -> bool {
        matches!(
            self.implementation,
            Implementation::UnityField { .. } | Implementation::UnityMethod { .. }
        )
    }

    /// Whether resolving it needs the game's Unreal reflection data.
    pub fn needs_unreal(&self) -> bool {
        matches!(self.implementation, Implementation::UnrealField { .. })
    }

    /// Find the cheat in the running game, checking the bytes there are
    /// the ones it was made for. Unity and Unreal cheats need the engine's
    /// connection in `engines`.
    pub fn resolve(
        &self,
        mem: &dyn MemorySource,
        modules: &[Module],
        engines: &Engines,
    ) -> Result<Resolved, String> {
        self.validate()?;
        let unity = engines.unity;
        let no_unity = || {
            format!(
                "“{}” needs the game's Unity runtime, which isn't available.",
                self.name
            )
        };
        let (module, pattern, offset, original, patched) = match &self.implementation {
            Implementation::AobPatch {
                module,
                pattern,
                offset,
                original,
                patched,
                ..
            } => (module, pattern, offset, original, patched),
            Implementation::UnityField {
                assembly,
                class,
                root,
                path,
                value_type,
                value,
            } => {
                let rt = unity.ok_or_else(no_unity)?;
                let root = match root {
                    FieldRoot::Static => Root::Static,
                    FieldRoot::Instance => Root::Instance(None),
                };
                let found = rt
                    .locate(Some(assembly), class, root, path)
                    .map_err(|e| format!("“{}”: {e}", self.name))?;
                let address = found.locator.resolve(mem)?;
                if let Some(t) = found.value_type
                    && t.size() != value_type.size()
                {
                    return Err(format!(
                        "“{}”: {} is now a {}, not a {}. The game may have been updated.",
                        self.name,
                        found.field.display_name(),
                        found.field.type_name,
                        value_type.label()
                    ));
                }
                return Ok(Resolved::Value {
                    locator: found.locator,
                    address,
                    value_type: *value_type,
                    hold: value
                        .as_deref()
                        .map(|v| value_type.encode_text(v))
                        .transpose()?,
                });
            }
            Implementation::UnityMethod {
                assembly,
                class,
                method,
                params,
                action,
                value,
            } => {
                let rt = unity.ok_or_else(no_unity)?;
                let at = |e: String| format!("“{}”: {e}", self.name);
                let c = rt.find_class(Some(assembly), class).map_err(at)?;
                let (_, m) = rt.find_method(&c, method, *params).map_err(at)?;
                let address = rt.method_code(&m).map_err(at)?;
                let patched = action.code(value.as_deref())?;
                let mut original = vec![0u8; patched.len()];
                mem.read(address, &mut original)?;
                return Ok(Resolved::Patch {
                    address,
                    original,
                    patched,
                });
            }
            Implementation::UnrealField {
                root,
                class,
                package,
                path,
                value_type,
                value,
            } => {
                let ue = engines.unreal.ok_or_else(|| {
                    format!(
                        "“{}” needs the game's Unreal data, which couldn't be read.",
                        self.name
                    )
                })?;
                let root = match root {
                    UnrealRoot::World => unreal::Root::World,
                    UnrealRoot::Instance => unreal::Root::Instance(None),
                };
                let found = ue
                    .locate(root, package.as_deref(), class.as_deref(), path)
                    .map_err(|e| format!("“{}”: {e}", self.name))?;
                let address = found.locator.resolve(mem)?;
                match found.value_type {
                    Some(t) if t.size() == value_type.size() => {}
                    _ => {
                        return Err(format!(
                            "“{}”: {} is now a {}, not a {}. The game may have been updated.",
                            self.name,
                            found.field.display_name(),
                            found.field.type_name,
                            value_type.label()
                        ));
                    }
                }
                return Ok(Resolved::Value {
                    locator: found.locator,
                    address,
                    value_type: *value_type,
                    hold: value
                        .as_deref()
                        .map(|v| value_type.encode_text(v))
                        .transpose()?,
                });
            }
            Implementation::PointerValue {
                module,
                offset,
                offsets,
                value_type,
                value,
            } => {
                let m = modules
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(module))
                    .ok_or_else(|| {
                        format!(
                            "{module} isn't loaded in the game, so “{}” can't be found.",
                            self.name
                        )
                    })?;
                if *offset >= m.size {
                    return Err(format!(
                        "“{}” is outside {module}. The game may have been updated since the table was made.",
                        self.name
                    ));
                }
                let locator = Locator {
                    base: m.base + offset,
                    hops: offsets.iter().map(|&o| o as u64).collect(),
                    pointer_size: if engines.pointer_size == 4 { 4 } else { 8 },
                    guard: None,
                    checks: Vec::new(),
                };
                // Pointers on the way are often empty until the game loads a
                // level; the entry follows the chain again on every use.
                let address = locator.resolve(mem).unwrap_or(locator.base);
                return Ok(Resolved::Value {
                    locator,
                    address,
                    value_type: *value_type,
                    hold: value
                        .as_deref()
                        .map(|v| value_type.encode_text(v))
                        .transpose()?,
                });
            }
            Implementation::SaveEdit { .. } | Implementation::FindValue { .. } => {
                return Err(format!(
                    "“{}” isn't applied in memory when the trainer loads.",
                    self.name
                ));
            }
        };
        let m = modules
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(module))
            .ok_or_else(|| {
                format!(
                    "{module} isn't loaded in the game, so “{}” can't be found.",
                    self.name
                )
            })?;
        let found = pattern::scan(mem, &Pattern::parse(pattern)?, Scope::Module(m), modules)?;
        let at = match found.as_slice() {
            [one] => one.address,
            [] => {
                return Err(format!(
                    "“{}” wasn't found in {module}. The game may have been updated since the trainer was made.",
                    self.name
                ));
            }
            many => {
                return Err(format!(
                    "“{}” matches {} places in {module}, so it can't be applied safely.",
                    self.name,
                    many.len()
                ));
            }
        };
        let address = at
            .checked_add_signed(*offset)
            .ok_or("The cheat's offset is out of range.")?;
        let original = parse_hex_bytes(original)?;
        let patched = parse_hex_bytes(patched)?;
        let mut now = vec![0u8; original.len()];
        mem.read(address, &mut now)?;
        if now != original {
            return Err(format!(
                "The code for “{}” at {} is {} instead of {}. The game may have been updated.",
                self.name,
                format_address(address),
                format_hex_bytes(&now),
                format_hex_bytes(&original)
            ));
        }
        Ok(Resolved::Patch {
            address,
            original,
            patched,
        })
    }
}

/// A save file's bytes, refusing files too large to be saves.
pub fn read_save_file(file: &Path) -> Result<Vec<u8>, String> {
    let size = fs::metadata(file)
        .map_err(|e| format!("Can't read {}: {e}", file.display()))?
        .len();
    if size > saves::MAX_SAVE {
        return Err(format!(
            "{} is {} MB, too large to be a save file.",
            file.display(),
            size >> 20
        ));
    }
    fs::read(file).map_err(|e| format!("Can't read {}: {e}", file.display()))
}

/// The Unity runtime of a game, when the profile has cheats that need it.
pub fn unity_for<'a>(
    profile: &Profile,
    exec: &'a dyn unity::Executor,
    modules: &[Module],
) -> Option<Result<Runtime<'a>, String>> {
    profile
        .cheats
        .iter()
        .any(Cheat::needs_unity)
        .then(|| Runtime::new(exec, modules))
}

/// The Unreal reflection data of a game, when the profile has cheats that
/// need it.
pub fn unreal_for<'a>(
    profile: &Profile,
    mem: &'a dyn MemorySource,
    modules: &[Module],
) -> Option<Result<Unreal<'a>, String>> {
    profile
        .cheats
        .iter()
        .any(Cheat::needs_unreal)
        .then(|| Unreal::new(mem, modules))
}

impl Profile {
    pub fn new(game: ProfileGame, created_with: Option<String>) -> Profile {
        let created_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Profile {
            schema: SCHEMA,
            id: format!("{}-{created_at}", slug(&game.name)),
            game,
            cheats: Vec::new(),
            created_with,
            created_at,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!(
                "This trainer uses format {}, but this version of Anything Trainer reads format {SCHEMA}.",
                self.schema
            ));
        }
        if !valid_id(&self.id) {
            return Err("The trainer's id may only use letters, digits, '-' and '_'.".into());
        }
        if self.cheats.is_empty() {
            return Err("The trainer has no cheats.".into());
        }
        for c in &self.cheats {
            c.validate()?;
        }
        Ok(())
    }

    /// Whether this profile was made for `identity`'s game.
    pub fn matches(&self, identity: &GameIdentity) -> bool {
        if let (Some(a), Some(b)) = (self.game.steam_app_id, identity.steam_app_id()) {
            return a == b;
        }
        let exe = identity
            .main_exe
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string());
        exe.is_some_and(|e| e.eq_ignore_ascii_case(&self.game.exe))
    }

    /// Put `cheat` in the place of the cheat with id `id`, keeping that id,
    /// and its hotkey unless the new cheat has one.
    pub fn replace_cheat(&mut self, id: &str, mut cheat: Cheat) -> Result<(), String> {
        cheat.validate()?;
        let old = self
            .cheats
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("The trainer has no cheat “{id}” to replace."))?;
        cheat.id = old.id.clone();
        if cheat.hotkey.as_deref().is_none_or(|h| h.trim().is_empty()) {
            cheat.hotkey = old.hotkey.clone();
        }
        *old = cheat;
        Ok(())
    }

    /// The cheat's id is unique within the profile.
    pub fn add_cheat(&mut self, mut cheat: Cheat) -> Result<(), String> {
        cheat.validate()?;
        let base = slug(&cheat.name);
        let mut id = base.clone();
        let mut n = 2;
        while self.cheats.iter().any(|c| c.id == id) {
            id = format!("{base}-{n}");
            n += 1;
        }
        cheat.id = id;
        self.cheats.push(cheat);
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// "Infinite Gold!" -> "infinite-gold".
pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    let out: String = out.chars().take(40).collect();
    if out.is_empty() {
        "trainer".into()
    } else {
        out
    }
}

/// Profiles saved as `<dir>/<id>.json`.
pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        ProfileStore { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        if !valid_id(id) {
            return Err("That isn't a valid trainer id.".into());
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    /// Every readable profile, newest first. Unreadable files are skipped.
    pub fn list(&self) -> Vec<Profile> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out: Vec<Profile> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| fs::read_to_string(e.path()).ok())
            .filter_map(|text| serde_json::from_str::<Profile>(&text).ok())
            .filter(|p| p.validate().is_ok())
            .collect();
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn load(&self, id: &str) -> Result<Profile, String> {
        let text = fs::read_to_string(self.path(id)?)
            .map_err(|e| format!("Couldn't read the trainer: {e}"))?;
        let profile: Profile =
            serde_json::from_str(&text).map_err(|e| format!("The trainer file is damaged: {e}"))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Write atomically: a crash never leaves half a file.
    pub fn save(&self, profile: &Profile) -> Result<(), String> {
        profile.validate()?;
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("Couldn't create the trainers folder: {e}"))?;
        let path = self.path(&profile.id)?;
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
        fs::write(&tmp, text).map_err(|e| format!("Couldn't save the trainer: {e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("Couldn't save the trainer: {e}"))
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        fs::remove_file(self.path(id)?).map_err(|e| format!("Couldn't delete the trainer: {e}"))
    }

    /// Copy the saved trainer to `<id>.json.bak`, replacing an older copy.
    /// Returns the copy's path.
    pub fn backup(&self, id: &str) -> Result<PathBuf, String> {
        let path = self.path(id)?;
        let bak = path.with_extension("json.bak");
        fs::copy(&path, &bak).map_err(|e| format!("Couldn't back up the trainer: {e}"))?;
        Ok(bak)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identify::{NameSource, Store};
    use crate::memory::FakeMemory;

    fn game() -> ProfileGame {
        ProfileGame {
            name: "Dummy Game".into(),
            steam_app_id: None,
            exe: "dummy-game.exe".into(),
            exe_size: Some(1234),
            engine: Some("Native".into()),
        }
    }

    fn cheat(name: &str, pattern: &str, offset: i64, original: &str, patched: &str) -> Cheat {
        Cheat {
            id: String::new(),
            name: name.into(),
            description: String::new(),
            hotkey: None,
            implementation: Implementation::AobPatch {
                module: "dummy-game.exe".into(),
                pattern: pattern.into(),
                offset,
                original: original.into(),
                patched: patched.into(),
                repair: None,
            },
        }
    }

    const BASE: u64 = 0x1_4000_0000;

    fn memory() -> (FakeMemory, Vec<Module>) {
        let mem = FakeMemory::new();
        let mut code = vec![0xCCu8; 0x100];
        code[0x40..0x46].copy_from_slice(&[0x55, 0x48, 0x29, 0x41, 0x10, 0xC3]);
        mem.add_region(BASE, code, false, true);
        let modules = vec![Module {
            name: "dummy-game.exe".into(),
            base: BASE,
            size: 0x100,
            path: "C:/g/dummy-game.exe".into(),
        }];
        (mem, modules)
    }

    #[test]
    fn resolves_a_patch_and_checks_original_bytes() {
        let (mem, modules) = memory();
        let c = cheat("No damage", "55 48 29 ?? 10", 2, "29 41 10", "90 90 90");
        let r = c.resolve(&mem, &modules, &Engines::default()).unwrap();
        assert_eq!(
            r,
            Resolved::Patch {
                address: BASE + 0x42,
                original: vec![0x29, 0x41, 0x10],
                patched: vec![0x90; 3]
            }
        );

        let wrong = cheat("No damage", "55 48 29 ?? 10", 2, "29 41 11", "90 90 90");
        assert!(
            wrong
                .resolve(&mem, &modules, &Engines::default())
                .unwrap_err()
                .contains("updated")
        );

        let missing = cheat("No damage", "55 48 2B", 2, "29", "90");
        assert!(
            missing
                .resolve(&mem, &modules, &Engines::default())
                .unwrap_err()
                .contains("wasn't found")
        );

        let many = cheat("Breaks", "CC CC", 0, "CC", "90");
        assert!(
            many.resolve(&mem, &modules, &Engines::default())
                .unwrap_err()
                .contains("places")
        );
    }

    #[test]
    fn validation_rejects_bad_cheats() {
        assert!(cheat("", "55", 0, "55", "90").validate().is_err());
        assert!(cheat("x", "zz", 0, "55", "90").validate().is_err());
        assert!(cheat("x", "55", 0, "55 48", "90").validate().is_err());
        assert!(cheat("x", "55", 0, "55", "55").validate().is_err());
        assert!(cheat("x", "55", 0, "55", "90").validate().is_ok());
    }

    #[test]
    fn ids_are_unique_and_files_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path().join("trainers"));
        let mut p = Profile::new(game(), Some("anthropic/claude-opus-5-5".into()));
        p.add_cheat(cheat("Infinite Gold!", "55 48", 1, "48", "90"))
            .unwrap();
        p.add_cheat(cheat("Infinite gold", "55 48", 1, "48", "90"))
            .unwrap();
        assert_eq!(p.cheats[0].id, "infinite-gold");
        assert_eq!(p.cheats[1].id, "infinite-gold-2");
        store.save(&p).unwrap();
        assert_eq!(store.load(&p.id).unwrap(), p);
        assert_eq!(store.list(), vec![p.clone()]);
        assert!(store.load("../etc").is_err());
        store.delete(&p.id).unwrap();
        assert!(store.list().is_empty());
    }

    #[test]
    fn replacing_a_cheat_keeps_its_id_and_hotkey() {
        let mut p = Profile::new(game(), None);
        let mut old = cheat("Infinite gold", "29 41 10 C3", 0, "29 41 10", "90 90 90");
        old.hotkey = Some("Ctrl+F1".into());
        p.add_cheat(old).unwrap();
        let new = cheat("Gold (v2)", "29 41 10 48", 0, "29 41 10", "90 90 90");
        p.replace_cheat("infinite-gold", new).unwrap();
        assert_eq!(p.cheats.len(), 1);
        assert_eq!(p.cheats[0].id, "infinite-gold");
        assert_eq!(p.cheats[0].name, "Gold (v2)");
        assert_eq!(p.cheats[0].hotkey.as_deref(), Some("Ctrl+F1"));
        let other = cheat("x", "29 41 10 C3", 0, "29 41 10", "90 90 90");
        assert!(p.replace_cheat("missing", other).is_err());
    }

    #[test]
    fn backups_sit_beside_the_trainer_and_are_not_listed() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path());
        let mut p = Profile::new(game(), None);
        p.add_cheat(cheat("Gold", "29 41 10 C3", 0, "29 41 10", "90 90 90"))
            .unwrap();
        store.save(&p).unwrap();
        let bak = store.backup(&p.id).unwrap();
        assert!(bak.to_string_lossy().ends_with(".json.bak"));
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn pointer_values_follow_their_chain_in_either_bitness() {
        let mem = FakeMemory::new();
        // game.exe+0x40 holds a pointer to an object; gold is at +0x2C.
        let mut statics = vec![0u8; 0x100];
        statics[0x40..0x48].copy_from_slice(&0x2000u64.to_le_bytes());
        mem.add_region(BASE, statics, true, false);
        mem.add_region(0x2000, vec![0u8; 0x40], true, false);
        let modules = vec![Module {
            name: "game.exe".into(),
            base: BASE,
            size: 0x100,
            path: String::new(),
        }];
        let gold = |offsets: Vec<i64>, offset: u64| Cheat {
            id: "gold".into(),
            name: "Gold".into(),
            description: String::new(),
            hotkey: None,
            implementation: Implementation::PointerValue {
                module: "GAME.exe".into(),
                offset,
                offsets,
                value_type: ValueType::I32,
                value: Some("999".into()),
            },
        };
        let wide = Engines::default();
        let r = gold(vec![0x2C], 0x40)
            .resolve(&mem, &modules, &wide)
            .unwrap();
        assert_eq!(r.address(), 0x202C);
        let Resolved::Value { hold, .. } = r else {
            panic!("not a value")
        };
        assert_eq!(hold, Some(999i32.to_le_bytes().to_vec()));
        // A plain module address.
        let fixed = gold(vec![], 0x80).resolve(&mem, &modules, &wide).unwrap();
        assert_eq!(fixed.address(), BASE + 0x80);
        // In a 32-bit game only 4 bytes are read: the upper half is junk here.
        mem.poke(BASE + 0x44, &[0xAA; 4]);
        let narrow = Engines {
            pointer_size: 4,
            ..Engines::default()
        };
        let r = gold(vec![0x2C], 0x40)
            .resolve(&mem, &modules, &narrow)
            .unwrap();
        assert_eq!(r.address(), 0x202C);
        // An empty pointer still gives an entry; the table follows it later.
        mem.poke(BASE + 0x40, &[0; 8]);
        assert!(
            gold(vec![0x2C], 0x40)
                .resolve(&mem, &modules, &wide)
                .is_ok()
        );
        let err = gold(vec![], 0x500)
            .resolve(&mem, &modules, &wide)
            .unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(gold(vec![0; 17], 0).validate().is_err());
    }

    #[test]
    fn empty_profiles_are_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path());
        assert!(store.save(&Profile::new(game(), None)).is_err());
    }

    #[test]
    fn json_uses_the_documented_shape() {
        let c = cheat("No damage", "55 48", 1, "48", "90");
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["implementation"]["type"], "aob_patch");
        assert_eq!(v["implementation"]["pattern"], "55 48");
    }

    #[test]
    fn matching_prefers_steam_ids_then_exe_names() {
        let mut identity = GameIdentity {
            name: "Dummy".into(),
            name_source: NameSource::FolderName,
            root: PathBuf::from("C:/g"),
            store: Store::Unknown,
            main_exe: Some(PathBuf::from("bin/Dummy-Game.EXE")),
            exe_info: None,
        };
        let mut p = Profile::new(game(), None);
        assert!(p.matches(&identity));
        identity.main_exe = Some(PathBuf::from("other.exe"));
        assert!(!p.matches(&identity));
        p.game.steam_app_id = Some(10);
        identity.store = Store::Steam { app_id: 10 };
        assert!(p.matches(&identity));
        identity.store = Store::Steam { app_id: 11 };
        identity.main_exe = Some(PathBuf::from("dummy-game.exe"));
        assert!(!p.matches(&identity));
    }

    fn unity_cheat(implementation: Implementation) -> Cheat {
        Cheat {
            id: String::new(),
            name: "Unity cheat".into(),
            description: String::new(),
            hotkey: None,
            implementation,
        }
    }

    #[test]
    fn unity_cheats_resolve_through_the_runtime() {
        use crate::unity::Backend;
        use crate::unity::fake::{FakeClass, FakeField, FakeMethod, FakeRuntime, static_data};

        let mut player = FakeClass::new(0, "Game", "Player");
        player.fields = vec![FakeField::new("gold", "System.Int32", 0x8).statik()];
        player.methods = vec![FakeMethod {
            name: "TakeDamage".into(),
            params: 1,
            returns: "System.Void".into(),
            code: 0x1_5000_0000,
            is_static: false,
        }];
        let game = FakeRuntime::new(Backend::Mono, &["Assembly-CSharp"], vec![player], true);
        game.mem
            .add_region(0x1_5000_0000, vec![0x55, 0x48, 0x8B, 0xEC], false, true);
        let modules = game.modules();
        let rt = Runtime::new(&game, &modules).unwrap();

        let gold = unity_cheat(Implementation::UnityField {
            assembly: "Assembly-CSharp".into(),
            class: "Game.Player".into(),
            root: FieldRoot::Static,
            path: vec!["gold".into()],
            value_type: ValueType::I32,
            value: Some("99999".into()),
        });
        assert!(gold.needs_unity());
        assert!(gold.resolve(&game, &modules, &Engines::default()).is_err());
        match gold.resolve(&game, &modules, &Engines::unity(&rt)).unwrap() {
            Resolved::Value { address, hold, .. } => {
                assert_eq!(address, static_data(0) + 8);
                assert_eq!(hold, Some(99999i32.to_le_bytes().to_vec()));
            }
            other => panic!("{other:?}"),
        }

        let wrong_type = unity_cheat(Implementation::UnityField {
            assembly: "Assembly-CSharp".into(),
            class: "Game.Player".into(),
            root: FieldRoot::Static,
            path: vec!["gold".into()],
            value_type: ValueType::F64,
            value: None,
        });
        assert!(
            wrong_type
                .resolve(&game, &modules, &Engines::unity(&rt))
                .unwrap_err()
                .contains("updated")
        );

        let god = unity_cheat(Implementation::UnityMethod {
            assembly: "Assembly-CSharp".into(),
            class: "Player".into(),
            method: "TakeDamage".into(),
            params: None,
            action: MethodAction::Skip,
            value: None,
        });
        assert_eq!(
            god.resolve(&game, &modules, &Engines::unity(&rt)).unwrap(),
            Resolved::Patch {
                address: 0x1_5000_0000,
                original: vec![0x55],
                patched: vec![0xC3],
            }
        );
        let v = serde_json::to_value(&god).unwrap();
        assert_eq!(v["implementation"]["type"], "unity_method");
        assert_eq!(v["implementation"]["action"], "skip");
        let v = serde_json::to_value(&gold).unwrap();
        assert_eq!(v["implementation"]["root"], "static");
        assert_eq!(v["implementation"]["valueType"], "i32");
    }

    #[test]
    fn unreal_cheats_are_checked_and_saved_by_name() {
        let cheat = |root, class: Option<&str>, path: &[&str]| {
            unity_cheat(Implementation::UnrealField {
                root,
                class: class.map(String::from),
                package: None,
                path: path.iter().map(|p| p.to_string()).collect(),
                value_type: ValueType::I32,
                value: Some("99999".into()),
            })
        };
        let gold = cheat(UnrealRoot::World, None, &["OwningGameInstance", "Gold"]);
        assert!(gold.validate().is_ok());
        assert!(gold.needs_unreal() && !gold.needs_unity());
        let v = serde_json::to_value(&gold).unwrap();
        assert_eq!(v["implementation"]["type"], "unreal_field");
        assert_eq!(v["implementation"]["root"], "world");
        let back: Cheat = serde_json::from_value(v).unwrap();
        assert_eq!(back, gold);
        assert!(
            gold.resolve(&FakeMemory::new(), &[], &Engines::default())
                .unwrap_err()
                .contains("Unreal")
        );
        let nameless = cheat(UnrealRoot::Instance, None, &["Gold"]);
        assert!(nameless.validate().unwrap_err().contains("which class"));
        assert!(cheat(UnrealRoot::World, None, &[]).validate().is_err());
    }

    #[test]
    fn save_edits_change_the_newest_save_with_a_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("game");
        let saves = game.join("www").join("save");
        fs::create_dir_all(&saves).unwrap();
        let json = r#"{"party":{"_gold":500}}"#;
        fs::write(
            saves.join("file1.rpgsave"),
            crate::saves::rpg_maker_mv(json),
        )
        .unwrap();
        let cheat = unity_cheat(Implementation::SaveEdit {
            root: locate::Root::Game,
            dir: "www/save".into(),
            pattern: "file*.rpgsave".into(),
            changes: vec![SaveChange {
                path: "party._gold".into(),
                value: "99999".into(),
            }],
        });
        assert!(!cheat.in_memory());
        let v = serde_json::to_value(&cheat).unwrap();
        assert_eq!(v["implementation"]["type"], "save_edit");
        assert_eq!(v["implementation"]["root"], "game");
        assert_eq!(serde_json::from_value::<Cheat>(v).unwrap(), cheat);

        let places = Places {
            game_dir: game.clone(),
            ..Places::default()
        };
        let backups = tmp.path().join("backups");
        let done = cheat.apply_save_edit(&places, &backups).unwrap();
        assert_eq!(done.changed, ["party._gold: 500 → 99999"]);
        let after = Save::open(&fs::read(&done.file).unwrap()).unwrap();
        assert_eq!(
            after.leaf("party._gold").unwrap().value,
            crate::saves::Scalar::Int(99999)
        );
        assert!(done.backup.exists());

        let mut bad = cheat.clone();
        if let Implementation::SaveEdit { pattern, .. } = &mut bad.implementation {
            *pattern = "../x".into();
        }
        assert!(bad.validate().is_err());
        assert!(
            cheat
                .resolve(&FakeMemory::new(), &[], &Engines::default())
                .is_err()
        );
    }

    #[test]
    fn find_value_cheats_check_the_engine_type() {
        let find = |value_type, encoding| {
            unity_cheat(Implementation::FindValue {
                value_type,
                encoding,
                ask: "your gold".into(),
                value: Some("9999".into()),
            })
        };
        let ok = find(ValueType::I64, Encoding::GodotVariant);
        assert!(ok.validate().is_ok() && !ok.in_memory());
        let v = serde_json::to_value(&ok).unwrap();
        assert_eq!(v["implementation"]["type"], "find_value");
        assert_eq!(v["implementation"]["encoding"], "godot_variant");
        assert!(
            find(ValueType::I32, Encoding::GodotVariant)
                .validate()
                .is_err()
        );
        assert!(
            find(ValueType::F64, Encoding::GameMakerReal)
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn method_actions_assemble_returns() {
        assert_eq!(MethodAction::Skip.code(None).unwrap(), vec![0xC3]);
        assert_eq!(
            MethodAction::ReturnInt.code(Some("1")).unwrap(),
            vec![0xB8, 1, 0, 0, 0, 0xC3]
        );
        let f = MethodAction::ReturnFloat.code(Some("2.5")).unwrap();
        let text: Vec<String> = crate::code::disassemble(&f, 0, "x64", 3)
            .iter()
            .map(|i| i.text.clone())
            .collect();
        assert_eq!(text, ["mov eax, 0x40200000", "movd xmm0, eax", "ret"]);
        assert!(MethodAction::ReturnInt.code(None).is_err());
        assert!(MethodAction::ReturnInt.code(Some("1e20")).is_err());
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Infinite Gold!"), "infinite-gold");
        assert_eq!(slug("  ##  "), "trainer");
        assert_eq!(slug("Ember Crown: Act II"), "ember-crown-act-ii");
    }
}
