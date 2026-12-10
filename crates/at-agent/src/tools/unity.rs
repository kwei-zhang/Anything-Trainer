//! Tools for Unity games: find values and code by the names in the game's
//! C# scripts, through the game's own scripting runtime, and save cheats
//! that find them again by name.

use at_core::memory::Locator;
use at_core::profile::{FieldRoot, MethodAction};
use at_core::unity::{self, ClassInfo, Located, Root, Runtime};

use super::*;

/// Most search results listed.
const MAX_HITS: usize = 40;
/// Most fields or methods listed for a class.
const MAX_MEMBERS: usize = 80;
/// Most objects listed.
const MAX_OBJECTS: usize = 8;

pub(super) fn specs() -> Vec<ToolSpec> {
    let class = json!({"type": "string", "description": "Class name, like Game.Player or Player."});
    let assembly = json!({"type": "string", "description": "Optional assembly, like Assembly-CSharp, when the class name is ambiguous."});
    let root = json!({"type": "string", "enum": ["static", "instance"], "description": "static: the path starts with a static field of the class (best: survives scene changes). instance: it starts at an object of the class."});
    let path = json!({"type": "array", "items": {"type": "string"}, "description": "Field names from the class to the value, each in the previous field's type, like [\"Instance\", \"player\", \"gold\"]."});
    let action = json!({"type": "string", "enum": ["skip", "return_int", "return_float"], "description": "skip: return at once (methods returning void). return_int: return value (bools: 1 true, 0 false). return_float: return value."});
    vec![
        ToolSpec {
            name: "unity_search",
            description: "Search the game's C# classes, fields and methods by name (Unity games). Give a few words, like \"gold money coins\" or \"health hp damage\". The first call reads the game's scripts, which takes a few seconds.",
            schema: json!({"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}),
        },
        ToolSpec {
            name: "unity_class",
            description: "List a class's fields (with types, offsets and, for static fields, current values) and methods.",
            schema: json!({"type": "object", "properties": {"class": class, "assembly": assembly}, "required": ["class"]}),
        },
        ToolSpec {
            name: "unity_objects",
            description: "Find the live objects of a class (exactly that class) and show their number fields. Takes a few seconds.",
            schema: json!({"type": "object", "properties": {"class": class, "assembly": assembly}, "required": ["class"]}),
        },
        ToolSpec {
            name: "unity_field",
            description: "Follow a path of fields to a value and read it. Returns its current address, which write_value and find_writers accept.",
            schema: json!({"type": "object", "properties": {
                "class": class, "assembly": assembly, "root": root, "path": path,
                "object": {"type": "string", "description": "For root instance: the object's address from unity_objects, when there are several."}
            }, "required": ["class", "root", "path"]}),
        },
        ToolSpec {
            name: "unity_method",
            description: "Find a method's compiled code and disassemble its start.",
            schema: json!({"type": "object", "properties": {
                "class": class, "assembly": assembly,
                "method": {"type": "string"},
                "params": {"type": "integer", "minimum": 0, "description": "Parameter count, to pick an overload."}
            }, "required": ["class", "method"]}),
        },
        ToolSpec {
            name: "patch_method",
            description: "Test a method cheat: make the method return at once (or return a value) instead of running, such as skip on Player.TakeDamage. Ask the player to check the effect. Undo with revert_patch.",
            schema: json!({"type": "object", "properties": {
                "class": class, "assembly": assembly,
                "method": {"type": "string"},
                "params": {"type": "integer", "minimum": 0},
                "action": action,
                "value": {"type": "string", "description": "For return_int and return_float."}
            }, "required": ["class", "method", "action"]}),
        },
        ToolSpec {
            name: "save_unity_field",
            description: "Save a cheat that holds a field at a value (\"Infinite Gold\": hold gold at 99999), found again by name whenever the game runs. Test the value with write_value first. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "Short, like Infinite Gold."},
                "description": {"type": "string", "description": "One sentence for the player."},
                "class": class, "assembly": assembly, "root": root, "path": path,
                "value_type": {"type": "string", "enum": VALUE_TYPES, "description": "Optional; taken from the field's type."},
                "value": {"type": "string", "description": "Value to hold. Omit to hold whatever it is when the cheat is switched on."},
                "hotkey": {"type": "string", "description": "Optional suggestion like Ctrl+F1."}
            }, "required": ["name", "class", "root", "path"]}),
        },
        ToolSpec {
            name: "save_unity_method",
            description: "Save a method cheat tested with patch_method, found again by name whenever the game runs. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "description": {"type": "string"},
                "class": class, "assembly": assembly,
                "method": {"type": "string"},
                "params": {"type": "integer", "minimum": 0},
                "action": action,
                "value": {"type": "string"},
                "hotkey": {"type": "string"}
            }, "required": ["name", "class", "method", "action"]}),
        },
    ]
}

pub(super) fn describe(name: &str, input: &Value) -> Option<String> {
    let s = |k: &str| opt_text(input, k).unwrap_or_default();
    let path = path_of(input).map(|p| p.join(".")).unwrap_or_default();
    Some(match name {
        "unity_search" => format!("Searching the game's scripts for {}", s("query")),
        "unity_class" => format!("Reading class {}", s("class")),
        "unity_objects" => format!("Finding {} objects", s("class")),
        "unity_field" => format!("Reading {}.{path}", s("class")),
        "unity_method" => format!("Finding {}.{}", s("class"), s("method")),
        "patch_method" => format!("Testing a patch on {}.{}", s("class"), s("method")),
        "save_unity_field" | "save_unity_method" => format!("Saving “{}”", s("name")),
        _ => return None,
    })
}

pub(super) fn path_of(input: &Value) -> Res<Vec<String>> {
    let path: Vec<String> = match field(input, "path") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(|s| s.trim().to_string()))
            .collect::<Option<_>>()
            .ok_or("`path` must be a list of field names.")?,
        Some(Value::String(s)) => s.split('.').map(|p| p.trim().to_string()).collect(),
        _ => return Err("`path` is required.".into()),
    };
    if path.is_empty() || path.iter().any(String::is_empty) {
        return Err("`path` needs at least one field name.".into());
    }
    Ok(path)
}

fn root_of(input: &Value) -> Res<Root> {
    match text(input, "root")?.to_lowercase().as_str() {
        "static" => Ok(Root::Static),
        "instance" => Ok(Root::Instance(
            opt_text(input, "object")
                .map(|a| parse_address(&a))
                .transpose()?,
        )),
        other => Err(format!("`root` must be static or instance, not {other}.")),
    }
}

fn action_of(input: &Value) -> Res<MethodAction> {
    let a = text(input, "action")?;
    serde_json::from_value(Value::String(a.to_lowercase()))
        .map_err(|_| "`action` must be skip, return_int or return_float.".to_string())
}

fn params_of(input: &Value) -> Res<Option<u32>> {
    field(input, "params")
        .map(|_| number(input, "params", 0).map(|n| n as u32))
        .transpose()
}

pub(super) fn describe_locator(l: &Locator) -> String {
    let mut out = format_address(l.base);
    for hop in &l.hops {
        out = format!("[{out}]+0x{hop:X}");
    }
    out
}

/// The value at `located` now, as text.
pub(super) fn read_value(mem: &dyn MemorySource, located: &Located) -> Res<(u64, String)> {
    let addr = located.locator.resolve(mem)?;
    let text = match located.value_type {
        Some(t) => {
            let mut b = vec![0u8; t.size()];
            mem.read(addr, &mut b)?;
            format!("{} ({})", t.format(&b), t.label())
        }
        None => {
            let mut b = [0u8; 8];
            mem.read(addr, &mut b)?;
            format!(
                "{} (a {}; not a number)",
                format_address(u64::from_le_bytes(b)),
                located.field.type_name
            )
        }
    };
    Ok((addr, text))
}

impl Tools {
    /// Run `f` with a connection to the game's Unity runtime.
    async fn with_runtime<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Runtime<'_>, &dyn GameAccess) -> Res<T> + Send + 'static,
    ) -> Res<T> {
        let game = Arc::clone(&self.game);
        blocking(move || {
            if game.info().arch != "x64" {
                return Err("The Unity tools work only for 64-bit games. Use the scan route.".into());
            }
            let exec = game
                .executor()
                .ok_or("This build can't call into the game, so the Unity tools aren't available here. Use the scan route.")?;
            let modules = game.modules()?;
            let rt = Runtime::new(exec, &modules)?;
            f(&rt, &*game)
        })
        .await
    }

    pub(super) async fn unity_tool(&self, name: &str, input: &Value) -> Option<Res<Outcome>> {
        Some(match name {
            "unity_search" => self.unity_search(input).await,
            "unity_class" => self.unity_class(input).await,
            "unity_objects" => self.unity_objects(input).await,
            "unity_field" => self.unity_field(input).await,
            "unity_method" => self.unity_method(input).await,
            "patch_method" => self.patch_method(input).await,
            "save_unity_field" => self.save_unity_field(input).await,
            "save_unity_method" => self.save_unity_method(input).await,
            _ => return None,
        })
    }

    async fn unity_search(&self, input: &Value) -> Res<Outcome> {
        let query = text(input, "query")?;
        let cached = self.unity_index.lock().unwrap().clone();
        let index = match cached {
            Some(i) => i,
            None => {
                let index = Arc::new(self.with_runtime(|rt, _| rt.index()).await?);
                *self.unity_index.lock().unwrap() = Some(Arc::clone(&index));
                index
            }
        };
        let hits = index.search(&query, MAX_HITS);
        let lines: Vec<String> = hits.iter().map(|h| h.line()).collect();
        let summary = plural(hits.len() as u64, "match");
        if hits.is_empty() {
            return Ok(Outcome::ok(
                format!(
                    "Nothing in the game's {} classes matches \"{query}\". Try other words (synonyms, the game's own terms), or the scan route.",
                    index.classes.len()
                ),
                summary,
            ));
        }
        Ok(Outcome::ok(
            format!(
                "{summary} in the game's own scripts ({} classes, {} fields, {} methods):\n{}",
                index.classes.len(),
                index.field_count(),
                index.method_count(),
                lines.join("\n")
            ),
            summary,
        ))
    }

    async fn unity_class(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        self.with_runtime(move |rt, game| {
            let c = rt.find_class(assembly.as_deref(), &class)?;
            let lineage = rt.lineage(c.ptr)?;
            let ptrs: Vec<u64> = lineage.iter().map(|l| l.ptr).collect();
            let fields = rt.fields(&ptrs)?;
            let methods = rt.methods(&ptrs[..1])?;
            let mut lines = vec![format!(
                "class {} [{}]{}",
                c.full_name(),
                c.image,
                lineage
                    .get(1)
                    .map(|p| format!(" : {}", p.full_name()))
                    .unwrap_or_default()
            )];
            let mut shown = 0;
            for (owner, list) in lineage.iter().zip(&fields) {
                if list.is_empty() || shown >= MAX_MEMBERS {
                    continue;
                }
                let statics = if list.iter().any(|f| f.is_static) {
                    rt.static_data(owner.ptr).ok().flatten()
                } else {
                    None
                };
                lines.push(if owner.ptr == c.ptr {
                    "Fields:".into()
                } else {
                    format!("Fields from {}:", owner.full_name())
                });
                for f in list.iter().take(MAX_MEMBERS - shown) {
                    shown += 1;
                    let place = match (f.offset, f.is_static) {
                        (None, _) => " (constant)".to_string(),
                        (Some(o), false) => format!(" at +0x{o:X}"),
                        (Some(o), true) => {
                            let now = statics
                                .and_then(|base| {
                                    let t = f.value_type().unwrap_or(ValueType::U64);
                                    let mut b = vec![0u8; t.size()];
                                    game.memory()
                                        .read(base + u64::from(o), &mut b)
                                        .ok()
                                        .map(|_| match f.value_type() {
                                            Some(t) => t.format(&b),
                                            None => format_address(u64::from_le_bytes(
                                                b[..8].try_into().unwrap(),
                                            )),
                                        })
                                })
                                .map(|v| format!(", now {v}"))
                                .unwrap_or_default();
                            format!(" (static{now})")
                        }
                    };
                    lines.push(format!("  {}: {}{place}", f.display_name(), f.type_name));
                }
            }
            if let Some(own) = methods.first().filter(|m| !m.is_empty()) {
                lines.push("Methods:".into());
                for m in own.iter().take(MAX_MEMBERS) {
                    lines.push(format!(
                        "  {}{}({} params) -> {}",
                        if m.is_static { "static " } else { "" },
                        m.name,
                        m.params,
                        m.returns
                    ));
                }
            }
            Ok(Outcome::ok(lines.join("\n"), c.full_name()))
        })
        .await
    }

    async fn unity_objects(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        self.with_runtime(move |rt, game| {
            let c = rt.find_class(assembly.as_deref(), &class)?;
            let objects = rt.instances(&c)?;
            let numbers: Vec<_> = rt
                .all_fields(c.ptr)?
                .into_iter()
                .filter(|(_, f)| !f.is_static && f.value_type().is_some() && f.offset.is_some())
                .map(|(_, f)| f)
                .take(12)
                .collect();
            let mut lines = vec![format!(
                "{} live {} {}:",
                objects.len(),
                c.full_name(),
                if objects.len() == 1 { "object" } else { "objects" }
            )];
            for &obj in objects.iter().take(MAX_OBJECTS) {
                let values: Vec<String> = numbers
                    .iter()
                    .map(|f| {
                        let t = f.value_type().unwrap();
                        let mut b = vec![0u8; t.size()];
                        let at = obj + u64::from(f.offset.unwrap());
                        let v = match game.memory().read(at, &mut b) {
                            Ok(()) => t.format(&b),
                            Err(_) => "?".into(),
                        };
                        format!("{}={v}", f.display_name())
                    })
                    .collect();
                lines.push(format!("{}: {}", format_address(obj), values.join(", ")));
            }
            if objects.is_empty() {
                lines.push("None right now: the game may create it later (in a level, after loading a save), or the objects are of a subclass.".into());
            }
            Ok(Outcome::ok(
                lines.join("\n"),
                plural(objects.len() as u64, "object"),
            ))
        })
        .await
    }

    async fn unity_field(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        let root = root_of(input)?;
        let path = path_of(input)?;
        self.with_runtime(move |rt, game| {
            let located = rt.locate(assembly.as_deref(), &class, root, &path)?;
            let (addr, value) = read_value(game.memory(), &located)?;
            let save = match root {
                Root::Static => "It survives scene changes, so save_unity_field can use this path.",
                Root::Instance(_) => "Saved cheats starting at an object need the class to have exactly one live object; a static path is more reliable.",
            };
            Ok(Outcome::ok(
                format!(
                    "{}.{} = {value}\nAddress now: {} (found as {})\nField type: {}\n{save}",
                    located.class.full_name(),
                    path.join("."),
                    format_address(addr),
                    describe_locator(&located.locator),
                    located.field.type_name,
                ),
                value,
            ))
        })
        .await
    }

    async fn unity_method(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        let method = text(input, "method")?;
        let params = params_of(input)?;
        self.with_runtime(move |rt, game| {
            let c = rt.find_class(assembly.as_deref(), &class)?;
            let (owner, m) = rt.find_method(&c, &method, params)?;
            let code_at = rt.method_code(&m)?;
            let mut buf = vec![0u8; 16 * code::MAX_INSTRUCTION];
            let mut len = buf.len();
            while len > 0 && game.memory().read(code_at, &mut buf[..len]).is_err() {
                len /= 2;
            }
            let modules = game.modules().unwrap_or_default();
            let lines: Vec<String> = code::disassemble(&buf[..len], code_at, "x64", 16)
                .iter()
                .map(|i| i.line())
                .collect();
            Ok(Outcome::ok(
                format!(
                    "{}.{}({} params) -> {} starts at {} ({}):\n{}",
                    owner.full_name(),
                    m.name,
                    m.params,
                    m.returns,
                    format_address(code_at),
                    describe_address(&modules, code_at),
                    lines.join("\n")
                ),
                format!("{} at {}", m.name, format_address(code_at)),
            ))
        })
        .await
    }

    async fn patch_method(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        let method = text(input, "method")?;
        let params = params_of(input)?;
        let action = action_of(input)?;
        let value = opt_text(input, "value");
        let bytes = action.code(value.as_deref())?;
        let (label, address) = self
            .with_runtime(move |rt, _| {
                let c = rt.find_class(assembly.as_deref(), &class)?;
                let (owner, m) = rt.find_method(&c, &method, params)?;
                Ok((
                    format!("{}.{}", owner.full_name(), m.name),
                    rt.method_code(&m)?,
                ))
            })
            .await?;
        self.consent(&format!("change what {label} does")).await?;
        let mut before = vec![0u8; bytes.len()];
        self.game.memory().read(address, &mut before)?;
        let id = self
            .game
            .apply_patch(address, &bytes, &format!("{label}: {action:?}"))?;
        self.patches.lock().unwrap().insert(
            id,
            TestPatch {
                address,
                len: bytes.len(),
            },
        );
        Ok(Outcome::ok(
            format!(
                "Patch {id}: {label} now returns at once ({} -> {}). Ask the player to check the effect in game, including that enemies and other characters still behave normally.",
                format_hex_bytes(&before),
                format_hex_bytes(&bytes)
            ),
            format!("Patch {id} applied"),
        ))
    }

    async fn save_unity_field(&self, input: &Value) -> Res<Outcome> {
        let name = text(input, "name")?;
        let description = opt_text(input, "description").unwrap_or_default();
        let hotkey = opt_text(input, "hotkey");
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        let root = root_of(input)?;
        let saved_root = match root {
            Root::Static => FieldRoot::Static,
            Root::Instance(_) => FieldRoot::Instance,
        };
        let path = path_of(input)?;
        let value = opt_text(input, "value");
        let given_type = field(input, "value_type")
            .map(|_| value_type(input))
            .transpose()?;
        let cheat = self
            .with_runtime(move |rt, game| {
                // Saved cheats always look for the object again.
                let located = rt.locate(assembly.as_deref(), &class, root, &path)?;
                if let Root::Instance(_) = root {
                    let n = rt.instances(&located.class)?.len();
                    if n != 1 {
                        return Err(format!(
                            "{n} {} objects exist, so a saved cheat couldn't tell which to use. Find a path from a static field instead (search for Instance, Manager or a static field holding this object).",
                            located.class.full_name()
                        ));
                    }
                }
                let value_type = given_type.or(located.value_type).ok_or_else(|| {
                    format!(
                        "{} is a {}, not a number. Continue the path to a number field.",
                        located.field.display_name(),
                        located.field.type_name
                    )
                })?;
                let cheat = Cheat {
                    id: String::new(),
                    name,
                    description,
                    hotkey,
                    implementation: Implementation::UnityField {
                        assembly: located.class.image.clone(),
                        class: located.class.full_name(),
                        root: saved_root,
                        path,
                        value_type,
                        value,
                    },
                };
                let modules = game.modules()?;
                cheat.resolve(game.memory(), &modules, &Engines::unity(rt))?;
                Ok(cheat)
            })
            .await?;
        self.confirm_and_save(cheat).await
    }

    async fn save_unity_method(&self, input: &Value) -> Res<Outcome> {
        let name = text(input, "name")?;
        let description = opt_text(input, "description").unwrap_or_default();
        let hotkey = opt_text(input, "hotkey");
        let class = text(input, "class")?;
        let assembly = opt_text(input, "assembly");
        let method = text(input, "method")?;
        let params = params_of(input)?;
        let action = action_of(input)?;
        let value = opt_text(input, "value");
        let len = action.code(value.as_deref())?.len() as u64;
        let (owner, m, address): (ClassInfo, unity::Method, u64) = self
            .with_runtime(move |rt, _| {
                let c = rt.find_class(assembly.as_deref(), &class)?;
                let (owner, m) = rt.find_method(&c, &method, params)?;
                let at = rt.method_code(&m)?;
                Ok((owner, m, at))
            })
            .await?;
        // The original code must be in place to be recorded.
        self.undo_test_patches(address, len)?;
        let cheat = Cheat {
            id: String::new(),
            name,
            description,
            hotkey,
            implementation: Implementation::UnityMethod {
                assembly: owner.image.clone(),
                class: owner.full_name(),
                method: m.name.clone(),
                params: Some(m.params),
                action,
                value,
            },
        };
        let check = cheat.clone();
        self.with_runtime(move |rt, game| {
            let modules = game.modules()?;
            check
                .resolve(game.memory(), &modules, &Engines::unity(rt))
                .map(|_| ())
        })
        .await?;
        self.confirm_and_save(cheat).await
    }
}
