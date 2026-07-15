use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::config::Config;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// Ensures only one thread ever spawns the server; concurrent callers just wait.
static SPAWNING: AtomicBool = AtomicBool::new(false);

/// scheme://host:port of the ASR base_url, without the trailing /v1.
fn origin(base_url: &str) -> String {
    base_url
        .trim_end_matches('/')
        .trim_end_matches("/v1")
        .trim_end_matches('/')
        .to_string()
}

fn is_local(base_url: &str) -> bool {
    let o = origin(base_url);
    o.contains("127.0.0.1") || o.contains("localhost")
}

pub fn health_ok(cfg: &Config) -> bool {
    let url = format!("{}/health", origin(&cfg.asr.base_url));
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()
        .and_then(|c| c.get(url).send().ok())
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

/// Make sure the local Whisper server answers. If it's down and the server is
/// local, start it and wait (up to ~30s) for the model to load. Returns whether
/// it's healthy afterwards. This is the self-heal that prevents silent failures.
pub fn ensure_running(cfg: &Config) -> bool {
    if health_ok(cfg) {
        return true;
    }
    if !is_local(&cfg.asr.base_url) {
        return false; // remote server — not ours to start
    }
    // Only one thread actually spawns; others fall through and wait for health.
    let mine = SPAWNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    if mine {
        log::warn!("распознавалка не отвечает — поднимаю");
        spawn_server();
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ok = false;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1000));
        if health_ok(cfg) {
            ok = true;
            break;
        }
    }
    if mine {
        SPAWNING.store(false, Ordering::SeqCst);
    }
    if ok {
        log::info!("распознавалка поднята");
    } else {
        log::error!("распознавалку поднять не удалось");
    }
    ok
}

fn spawn_server() {
    let Some(dir) = server_dir() else {
        log::error!("не нашёл папку server рядом с exe");
        return;
    };
    // Prefer the dedicated venv python; fall back to system python.
    let venv_py = dir.join(".venv").join("Scripts").join("python.exe");
    let py = if venv_py.exists() {
        venv_py.to_string_lossy().into_owned()
    } else {
        "python".to_string()
    };
    // No FF_WHISPER_MODEL: the server auto-selects by hardware (GPU→turbo, CPU→small).
    let res = Command::new(py)
        .current_dir(&dir)
        .args([
            "-m", "uvicorn", "whisper_server:app",
            "--host", "127.0.0.1", "--port", "8123", "--log-level", "warning",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
    if let Err(e) = res {
        log::error!("не смог запустить распознавалку: {e}");
    }
}

/// FreeFlow/server, found robustly from the running exe location.
fn server_dir() -> Option<PathBuf> {
    let dir = crate::config::app_root().join("server");
    dir.join("whisper_server.py").exists().then_some(dir)
}
