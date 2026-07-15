// No console window in release; dev builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod config;
mod history;
mod hotkey;
mod insert;
mod island;
mod island_web;
mod llm;
mod snippets;
mod sound;
mod tray;
mod whisper;

use std::fs::OpenOptions;
use std::sync::mpsc;
use std::thread;

use env_logger::{Builder, Target};
use hotkey::{Cmd, Mode};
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
    let mode = if cfg.record_mode == "toggle" { Mode::Toggle } else { Mode::Hold };

    let (tx, rx) = mpsc::channel::<Cmd>();

    // Worker: everything heavy runs here, off the hook thread.
    thread::spawn(move || worker(rx));

    let _hook = match hotkey::install(&cfg.hotkey, mode, tx) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to install keyboard hook: {e}");
            return;
        }
    };
    let mode_ru = if mode == Mode::Toggle { "переключатель" } else { "зажатие" };
    log::info!("FreeFlow запущен. Клавиша: {} ({mode_ru})", cfg.hotkey);

    // Make sure the transcription server is up, without blocking startup.
    {
        let c = cfg.clone();
        thread::spawn(move || {
            whisper::ensure_running(&c);
        });
    }

    // Floating indicator + tray icon (share this thread's message loop).
    island::create();
    tray::create();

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
fn worker(rx: mpsc::Receiver<Cmd>) {
    let mut rec = audio::Recorder::new();
    for cmd in rx {
        let cfg = config::load();
        match cmd {
            Cmd::Begin(mode) => {
                match rec.start() {
                    Ok(()) => {
                        island::set_state(match mode {
                            Mode::Toggle => island::TOGGLE,
                            Mode::Hold => island::HOLD,
                        });
                        log::info!("запись началась");
                        sound::start(&cfg);
                    }
                    Err(e) => {
                        log::error!("не удалось начать запись: {e}");
                        sound::error(&cfg);
                        island::set_state(island::ERROR);
                    }
                }
            }
            Cmd::Cancel => {
                let _ = rec.stop(); // discard, no transcription
                log::info!("запись отменена (Esc)");
                island::set_state(island::READY);
            }
            Cmd::End => {
                let Some(recording) = rec.stop() else {
                    island::set_state(island::READY);
                    continue;
                };
                if recording.duration_ms() < cfg.min_record_ms {
                    log::info!("слишком коротко ({} мс), пропуск", recording.duration_ms());
                    island::set_state(island::READY);
                    continue;
                }
                // No speech → skip: don't let Whisper hallucinate on silence.
                let peak = recording.peak();
                if peak < 0.02 {
                    log::info!("тишина (пик {peak:.3}) — пропуск");
                    island::set_state(island::READY);
                    continue;
                }
                island::set_state(island::PROCESSING);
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
            sound::error(cfg);
            return;
        }
    };
    match asr::transcribe(wav, cfg) {
        Ok(raw) if !raw.trim().is_empty() => {
            let cleaned = if cfg.llm.enabled { llm::cleanup(&raw, cfg) } else { raw.clone() };
            let clean = snippets::expand(&cleaned, &cfg.snippets);
            log::info!("распознано: {} симв.", clean.chars().count());
            insert::insert(&clean, cfg);
            history::append(&raw, &clean);
            sound::done(cfg);
            island::set_state(island::READY);
        }
        Ok(_) => {
            log::info!("пустой результат распознавания");
            sound::error(cfg);
            island::set_state(island::ERROR);
        }
        Err(e) => {
            log::error!("ошибка распознавания: {e}");
            sound::error(cfg);
            island::set_state(island::ERROR);
        }
    }
}
