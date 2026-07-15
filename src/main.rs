// No console window in release; dev builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod config;
mod history;
mod hotkey;
mod insert;
mod llm;
mod sound;
mod whisper;

use std::fs::OpenOptions;
use std::sync::mpsc;
use std::thread;

use env_logger::{Builder, Target};
use hotkey::Ptt;
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, FALSE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

/// Refuse to start a second copy — two keyboard hooks would double every paste.
fn already_running() -> bool {
    unsafe {
        let handle = CreateMutexW(None, FALSE, w!("FreeFlow_single_instance"));
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        // Keep the handle for the whole process lifetime so the name stays taken.
        std::mem::forget(handle);
        exists
    }
}

fn init_logging() {
    let path = config::config_dir().join("freeflow.log");
    let _ = std::fs::create_dir_all(config::config_dir());
    let mut builder = Builder::new();
    builder.filter_level(log::LevelFilter::Info).parse_default_env();
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
        builder.target(Target::Pipe(Box::new(file)));
    }
    let _ = builder.try_init();
}

fn main() {
    init_logging();
    if already_running() {
        log::info!("FreeFlow уже запущен — выходим");
        return;
    }
    let cfg = config::load();
    let vk = hotkey::vk_from_name(&cfg.hotkey);

    let (tx, rx) = mpsc::channel::<Ptt>();

    // Worker: everything heavy runs here, off the hook thread.
    thread::spawn(move || worker(rx));

    let _hook = match hotkey::install(vk, tx) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to install keyboard hook: {e}");
            return;
        }
    };
    log::info!("FreeFlow запущен. PTT: {} (vk=0x{:02X})", cfg.hotkey, vk);

    // Make sure the transcription server is up, without blocking startup.
    {
        let c = cfg.clone();
        thread::spawn(move || {
            whisper::ensure_running(&c);
        });
    }

    // Low-level hook needs a message loop on this thread.
    unsafe {
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == 0 || r.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Core loop: hold PTT to record, release to transcribe, clean up and insert.
/// Config is reloaded each event so dashboard changes (dictionary, model, cleanup,
/// sounds…) take effect immediately, without restarting the app.
fn worker(rx: mpsc::Receiver<Ptt>) {
    let mut rec = audio::Recorder::new();
    for ev in rx {
        let cfg = config::load();
        match ev {
            Ptt::Down => {
                match rec.start() {
                    Ok(()) => {
                        log::info!("запись началась");
                        sound::start(cfg.sounds);
                    }
                    Err(e) => {
                        log::error!("не удалось начать запись: {e}");
                        sound::error(cfg.sounds);
                    }
                }
            }
            Ptt::Up => {
                let Some(recording) = rec.stop() else { continue };
                if recording.duration_ms() < cfg.min_record_ms {
                    log::info!("слишком коротко ({} мс), пропуск", recording.duration_ms());
                    continue;
                }
                process(&recording, &cfg);
            }
        }
    }
}

fn process(recording: &audio::Recording, cfg: &config::Config) {
    let wav = match recording.to_wav() {
        Ok(w) => w,
        Err(e) => {
            log::error!("не удалось собрать WAV: {e}");
            sound::error(cfg.sounds);
            return;
        }
    };
    match asr::transcribe(wav, cfg) {
        Ok(raw) if !raw.trim().is_empty() => {
            let clean = if cfg.llm.enabled { llm::cleanup(&raw, cfg) } else { raw.clone() };
            log::info!("распознано: {} симв.", clean.chars().count());
            insert::insert(&clean, cfg);
            history::append(&raw, &clean);
            sound::done(cfg.sounds);
        }
        Ok(_) => {
            log::info!("пустой результат распознавания");
            sound::error(cfg.sounds);
        }
        Err(e) => {
            log::error!("ошибка распознавания: {e}");
            sound::error(cfg.sounds);
        }
    }
}
