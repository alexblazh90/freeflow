use std::fs::OpenOptions;
use std::io::Write;

use chrono::Local;

use crate::config::config_dir;

/// Append one dictation to the human-readable history file so past dictations
/// can be reread and copied. Best-effort: never blocks or fails the paste.
pub fn append(raw: &str, clean: &str) {
    let path = config_dir().join("history.txt");
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
    let entry = if raw.trim() == clean.trim() {
        format!("──────── {ts} ────────\n{clean}\n\n")
    } else {
        format!("──────── {ts} ────────\nсыро:  {raw}\nчисто: {clean}\n\n")
    };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(entry.as_bytes());
    }
}
