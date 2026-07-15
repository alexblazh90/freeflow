mod config;
mod hotkey;

use std::fs::OpenOptions;
use std::sync::mpsc;
use std::thread;

use env_logger::{Builder, Target};
use hotkey::Ptt;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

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
    let cfg = config::load();
    let vk = hotkey::vk_from_name(&cfg.hotkey);

    let (tx, rx) = mpsc::channel::<Ptt>();

    // Worker: everything heavy runs here, off the hook thread.
    let worker_cfg = cfg.clone();
    thread::spawn(move || worker(worker_cfg, rx));

    let _hook = match hotkey::install(vk, tx) {
        Ok(h) => h,
        Err(e) => {
            log::error!("failed to install keyboard hook: {e}");
            return;
        }
    };
    log::info!("FreeFlow запущен. PTT: {} (vk=0x{:02X})", cfg.hotkey, vk);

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

/// Phase 1: log push-to-talk edges. Phases 2-3 wire record -> transcribe -> paste.
fn worker(_cfg: config::Config, rx: mpsc::Receiver<Ptt>) {
    for ev in rx {
        match ev {
            Ptt::Down => log::info!("PTT down - запись началась"),
            Ptt::Up => log::info!("PTT up - запись остановлена"),
        }
    }
}
