// No console window in release; dev builds keep the console for logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod config;
mod history;
mod foreground;
mod hotkey;
mod insert;
mod island;
mod island_render;
mod llm;
mod media;
mod panel;
mod snippets;
mod sound;
mod tray;
mod update;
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
    DispatchMessageW, GetMessageW, TranslateMessage, MSG, WM_HOTKEY,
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
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--update-check") {
        if !tray::notify_ipc(tray::WM_CHECK_UPDATE) {
            let _ = update::check_sync();
        }
        return;
    }
    if args.iter().any(|a| a == "--update-install") {
        if !tray::notify_ipc(tray::WM_INSTALL_UPDATE) {
            update::install_sync();
        }
        return;
    }
    if already_running() {
        log::info!("FreeFlow уже запущен — выходим");
        return;
    }
    let cfg = config::load();
    let bindings = cfg.bindings();

    // A previous run may have died mid-recording with other apps muted.
    media::restore_after_crash();

    let (tx, rx) = mpsc::channel::<Cmd>();

    // Worker: everything heavy runs here, off the hook thread.
    thread::spawn(move || worker(rx));

    let _hook = match hotkey::install(&bindings, tx) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to install keyboard hook: {e}");
            return;
        }
    };
    let desc = bindings
        .iter()
        .map(|(k, t)| format!("{k} ({})", if *t { "переключатель" } else { "зажатие" }))
        .collect::<Vec<_>>()
        .join(", ");
    log::info!("FreeFlow запущен. Клавиши: {desc}");

    let play_music_combo = cfg.shortcuts.play_music.trim().to_string();
    if !play_music_combo.is_empty() {
        if hotkey::register_action_hotkey(&play_music_combo, hotkey::PLAY_MUSIC_HOTKEY_ID) {
            log::info!("клавиша \"включить музыку\": {play_music_combo}");
        } else {
            log::warn!("не удалось назначить клавишу \"включить музыку\" ({play_music_combo}) — занята другой программой?");
        }
    }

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
    update::start_background_loop();

    // Low-level hook needs a message loop on this thread.
    unsafe {
        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 == 0 || r.0 == -1 {
                break;
            }
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == hotkey::PLAY_MUSIC_HOTKEY_ID {
                hotkey::play_music_pressed();
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// State captured at record start and used for the whole cycle, so a config or
/// focus change between Begin and End can't affect an in-flight recording (bug 6).
struct Session {
    cfg: config::Config,
    app: Option<String>,
}

/// Core loop: hold PTT to record, release to transcribe, clean up and insert.
/// The config + foreground app are snapshotted at Begin; the dashboard's changes
/// therefore apply to the NEXT recording, never mid-flight.
fn worker(rx: mpsc::Receiver<Cmd>) {
    let mut rec = audio::Recorder::new(config::load().pre_roll_ms);
    let mut session: Option<Session> = None;
    for cmd in rx {
        match cmd {
            Cmd::Begin(mode) => {
                let cfg = config::load();
                // Mute first (instant, works with any player), then record, then
                // ask the media session to pause — that call is the slow one.
                if cfg.pause_media {
                    media::mute_others();
                }
                match rec.start() {
                    Ok(()) => {
                        let app = foreground::active_process_name();
                        island::set_state(match mode {
                            Mode::Toggle => island::TOGGLE,
                            Mode::Hold => island::HOLD,
                        });
                        log::info!("запись началась{}", app.as_deref().map(|a| format!(" ({a})")).unwrap_or_default());
                        if cfg.pause_media {
                            media::pause();
                        }
                        sound::start(&cfg);
                        session = Some(Session { cfg, app });
                    }
                    Err(e) => {
                        log::error!("не удалось начать запись: {e}");
                        media::unmute_others();
                        sound::error(&cfg);
                        island::set_state(island::ERROR);
                        session = None;
                    }
                }
            }
            Cmd::Cancel => {
                let _ = rec.stop(); // discard, no transcription
                media::resume();
                media::unmute_others();
                session = None;
                log::info!("запись отменена");
                island::set_state(island::READY);
            }
            Cmd::PlayMusic => {
                media::play_now();
            }
            Cmd::Switch(mode) => {
                // A longer chord completed on top of the owning shorter one —
                // same recording, new mode; only the indicator changes.
                if session.is_some() {
                    island::set_state(match mode {
                        Mode::Toggle => island::TOGGLE,
                        Mode::Hold => island::HOLD,
                    });
                    log::info!(
                        "режим записи переключён на {}",
                        match mode {
                            Mode::Toggle => "свободные руки",
                            Mode::Hold => "зажатие",
                        }
                    );
                }
            }
            Cmd::End => {
                let stopped = rec.stop();
                media::resume(); // music back on while we transcribe
                media::unmute_others();
                let Some(recording) = stopped else {
                    island::set_state(island::READY);
                    session = None;
                    continue;
                };
                let Session { cfg, app } = session.take().unwrap_or_else(|| Session {
                    cfg: config::load(),
                    app: None,
                });
                // Mic died mid-recording (e.g. USB headset unplugged) → don't send
                // a broken/partial clip to ASR; surface an error instead.
                if audio::mic_failed() {
                    log::error!("микрофон отвалился во время записи");
                    sound::error(&cfg);
                    island::set_state(island::ERROR);
                    continue;
                }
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
                process(&recording, &cfg, app.as_deref());
            }
        }
    }
}

fn process(recording: &audio::Recording, cfg: &config::Config, app: Option<&str>) {
    let wav = match recording.to_wav() {
        Ok(w) => w,
        Err(e) => {
            log::error!("не удалось собрать WAV: {e}");
            sound::error(cfg);
            return;
        }
    };
    // Per-app rule (verbatim / custom cleanup prompt), matched on the app focused
    // when recording began.
    let rule = app.and_then(|a| cfg.rule_for(a));
    let verbatim = rule.is_some_and(|r| r.verbatim);
    let custom_prompt = rule.and_then(|r| r.custom_prompt.as_deref());
    match asr::transcribe(wav, cfg) {
        Ok(raw) if !raw.trim().is_empty() => {
            let cleaned = if cfg.llm.enabled && !verbatim {
                llm::cleanup(&raw, cfg, custom_prompt)
            } else {
                raw.clone()
            };
            let clean = snippets::expand(&cleaned, &cfg.snippets);
            log::info!("распознано: {} симв.", clean.chars().count());
            insert::insert(&clean, cfg);
            history::append(&raw, &clean, cfg);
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
