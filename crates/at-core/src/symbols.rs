//! What a game's code declares: classes with their fields and methods, as
//! the engine reports them (Unity's scripting runtime, Unreal's reflection
//! data), and search over them.

use serde::Serialize;

use crate::memory::Locator;
use crate::value::ValueType;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassInfo {
    #[serde(skip)]
    pub ptr: u64,
    /// Assembly (image) name, like "Assembly-CSharp", or Unreal package,
    /// like "/Script/MyGame".
    pub image: String,
    pub namespace: String,
    /// Nested classes are "Outer+Inner".
    pub name: String,
    #[serde(skip)]
    pub parent: u64,
}

impl ClassInfo {
    /// "Namespace.Name", or "Name" without a namespace.
    pub fn full_name(&self) -> String {
        if self.namespace.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.namespace, self.name)
        }
    }

    /// Whether `query` names this class: its full name or, without a
    /// namespace in the query, its bare name. Case-insensitive.
    pub fn is_named(&self, query: &str) -> bool {
        let q = query.trim();
        self.full_name().eq_ignore_ascii_case(q) || self.name.eq_ignore_ascii_case(q)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    #[serde(skip)]
    pub ptr: u64,
    pub name: String,
    pub type_name: String,
    #[serde(skip)]
    pub type_ptr: u64,
    /// Offset in the object, or in the class's static data for statics.
    /// None for constants and thread-local statics, which have no storage.
    pub offset: Option<u32>,
    pub is_static: bool,
}

impl Field {
    /// The name without C#'s auto-property decoration
    /// ("<Health>k__BackingField" is "Health") or the number and GUID an
    /// Unreal blueprint struct adds ("Health_5_0123…CDEF" is "Health").
    pub fn display_name(&self) -> &str {
        if let Some(n) = self
            .name
            .strip_prefix('<')
            .and_then(|n| n.strip_suffix(">k__BackingField"))
        {
            return n;
        }
        blueprint_member_name(&self.name).unwrap_or(&self.name)
    }

    pub fn is_named(&self, query: &str) -> bool {
        let q = query.trim();
        self.name.eq_ignore_ascii_case(q) || self.display_name().eq_ignore_ascii_case(q)
    }

    /// The value type to read and write it as, for numbers and booleans.
    /// Only the first word of the type counts: "uint8 enum EClass" is a byte.
    pub fn value_type(&self) -> Option<ValueType> {
        value_type_of(self.type_name.split(' ').next().unwrap_or_default())
    }
}

/// "Health" for "Health_5_0123456789ABCDEF0123456789ABCDEF".
fn blueprint_member_name(name: &str) -> Option<&str> {
    let (rest, guid) = name.rsplit_once('_')?;
    let (base, number) = rest.rsplit_once('_')?;
    let ok = guid.len() == 32
        && guid.bytes().all(|b| b.is_ascii_hexdigit())
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && !base.is_empty();
    ok.then_some(base)
}

/// A field found by its path, and how to reach it again.
#[derive(Debug, Clone)]
pub struct Located {
    pub locator: Locator,
    /// The class the path starts from.
    pub class: ClassInfo,
    /// The last field on the path.
    pub field: Field,
    pub value_type: Option<ValueType>,
}

/// The value type of a C# primitive type or Unreal (C++) number type.
pub fn value_type_of(type_name: &str) -> Option<ValueType> {
    Some(match type_name {
        "int32" => ValueType::I32,
        "int64" => ValueType::I64,
        "uint32" => ValueType::U32,
        "uint64" => ValueType::U64,
        "int16" => ValueType::I16,
        "uint16" => ValueType::U16,
        "int8" => ValueType::I8,
        "uint8" => ValueType::U8,
        "System.Int32" | "int" => ValueType::I32,
        "System.Single" | "float" => ValueType::F32,
        "System.Double" | "double" => ValueType::F64,
        "System.Int64" | "long" => ValueType::I64,
        "System.UInt32" | "uint" => ValueType::U32,
        "System.UInt64" | "ulong" => ValueType::U64,
        "System.Int16" | "short" => ValueType::I16,
        "System.UInt16" | "ushort" => ValueType::U16,
        "System.Byte" | "byte" | "System.Boolean" | "bool" => ValueType::U8,
        "System.SByte" | "sbyte" => ValueType::I8,
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Method {
    #[serde(skip)]
    pub ptr: u64,
    pub name: String,
    pub params: u32,
    pub returns: String,
    pub is_static: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Class {
    #[serde(flatten)]
    pub info: ClassInfo,
    pub fields: Vec<Field>,
    pub methods: Vec<Method>,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit<'a> {
    Class(&'a Class),
    Field(&'a Class, &'a Field),
    Method(&'a Class, &'a Method),
}

impl Hit<'_> {
    /// One line for the AI.
    pub fn line(&self) -> String {
        match self {
            Hit::Class(c) => format!(
                "class {} [{}]: {} fields{}",
                c.info.full_name(),
                c.info.image,
                c.fields.len(),
                if c.methods.is_empty() {
                    String::new()
                } else {
                    format!(", {} methods", c.methods.len())
                }
            ),
            Hit::Field(c, f) => format!(
                "field {}.{}: {}{}",
                c.info.full_name(),
                f.display_name(),
                f.type_name,
                if f.is_static { " (static)" } else { "" }
            ),
            Hit::Method(c, m) => format!(
                "method {}.{}({} params) -> {}{}",
                c.info.full_name(),
                m.name,
                m.params,
                m.returns,
                if m.is_static { " (static)" } else { "" }
            ),
        }
    }
}

/// The game's own classes (not the .NET or Unity libraries).
#[derive(Debug, Clone, Default)]
pub struct Index {
    pub classes: Vec<Class>,
}

/// How well `name` matches `query` (lower-case): 0 is best, None is no match.
fn rank(name: &str, query: &str) -> Option<u8> {
    let n = name.to_lowercase();
    if n == query {
        Some(0)
    } else if n.starts_with(query) || n.ends_with(query) {
        Some(1)
    } else if n.contains(query) {
        Some(2)
    } else {
        None
    }
}

impl Index {
    pub fn field_count(&self) -> usize {
        self.classes.iter().map(|c| c.fields.len()).sum()
    }

    pub fn method_count(&self) -> usize {
        self.classes.iter().map(|c| c.methods.len()).sum()
    }

    /// Classes named `query` (full or bare name).
    pub fn classes_named(&self, query: &str) -> Vec<&Class> {
        self.classes
            .iter()
            .filter(|c| c.info.is_named(query))
            .collect()
    }

    /// Classes, fields and methods whose names contain any of the words in
    /// `query`, best matches first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit<'_>> {
        let words: Vec<String> = query
            .split(|c: char| c.is_whitespace() || c == ',' || c == '|')
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect();
        let best = |name: &str| words.iter().filter_map(|w| rank(name, w)).min();
        let mut hits: Vec<(u8, u8, Hit<'_>)> = Vec::new();
        for c in &self.classes {
            if let Some(r) = best(&c.info.name) {
                hits.push((r, 0, Hit::Class(c)));
            }
            for f in &c.fields {
                if let Some(r) = best(f.display_name()) {
                    // Numbers first: they are what cheats change.
                    let kind = if f.value_type().is_some() { 1 } else { 2 };
                    hits.push((r, kind, Hit::Field(c, f)));
                }
            }
            for m in &c.methods {
                if let Some(r) = best(&m.name) {
                    hits.push((r, 3, Hit::Method(c, m)));
                }
            }
        }
        hits.sort_by_key(|(r, kind, _)| (*r, *kind));
        hits.into_iter().take(limit).map(|(_, _, h)| h).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(name: &str, fields: &[(&str, &str)], methods: &[&str]) -> Class {
        Class {
            info: ClassInfo {
                ptr: 1,
                image: "Assembly-CSharp".into(),
                namespace: "Game".into(),
                name: name.into(),
                parent: 0,
            },
            fields: fields
                .iter()
                .map(|(n, t)| Field {
                    ptr: 2,
                    name: n.to_string(),
                    type_name: t.to_string(),
                    type_ptr: 3,
                    offset: Some(0x10),
                    is_static: false,
                })
                .collect(),
            methods: methods
                .iter()
                .map(|n| Method {
                    ptr: 4,
                    name: n.to_string(),
                    params: 1,
                    returns: "System.Void".into(),
                    is_static: false,
                })
                .collect(),
        }
    }

    #[test]
    fn search_ranks_numbers_and_exact_names_first() {
        let index = Index {
            classes: vec![
                class("HealthBar", &[("target", "Game.Player")], &[]),
                class(
                    "Player",
                    &[
                        ("<Health>k__BackingField", "System.Single"),
                        ("healthRegen", "System.Single"),
                        ("gold", "System.Int32"),
                    ],
                    &["TakeDamage", "Heal"],
                ),
            ],
        };
        let lines: Vec<String> = index.search("health", 10).iter().map(Hit::line).collect();
        assert_eq!(lines[0], "field Game.Player.Health: System.Single");
        assert!(lines[1].starts_with("class Game.HealthBar"));
        assert!(lines.iter().any(|l| l.contains("healthRegen")));
        let gold = index.search("gold damage", 10);
        assert_eq!(gold.len(), 2);
        assert_eq!(index.classes_named("game.player").len(), 1);
        assert_eq!(index.classes_named("Player").len(), 1);
    }

    #[test]
    fn primitive_types_map_to_value_types() {
        assert_eq!(value_type_of("System.Single"), Some(ValueType::F32));
        assert_eq!(value_type_of("System.Boolean"), Some(ValueType::U8));
        assert_eq!(value_type_of("Game.Player"), None);
    }
}
