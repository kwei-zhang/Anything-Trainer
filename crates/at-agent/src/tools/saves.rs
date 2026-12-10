//! Save-file tools: find the game's saves, read them as named values, see
//! what changed after the player saved, edit them with a backup, and save
//! edits and found-again values as cheats. Mode 2 games (Godot,
//! GameMaker, RPG Maker, Ren'Py) are often easiest through their saves.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use at_core::profile::{Cheat, Implementation, SaveChange, read_save_file};
use at_core::saves::locate::{self, Places, Root};
use at_core::saves::{self, Format, Save};
use at_core::scanner::Encoding;
use at_core::value::format_address;
use serde_json::{Value, json};

use super::{Ask, Outcome, Reply, Res, Tools, field, number, opt_text, plural, text, value_type};
use crate::llm::ToolSpec;

/// Most values one read_save call lists.
const MAX_LIST: usize = 200;

/// Where saves are and where backups go.
#[derive(Debug, Clone)]
pub struct SaveAccess {
    pub places: Places,
    pub backups: PathBuf,
}

const ENCODINGS: [&str; 3] = ["plain", "godot_variant", "gamemaker_real"];

pub fn specs() -> Vec<ToolSpec> {
    let file = json!({"type": "string", "description": "A number from find_saves, or the file's full path."});
    vec![
        ToolSpec {
            name: "find_saves",
            description: "List the game's save files (game folder, AppData, LocalLow, Documents, Saved Games), newest first, numbered for the other save tools.",
            schema: json!({"type": "object", "properties": {}}),
        },
        ToolSpec {
            name: "read_save",
            description: "Read a save file as a list of values with paths like party._gold. Works with JSON, RPG Maker MV/MZ/XP/VX/Ace, INI/cfg, Godot store_var files and Ren'Py saves; other files are shown as bytes and text. Also remembers the file for save_changes. Use `query` to list only paths or values containing a text.",
            schema: json!({"type": "object", "properties": {
                "file": file,
                "query": {"type": "string", "description": "Only values whose path or value contains this, like gold or 500."},
                "offset": {"type": "integer", "minimum": 0},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIST}
            }, "required": ["file"]}),
        },
        ToolSpec {
            name: "save_changes",
            description: "List the values that changed in a save file since read_save or the last save_changes. Ask the player to change something in game (spend gold) and save to the same slot first. This is how to find which path is the value.",
            schema: json!({"type": "object", "properties": {"file": file}, "required": ["file"]}),
        },
        ToolSpec {
            name: "edit_save",
            description: "Change values in a save file, by path as read_save lists them (binary files: @0x1C:i32). A backup is kept; the file is re-read to check. The player must load the save afterwards (from the title screen), and the game must not overwrite it first: ask them to be at the title screen or in a menu.",
            schema: json!({"type": "object", "properties": {
                "file": file,
                "changes": {"type": "array", "items": {"type": "object", "properties": {
                    "path": {"type": "string"}, "value": {"type": "string"}
                }, "required": ["path", "value"]}}
            }, "required": ["file", "changes"]}),
        },
        ToolSpec {
            name: "restore_save",
            description: "Put back the newest backup of a save file made by edit_save (the current file is backed up too).",
            schema: json!({"type": "object", "properties": {"file": file}, "required": ["file"]}),
        },
        ToolSpec {
            name: "save_save_edit",
            description: "Save a save-file edit to the trainer after the player confirmed it worked. The trainer applies it to the newest save matching the file pattern. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "Short, like 99999 Gold."},
                "description": {"type": "string", "description": "One sentence for the player."},
                "file": file,
                "pattern": {"type": "string", "description": "File names it applies to, with * and ?, like file*.rpgsave. Default: the file's name with numbers as *."},
                "changes": {"type": "array", "items": {"type": "object", "properties": {
                    "path": {"type": "string"}, "value": {"type": "string"}
                }, "required": ["path", "value"]}}
            }, "required": ["name", "file", "changes"]}),
        },
        ToolSpec {
            name: "save_find_value",
            description: "Save a value cheat for a value whose address changes every session (script engines). When the trainer loads, it asks the player what the game shows now and scans for it again with the same value type and encoding, then holds it. Give `address` when you found it this session, so it works right away. The player is asked to confirm.",
            schema: json!({"type": "object", "properties": {
                "name": {"type": "string", "description": "Short, like Infinite Gold."},
                "description": {"type": "string"},
                "value_type": {"type": "string", "enum": super::VALUE_TYPES},
                "encoding": {"type": "string", "enum": ENCODINGS, "description": "As used for scan_start."},
                "ask": {"type": "string", "description": "What the player reads in game, like “your gold”."},
                "value": {"type": "string", "description": "Value held while on. Leave out to hold the value at switch-on."},
                "address": {"type": "string", "description": "Where the value is now, if found this session."},
                "hotkey": {"type": "string"}
            }, "required": ["name", "value_type", "ask"]}),
        },
    ]
}

pub fn describe(name: &str, input: &Value) -> Option<String> {
    let s = |k: &str| opt_text(input, k).unwrap_or_default();
    Some(match name {
        "find_saves" => "Looking for save files".into(),
        "read_save" => format!("Reading save {}", s("file")),
        "save_changes" => format!("Comparing save {}", s("file")),
        "edit_save" => format!("Editing save {}", s("file")),
        "restore_save" => format!("Restoring save {}", s("file")),
        "save_save_edit" | "save_find_value" => format!("Saving “{}”", s("name")),
        _ => return None,
    })
}

pub fn encoding(input: &Value) -> Res<Encoding> {
    match opt_text(input, "encoding") {
        None => Ok(Encoding::Plain),
        Some(e) => serde_json::from_value(Value::String(e.to_lowercase()))
            .map_err(|_| format!("`encoding` must be one of {}.", ENCODINGS.join(", "))),
    }
}

fn age(t: SystemTime) -> String {
    let s = SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match s {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86_399 => format!("{} h ago", s / 3600),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// The default pattern for a save: its name with numbers as `*`.
fn pattern_of(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_digit() {
            if !out.ends_with('*') {
                out.push('*');
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn changes_of(input: &Value) -> Res<Vec<(String, String)>> {
    let list = field(input, "changes")
        .and_then(Value::as_array)
        .ok_or("`changes` must be a list of {path, value}.")?;
    let out: Vec<(String, String)> = list
        .iter()
        .map(|c| Ok((text(c, "path")?, text(c, "value")?)))
        .collect::<Res<_>>()?;
    if out.is_empty() {
        return Err("`changes` is empty.".into());
    }
    Ok(out)
}

impl Tools {
    pub(super) async fn saves_tool(&self, name: &str, input: &Value) -> Option<Res<Outcome>> {
        Some(match name {
            "find_saves" => self.find_saves(),
            "read_save" => self.read_save(input),
            "save_changes" => self.save_changes(input),
            "edit_save" => self.edit_save(input).await,
            "restore_save" => self.restore_save(input).await,
            "save_save_edit" => self.save_save_edit(input).await,
            "save_find_value" => self.save_find_value(input).await,
            _ => return None,
        })
    }

    fn save_access(&self) -> Res<SaveAccess> {
        self.game
            .saves()
            .ok_or_else(|| "Save files can't be reached for this game.".into())
    }

    /// The file a tool names: a number from find_saves or a path inside
    /// the folders saves are kept in.
    fn save_file(&self, input: &Value) -> Res<PathBuf> {
        let given = text(input, "file")?;
        if let Ok(n) = given.parse::<usize>() {
            return self
                .save_list
                .lock()
                .unwrap()
                .get(n.wrapping_sub(1))
                .cloned()
                .ok_or_else(|| format!("There is no save {n}; call find_saves first."));
        }
        let access = self.save_access()?;
        let path = PathBuf::from(&given);
        let inside = access
            .places
            .relative(&path)
            .is_some_and(|(r, _)| r != Root::Home);
        if !path.is_absolute() || !inside || given.contains("..") {
            return Err(
                "Give a number from find_saves, or a full path inside the game folder, AppData, Documents or Saved Games."
                    .into(),
            );
        }
        Ok(path)
    }

    fn find_saves(&self) -> Res<Outcome> {
        let access = self.save_access()?;
        let found = locate::find(&access.places);
        *self.save_list.lock().unwrap() = found.iter().map(|f| f.path.clone()).collect();
        if found.is_empty() {
            return Ok(Outcome::ok(
                "No save files found. Ask the player to save the game once, or where the game keeps its saves (they can look for a save folder).",
                "No saves found",
            ));
        }
        let lines: Vec<String> = found
            .iter()
            .enumerate()
            .take(60)
            .map(|(i, f)| {
                let dir = if f.dir.is_empty() {
                    String::new()
                } else {
                    format!("{}/", f.dir)
                };
                format!(
                    "{}. [{}] {dir}{} ({} bytes, saved {})",
                    i + 1,
                    f.root.label(),
                    f.name,
                    f.size,
                    age(f.modified)
                )
            })
            .collect();
        Ok(Outcome::ok(
            format!(
                "{} newest first:\n{}",
                plural(found.len() as u64, "file"),
                lines.join("\n")
            ),
            plural(found.len() as u64, "save file"),
        ))
    }

    fn open_save(&self, file: &Path) -> Res<(Vec<u8>, Save)> {
        let bytes = read_save_file(file)?;
        let save = Save::open(&bytes)?;
        Ok((bytes, save))
    }

    fn read_save(&self, input: &Value) -> Res<Outcome> {
        let file = self.save_file(input)?;
        let (bytes, save) = self.open_save(&file)?;
        let query = opt_text(input, "query").map(|q| q.to_lowercase());
        let offset = number(input, "offset", 0)? as usize;
        let limit = (number(input, "limit", 60)? as usize).clamp(1, MAX_LIST);
        let mut out = format!(
            "{}: {} ({} bytes).",
            file.display(),
            save.format.label(),
            bytes.len()
        );
        for n in &save.notes {
            out.push_str(&format!("\nNote: {n}"));
        }
        if save.format == Format::Binary {
            let strings = save.strings(40);
            let head = &save.content()[..save.content().len().min(128)];
            out.push_str(&format!(
                "\nNot a format the reader knows. First bytes: {}\nText in it:\n{}\nUse save_changes to find which bytes change; edit them as @0xOFFSET:i32 (or another type).",
                at_core::value::format_hex_bytes(head),
                strings
                    .iter()
                    .map(|(o, s)| format!("@{o:#x}: {s}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            ));
        } else {
            let matching: Vec<_> = save
                .leaves
                .iter()
                .filter(|l| {
                    query.as_ref().is_none_or(|q| {
                        l.path.to_lowercase().contains(q)
                            || l.value.text().to_lowercase().contains(q)
                    })
                })
                .collect();
            let lines: Vec<String> = matching
                .iter()
                .skip(offset)
                .take(limit)
                .map(|l| {
                    let mut v = l.value.text();
                    if v.len() > 80 {
                        v = format!("{}…", v.chars().take(80).collect::<String>());
                    }
                    format!("{} = {v} ({})", l.path, l.value.kind())
                })
                .collect();
            out.push_str(&format!(
                "\n{} of {} values{}, from {offset}:\n{}",
                lines.len(),
                matching.len(),
                if query.is_some() { " matching" } else { "" },
                lines.join("\n")
            ));
            if matching.len() > offset + lines.len() {
                out.push_str("\nMore with a higher offset, or narrow with query.");
            }
        }
        self.save_snapshots
            .lock()
            .unwrap()
            .insert(file.clone(), bytes);
        Ok(Outcome::ok(
            out,
            format!(
                "{} · {}",
                save.format.label(),
                plural(save.leaves.len() as u64, "value")
            ),
        ))
    }

    fn save_changes(&self, input: &Value) -> Res<Outcome> {
        let file = self.save_file(input)?;
        let (bytes, save) = self.open_save(&file)?;
        let before = self
            .save_snapshots
            .lock()
            .unwrap()
            .insert(file.clone(), bytes.clone());
        let Some(before) = before else {
            return Ok(Outcome::ok(
                "Remembered the file as it is now. Ask the player to change the value in game and save to the same slot, then call save_changes again.",
                "Remembered the save",
            ));
        };
        if before == bytes {
            return Ok(Outcome::ok(
                "The file hasn't changed. Did the player save to this slot? find_saves lists the newest files.",
                "No change",
            ));
        }
        let lines: Vec<String> = if save.format == Format::Binary {
            saves::binary_changes(&before, &bytes)
                .iter()
                .take(MAX_LIST)
                .map(|(o, a, b)| {
                    format!(
                        "@{o:#x}:i32 {} → {}",
                        i32::from_le_bytes(*a),
                        i32::from_le_bytes(*b)
                    )
                })
                .collect()
        } else {
            let old = Save::open(&before)?;
            saves::changes(&old, &save)
                .iter()
                .take(MAX_LIST)
                .map(|(p, a, b)| format!("{p}: {} → {}", a.text(), b.text()))
                .collect()
        };
        let mut out = format!(
            "{} changed:\n{}",
            plural(lines.len() as u64, "value"),
            lines.join("\n")
        );
        if bytes.len() != before.len() && save.format == Format::Binary {
            out.push_str(&format!(
                "\nThe file's size changed ({} → {} bytes), so offsets after the change moved.",
                before.len(),
                bytes.len()
            ));
        }
        Ok(Outcome::ok(out, plural(lines.len() as u64, "change")))
    }

    async fn save_consent(&self, file: &Path) -> Res<()> {
        if self.save_consent.load(Ordering::SeqCst) {
            return Ok(());
        }
        let message = format!(
            "The AI wants to change your save file {}. A backup is kept first. Allow save edits for this session?",
            file.display()
        );
        match self.user.ask(Ask::Consent { message }).await {
            Reply::Yes => {
                self.save_consent.store(true, Ordering::SeqCst);
                Ok(())
            }
            Reply::Cancelled => Err("Stopped by the player.".into()),
            _ => Err("The player didn't allow changes to the save. Ask how to continue.".into()),
        }
    }

    async fn edit_save(&self, input: &Value) -> Res<Outcome> {
        let file = self.save_file(input)?;
        let changes = changes_of(input)?;
        let access = self.save_access()?;
        let (_, save) = self.open_save(&file)?;
        let out = save.edit(&changes)?;
        self.save_consent(&file).await?;
        let backup = locate::write_with_backup(&file, &out, &access.backups)?;
        self.save_snapshots
            .lock()
            .unwrap()
            .insert(file.clone(), out);
        let list: Vec<String> = changes.iter().map(|(p, v)| format!("{p} = {v}")).collect();
        Ok(Outcome::ok(
            format!(
                "Changed {} in {} (backup: {}):\n{}\nAsk the player to load this save and check. If the game was showing this save, it must be loaded again; if the game saved over it, edit again.",
                plural(changes.len() as u64, "value"),
                file.display(),
                backup.display(),
                list.join("\n")
            ),
            format!("Edited {}", plural(changes.len() as u64, "value")),
        ))
    }

    async fn restore_save(&self, input: &Value) -> Res<Outcome> {
        let file = self.save_file(input)?;
        let access = self.save_access()?;
        let backup = locate::latest_backup(&file, &access.backups)
            .ok_or("There is no backup of this file from edit_save.")?;
        let bytes = std::fs::read(&backup).map_err(|e| format!("Can't read the backup: {e}"))?;
        self.save_consent(&file).await?;
        locate::write_with_backup(&file, &bytes, &access.backups)?;
        // The backup just put back is used; the next restore takes an older one.
        let _ = std::fs::remove_file(&backup);
        Ok(Outcome::ok(
            format!("Put back {} from {}.", file.display(), backup.display()),
            "Restored the save",
        ))
    }

    async fn save_save_edit(&self, input: &Value) -> Res<Outcome> {
        let file = self.save_file(input)?;
        let access = self.save_access()?;
        let changes = changes_of(input)?;
        let (root, dir) = access
            .places
            .relative(&file)
            .ok_or("The save isn't in a folder the trainer can find again.")?;
        let file_name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pattern = opt_text(input, "pattern").unwrap_or_else(|| pattern_of(&file_name));
        if !locate::glob(&pattern, &file_name) {
            return Err(format!("The pattern {pattern} doesn't match {file_name}."));
        }
        // The edit must work on the file as it is.
        let (_, save) = self.open_save(&file)?;
        save.edit(&changes)?;
        let cheat = Cheat {
            id: String::new(),
            name: text(input, "name")?,
            description: opt_text(input, "description").unwrap_or_default(),
            hotkey: None,
            implementation: Implementation::SaveEdit {
                root,
                dir,
                pattern,
                changes: changes
                    .into_iter()
                    .map(|(path, value)| SaveChange { path, value })
                    .collect(),
            },
        };
        cheat.validate()?;
        self.confirm_and_save(cheat).await
    }

    async fn save_find_value(&self, input: &Value) -> Res<Outcome> {
        let ty = value_type(input)?;
        let enc = encoding(input)?;
        let address = match field(input, "address") {
            Some(_) => Some(super::address(input, "address")?),
            None => None,
        };
        if let Some(a) = address {
            let mut buf = vec![0u8; ty.size()];
            self.game.memory().read(a, &mut buf)?;
            if !enc.still_tagged(self.game.memory(), ty, a) {
                return Err(format!(
                    "{} doesn't hold a {} {} now.",
                    format_address(a),
                    enc.label(),
                    ty.label()
                ));
            }
        }
        let name = text(input, "name")?;
        let cheat = Cheat {
            id: String::new(),
            name: name.clone(),
            description: opt_text(input, "description").unwrap_or_default(),
            hotkey: opt_text(input, "hotkey"),
            implementation: Implementation::FindValue {
                value_type: ty,
                encoding: enc,
                ask: text(input, "ask")?,
                value: opt_text(input, "value"),
            },
        };
        cheat.validate()?;
        let out = self.confirm_and_save(cheat).await?;
        if let Some(a) = address
            && let Some(saved) = self
                .profile
                .lock()
                .unwrap()
                .cheats
                .iter()
                .rev()
                .find(|c| c.name == name)
        {
            self.found_values
                .lock()
                .unwrap()
                .insert(saved.id.clone(), a);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn default_patterns_turn_numbers_into_stars() {
        assert_eq!(super::pattern_of("file12.rpgsave"), "file*.rpgsave");
        assert_eq!(super::pattern_of("1-1-LT1.save"), "*-*-LT*.save");
        assert_eq!(super::pattern_of("global.rpgsave"), "global.rpgsave");
    }
}
