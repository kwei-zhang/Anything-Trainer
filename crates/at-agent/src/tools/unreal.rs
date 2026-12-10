//! Tools for Unreal Engine games: find values by the names in the game's
//! reflection data (its C++ and blueprint classes), and save cheats that
//! find them again by name.

use at_core::memory::read_u64;
use at_core::profile::UnrealRoot;
use at_core::unreal::{Field, Root, Unreal};

use super::unity::{describe_locator, path_of, read_value};
use super::*;

/// Most search results listed.
const MAX_HITS: usize = 40;
/// Most properties listed for a class.
const MAX_MEMBERS: usize = 80;
/// Most objects listed.
const MAX_OBJECTS: usize = 8;
/// Number properties shown per object.
const MAX_VALUES: usize = 12;

pub(super) fn specs() -> Vec<ToolSpec> {
    let class = json!({"type": "string", "description": "Class or struct name as the game has it, like BP_Hero_C, HeroCharacter or Pawn (A/U/F prefixes are optional)."});
    let package = json!({"type": "string", "description": "Optional package, like /Script/MyGame or /Game/Blueprints/BP_Hero, when the name is ambiguous."});
    let root = json!({"type": "string", "enum": ["world", "instance"], "description": "world: the path starts at the current world (GWorld); best, it survives level changes. instance: it starts at the only live object of `class`."});
    let path = json!({"type": "array", "items": {"type": "string"}, "description": "Property names from the root to the value, each in the previous one's type, with [i] for list items, like [\"OwningGameInstance\", \"LocalPlayers[0]\", \"PlayerController\", \"Pawn\", \"Health\"]."});
    vec![
        ToolSpec {
            name: "ue_search",
            description: "Search the game's classes, structs and properties by name (Unreal games). Give a few words, like \"gold money coins\" or \"health hp\". Covers the game's own C++ and blueprints; set engine to include the engine's classes. The first call reads the game's data, which takes a few seconds.",
            schema: json!({"type": "object", "properties": {
                "query": {"type": "string"},
                "engine": {"type": "boolean", "description": "Include engine classes (Pawn, PlayerController…)."}
            }, "required": ["query"]}),
        },
        ToolSpec {
            name: "ue_class",
            description: "List a class's or struct's properties (types and offsets), its own first, then its parents'.",
            schema: json!({"type": "object", "properties": {"class": class, "package": package}, "required": ["class"]}),
        },
        ToolSpec {
            name: "ue_objects",
            description: "Find the live objects of a class (and its subclasses) and show their number properties.",
            schema: json!({"type": "object", "properties": {"class": class, "package": package}, "required": ["class"]}),
        },
        ToolSpec {
            name: "ue_field",
            description: "Follow a path of properties to a value and read it. Returns its current address, which write_value and find_writers accept. For an object on the way, it says the object's real class, whose properties continue the path.",
            schema: json!({"type": "object", "properties": {
                "root": root, "class": class, "package": package, "path": path,
                "object": {"type": "string", "description": "For root instance: the object's address from ue_objects, when there are several."}
            }, "required": ["root", "path"]}),
        },
        ToolSpec {
            name: "save_ue_field",
            description: "Save a cheat that holds a property at a value (\"Infinite Gold\": hold Gold at 99999), found again by name whenever the game runs. Test the value with write_value first. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "Short, like Infinite Gold."},
                "description": {"type": "string", "description": "One sentence for the player."},
                "root": root, "class": class, "package": package, "path": path,
                "value_type": {"type": "string", "enum": VALUE_TYPES, "description": "Optional; taken from the property's type."},
                "value": {"type": "string", "description": "Value to hold. Omit to hold whatever it is when the cheat is switched on."},
                "hotkey": {"type": "string", "description": "Optional suggestion like Ctrl+F1."}
            }, "required": ["name", "root", "path"]}),
        },
    ]
}

pub(super) fn describe(name: &str, input: &Value) -> Option<String> {
    let s = |k: &str| opt_text(input, k).unwrap_or_default();
    let path = path_of(input).map(|p| p.join(".")).unwrap_or_default();
    Some(match name {
        "ue_search" => format!("Searching the game's classes for {}", s("query")),
        "ue_class" => format!("Reading class {}", s("class")),
        "ue_objects" => format!("Finding {} objects", s("class")),
        "ue_field" => match s("root").as_str() {
            "instance" => format!("Reading {}.{path}", s("class")),
            _ => format!("Reading World.{path}"),
        },
        "save_ue_field" => format!("Saving “{}”", s("name")),
        _ => return None,
    })
}

fn root_of(input: &Value) -> Res<Root> {
    match text(input, "root")?.to_lowercase().as_str() {
        "world" => Ok(Root::World),
        "instance" => Ok(Root::Instance(
            opt_text(input, "object")
                .map(|a| parse_address(&a))
                .transpose()?,
        )),
        other => Err(format!("`root` must be world or instance, not {other}.")),
    }
}

/// What the AI can do next with a property that isn't a number.
fn next_hint(ue: &Unreal, mem: &dyn MemorySource, addr: u64, field: &Field) -> String {
    let t = &field.type_name;
    if t.ends_with('*') {
        return match read_u64(mem, addr) {
            Ok(0) => "It is empty right now.".into(),
            Ok(obj) => match ue.class_of(obj) {
                Ok(c) => format!(
                    "It points to a {} object ({}); continue the path with that class's properties (ue_class {}).",
                    c.name,
                    ue.object_name(obj).unwrap_or_default(),
                    c.name
                ),
                Err(_) => "It points to an object of unknown class.".into(),
            },
            Err(e) => e,
        };
    }
    if t.starts_with("TArray<") {
        let mut n = [0u8; 4];
        let count = mem
            .read(addr + 8, &mut n)
            .map(|_| u32::from_le_bytes(n))
            .unwrap_or(0);
        return format!(
            "It is a list of {count} items; continue with {}[0].",
            field.display_name()
        );
    }
    if field.type_ptr != 0 {
        return format!(
            "It is a {t} struct; continue the path into its properties (ue_class {t})."
        );
    }
    if t.starts_with("bitfield") {
        return "It is one bit of a byte shared with other flags, so it can't be held. Look for a number that does the same."
            .into();
    }
    String::new()
}

impl Tools {
    /// Run `f` with the game's Unreal reflection data.
    async fn with_unreal<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Unreal<'_>, &dyn GameAccess) -> Res<T> + Send + 'static,
    ) -> Res<T> {
        let game = Arc::clone(&self.game);
        let cache = Arc::clone(&self.unreal_layout);
        blocking(move || {
            if game.info().arch != "x64" {
                return Err(
                    "The Unreal tools work only for 64-bit games. Use the scan route.".into(),
                );
            }
            let mem = game.memory();
            let known = cache.lock().unwrap().clone();
            let ue = match known {
                Some(layout) => Unreal::with_layout(mem, layout),
                None => {
                    let ue = Unreal::new(mem, &game.modules()?)?;
                    *cache.lock().unwrap() = Some(ue.layout().clone());
                    ue
                }
            };
            f(&ue, &*game)
        })
        .await
    }

    pub(super) async fn unreal_tool(&self, name: &str, input: &Value) -> Option<Res<Outcome>> {
        Some(match name {
            "ue_search" => self.ue_search(input).await,
            "ue_class" => self.ue_class(input).await,
            "ue_objects" => self.ue_objects(input).await,
            "ue_field" => self.ue_field(input).await,
            "save_ue_field" => self.save_ue_field(input).await,
            _ => return None,
        })
    }

    async fn ue_search(&self, input: &Value) -> Res<Outcome> {
        let query = text(input, "query")?;
        let engine = field(input, "engine").and_then(Value::as_bool) == Some(true);
        let cached = self.unreal_index.lock().unwrap().get(&engine).cloned();
        let index = match cached {
            Some(i) => i,
            None => {
                let index = Arc::new(self.with_unreal(move |ue, _| ue.index(engine)).await?);
                self.unreal_index
                    .lock()
                    .unwrap()
                    .insert(engine, Arc::clone(&index));
                index
            }
        };
        let hits = index.search(&query, MAX_HITS);
        let summary = plural(hits.len() as u64, "match");
        let scope = if engine {
            "game's and engine's"
        } else {
            "game's own"
        };
        if hits.is_empty() {
            return Ok(Outcome::ok(
                format!(
                    "Nothing in the {scope} {} classes matches \"{query}\". Try other words (synonyms, the game's own terms){}, or the scan route.",
                    index.classes.len(),
                    if engine { "" } else { ", engine: true" }
                ),
                summary,
            ));
        }
        let lines: Vec<String> = hits.iter().map(|h| h.line()).collect();
        Ok(Outcome::ok(
            format!(
                "{summary} in the {scope} classes ({} classes, {} properties):\n{}",
                index.classes.len(),
                index.field_count(),
                lines.join("\n")
            ),
            summary,
        ))
    }

    async fn ue_class(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let package = opt_text(input, "package");
        self.with_unreal(move |ue, _| {
            let c = ue.find_class(package.as_deref(), &class)?;
            let lineage = ue.lineage(c.ptr)?;
            let parents: Vec<&str> = lineage.iter().skip(1).map(|l| l.name.as_str()).collect();
            let mut lines = vec![format!(
                "{} [{}]{}",
                c.name,
                c.image,
                if parents.is_empty() {
                    String::new()
                } else {
                    format!(" : {}", parents.join(" : "))
                }
            )];
            let mut shown = 0;
            for owner in &lineage {
                let fields = ue.fields(owner.ptr)?;
                if fields.is_empty() || shown >= MAX_MEMBERS {
                    continue;
                }
                lines.push(if owner.ptr == c.ptr {
                    "Properties:".into()
                } else {
                    format!("Properties from {}:", owner.name)
                });
                for f in fields.iter().take(MAX_MEMBERS - shown) {
                    shown += 1;
                    lines.push(format!(
                        "  {}: {} at +0x{:X}",
                        f.display_name(),
                        f.type_name,
                        f.offset.unwrap_or(0)
                    ));
                }
            }
            if shown >= MAX_MEMBERS {
                lines.push(format!("(first {MAX_MEMBERS} properties shown)"));
            }
            Ok(Outcome::ok(lines.join("\n"), c.name))
        })
        .await
    }

    async fn ue_objects(&self, input: &Value) -> Res<Outcome> {
        let class = text(input, "class")?;
        let package = opt_text(input, "package");
        self.with_unreal(move |ue, game| {
            let c = ue.find_class(package.as_deref(), &class)?;
            let objects = ue.instances(&c)?;
            let mut lines = vec![format!(
                "{} live {} {}:",
                objects.len(),
                c.name,
                if objects.len() == 1 {
                    "object"
                } else {
                    "objects"
                }
            )];
            let mut numbers: HashMap<u64, Vec<Field>> = HashMap::new();
            for &obj in objects.iter().take(MAX_OBJECTS) {
                let actual = ue.class_of(obj)?;
                let list = match numbers.entry(actual.ptr) {
                    std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::hash_map::Entry::Vacant(e) => e.insert(
                        ue.all_fields(actual.ptr)?
                            .into_iter()
                            .map(|(_, f)| f)
                            .filter(|f| f.value_type().is_some())
                            .take(MAX_VALUES)
                            .collect(),
                    ),
                };
                let values: Vec<String> = list
                    .iter()
                    .map(|f| {
                        let t = f.value_type().unwrap();
                        let mut b = vec![0u8; t.size()];
                        let at = obj + u64::from(f.offset.unwrap_or(0));
                        let v = match game.memory().read(at, &mut b) {
                            Ok(()) => t.format(&b),
                            Err(_) => "?".into(),
                        };
                        format!("{}={v}", f.display_name())
                    })
                    .collect();
                lines.push(format!(
                    "{} {} ({}): {}",
                    format_address(obj),
                    ue.object_name(obj).unwrap_or_default(),
                    actual.name,
                    values.join(", ")
                ));
            }
            if objects.is_empty() {
                lines.push("None right now: the game may create it later (in a level, after loading a save).".into());
            }
            Ok(Outcome::ok(
                lines.join("\n"),
                plural(objects.len() as u64, "object"),
            ))
        })
        .await
    }

    async fn ue_field(&self, input: &Value) -> Res<Outcome> {
        let root = root_of(input)?;
        let class = opt_text(input, "class");
        let package = opt_text(input, "package");
        let path = path_of(input)?;
        self.with_unreal(move |ue, game| {
            let located = ue.locate(root, package.as_deref(), class.as_deref(), &path)?;
            let (addr, value) = read_value(game.memory(), &located)?;
            let start = match root {
                Root::World => "World".to_string(),
                Root::Instance(_) => located.class.name.clone(),
            };
            let hint = if located.value_type.is_some() {
                match root {
                    Root::World => "It is found from the world, so save_ue_field can use this path.".to_string(),
                    Root::Instance(_) => "Saved cheats starting at an object need the class to have exactly one live object; a path from the world is more reliable.".to_string(),
                }
            } else {
                next_hint(ue, game.memory(), addr, &located.field)
            };
            Ok(Outcome::ok(
                format!(
                    "{start}.{} = {value}\nAddress now: {} (found as {})\nProperty type: {}\n{hint}",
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

    async fn save_ue_field(&self, input: &Value) -> Res<Outcome> {
        let name = text(input, "name")?;
        let description = opt_text(input, "description").unwrap_or_default();
        let hotkey = opt_text(input, "hotkey");
        let root = root_of(input)?;
        let class = opt_text(input, "class");
        let package = opt_text(input, "package");
        let path = path_of(input)?;
        let value = opt_text(input, "value");
        let given_type = field(input, "value_type")
            .map(|_| value_type(input))
            .transpose()?;
        let cheat = self
            .with_unreal(move |ue, game| {
                let located = ue.locate(root, package.as_deref(), class.as_deref(), &path)?;
                let (saved_root, class, package) = match root {
                    Root::World => (UnrealRoot::World, None, None),
                    Root::Instance(_) => {
                        // Saved cheats always look for the object again.
                        let n = ue.instances(&located.class)?.len();
                        if n != 1 {
                            return Err(format!(
                                "{n} {} objects exist, so a saved cheat couldn't tell which to use. Find a path from the world instead.",
                                located.class.name
                            ));
                        }
                        (
                            UnrealRoot::Instance,
                            Some(located.class.name.clone()),
                            Some(located.class.image.clone()),
                        )
                    }
                };
                let value_type = match (given_type, located.value_type) {
                    (Some(g), Some(t)) if g.size() != t.size() => {
                        return Err(format!(
                            "{} is a {}; use value_type {} or leave it out.",
                            located.field.display_name(),
                            located.field.type_name,
                            t.label()
                        ));
                    }
                    (Some(g), Some(_)) => g,
                    (_, Some(t)) => t,
                    (_, None) => {
                        return Err(format!(
                            "{} is a {}, not a number. {}",
                            located.field.display_name(),
                            located.field.type_name,
                            next_hint(
                                ue,
                                game.memory(),
                                located.locator.resolve(game.memory()).unwrap_or(0),
                                &located.field
                            )
                        ));
                    }
                };
                let cheat = Cheat {
                    id: String::new(),
                    name,
                    description,
                    hotkey,
                    implementation: Implementation::UnrealField {
                        root: saved_root,
                        class,
                        package,
                        path,
                        value_type,
                        value,
                    },
                };
                let modules = game.modules()?;
                cheat.resolve(game.memory(), &modules, &Engines::unreal(ue))?;
                Ok(cheat)
            })
            .await?;
        self.confirm_and_save(cheat).await
    }
}
