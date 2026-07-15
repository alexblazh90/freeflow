use std::fs::OpenOptions;
use std::io::Write;

use chrono::Local;
use serde_json::json;

use crate::config::config_dir;

/// Append one dictation to the history file (JSON Lines) so the dashboard can
/// render, copy and delete entries. Best-effort: never blocks or fails the paste.
pub fn append(raw: &str, clean: &str) {
    let path = config_dir().join("history.jsonl");
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let line = json!({ "ts": ts, "raw": raw, "clean": clean }).to_string();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}
