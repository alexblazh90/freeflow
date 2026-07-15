use std::fs::OpenOptions;
use std::io::Write;
use std::time::Duration;

use chrono::Local;
use serde_json::json;

use crate::config::{config_dir, Config};

/// Record one dictation. Goes through the local server's /api/history/append so
/// all writes are serialized there (no races with panel edits). Falls back to a
/// direct file append if the server is unreachable. Best-effort: never blocks the
/// paste from succeeding.
pub fn append(raw: &str, clean: &str, cfg: &Config) {
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    if post_to_server(&ts, raw, clean, cfg).is_err() {
        local_append(&ts, raw, clean);
    }
}

fn post_to_server(ts: &str, raw: &str, clean: &str, cfg: &Config) -> Result<(), String> {
    let origin = cfg
        .asr
        .base_url
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .trim_end_matches('/');
    let url = format!("{origin}/api/history/append");
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .post(url)
        .json(&json!({ "ts": ts, "raw": raw, "clean": clean }))
        .send()
        .map_err(|e| e.to_string())?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("history {}", resp.status()))
    }
}

fn local_append(ts: &str, raw: &str, clean: &str) {
    let path = config_dir().join("history.jsonl");
    let line = json!({ "ts": ts, "raw": raw, "clean": clean }).to_string();
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{line}");
    }
}
