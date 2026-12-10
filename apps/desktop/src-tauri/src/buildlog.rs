//! A debug log of each AI trainer builder run: everything the player was
//! shown, plus each tool's input and full result. One JSON object per line,
//! written as it happens so the log survives a crash.
//!
//! The player only sees the key steps; this file is for finding out later
//! what the AI actually did. API keys never pass through here.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use at_agent::{Event, Trace};
use serde_json::{Value, json};

/// How many logs are kept; older ones are deleted when a run starts.
const KEEP: usize = 30;

pub struct BuildLog {
    path: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    file: File,
    /// Reply text streams in pieces; it's written as one line.
    text: String,
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// The game's name, made safe for a file name.
fn file_part(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let s = s.trim_matches('-');
    if s.is_empty() {
        "game".into()
    } else {
        s.into()
    }
}

/// Delete all but the newest `keep` logs in `dir`.
fn prune(dir: &Path, keep: usize) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<PathBuf> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    // Names start with a fixed-width time, so they sort oldest first.
    logs.sort();
    let extra = logs.len().saturating_sub(keep);
    for old in &logs[..extra] {
        let _ = std::fs::remove_file(old);
    }
}

impl BuildLog {
    /// Start a new log in `dir`. None if it can't be written: the AI
    /// builder works without one.
    pub fn create(dir: &Path, game: &str) -> Option<BuildLog> {
        std::fs::create_dir_all(dir).ok()?;
        prune(dir, KEEP - 1);
        let path = dir.join(format!("{:016}-{}.jsonl", now_ms(), file_part(game)));
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok()?;
        Some(BuildLog {
            path,
            inner: Mutex::new(Inner {
                file,
                text: String::new(),
            }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn put(inner: &mut Inner, mut entry: Value) {
        if let Value::Object(map) = &mut entry {
            map.insert("at".into(), json!(now_ms() as u64));
        }
        let mut line = entry.to_string();
        line.push('\n');
        // A full disk shouldn't stop the AI; the log just ends early.
        let _ = inner.file.write_all(line.as_bytes());
    }

    fn flush_text(inner: &mut Inner) {
        if !inner.text.is_empty() {
            let text = std::mem::take(&mut inner.text);
            Self::put(inner, json!({ "type": "text", "text": text }));
        }
    }

    /// Write one entry, after any reply text still being collected.
    pub fn write(&self, entry: Value) {
        let mut inner = self.inner.lock().unwrap();
        Self::flush_text(&mut inner);
        Self::put(&mut inner, entry);
    }

    pub fn event(&self, e: &Event) {
        if let Event::Text { text } = e {
            self.inner.lock().unwrap().text.push_str(text);
            return;
        }
        if let Ok(v) = serde_json::to_value(e) {
            self.write(v);
        }
    }

    pub fn trace(&self, t: &Trace) {
        if let Ok(v) = serde_json::to_value(t) {
            self.write(v);
        }
    }
}

impl Drop for BuildLog {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            Self::flush_text(inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_one_line_per_step_and_joins_text() {
        let dir = std::env::temp_dir().join(format!("at-buildlog-{}", now_ms()));
        let log = BuildLog::create(&dir, "Some Game: Deluxe").unwrap();
        assert!(
            log.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("-Some-Game--Deluxe.jsonl")
        );
        log.event(&Event::Text { text: "Hel".into() });
        log.event(&Event::Text { text: "lo".into() });
        log.trace(&Trace::ToolCall {
            id: "1".into(),
            name: "scan".into(),
            input: json!({ "value": 5 }),
        });
        let path = log.path().to_path_buf();
        drop(log);
        let lines: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["text"], "Hello");
        assert_eq!(lines[1]["type"], "toolCall");
        assert_eq!(lines[1]["input"]["value"], 5);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_only_the_newest_logs() {
        let dir = std::env::temp_dir().join(format!("at-buildlog-prune-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("{i:016}-g.jsonl")), "").unwrap();
        }
        prune(&dir, 2);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["0000000000000003-g.jsonl", "0000000000000004-g.jsonl"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
