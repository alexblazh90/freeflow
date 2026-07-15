// Audible cues via winmm PlaySound, using Wispr Flow's .wav files from
// assets/sounds/<pack>. Async playback on winmm's own thread; a new cue
// replaces the previous one, which is what we want for start/stop/error.
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use crate::config::{self, Config};

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_FILENAME: u32 = 0x0002_0000;

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(psz_sound: *const u16, hmod: isize, fdw_sound: u32) -> i32;
}

fn play_file(path: &PathBuf) {
    if !path.exists() {
        log::warn!("звук не найден: {}", path.display());
        return;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        PlaySoundW(wide.as_ptr(), 0, SND_FILENAME | SND_ASYNC | SND_NODEFAULT);
    }
}

/// Resolve a logical cue ("start" | "stop" | "error") to a wav file in the chosen
/// pack, falling back to the root pack (and notifv2 for error, which the root
/// pack lacks). Returns the first existing candidate.
fn resolve(cfg: &Config, name: &str) -> Option<PathBuf> {
    let sounds = config::assets_dir().join("sounds");
    let pack = if cfg.sound_pack.trim().is_empty() || cfg.sound_pack == "default" {
        sounds.clone()
    } else {
        sounds.join(&cfg.sound_pack)
    };
    let candidates: Vec<PathBuf> = match name {
        "start" => vec![pack.join("dictation-start.wav"), sounds.join("dictation-start.wav")],
        "stop" => vec![pack.join("dictation-stop.wav"), sounds.join("dictation-stop.wav")],
        "error" => vec![
            pack.join("error.wav"),
            sounds.join("notifv2").join("error.wav"),
            sounds.join("Notification.wav"),
        ],
        _ => vec![],
    };
    candidates.into_iter().find(|p| p.exists())
}

fn cue(cfg: &Config, name: &str) {
    if cfg.sounds {
        if let Some(p) = resolve(cfg, name) {
            play_file(&p);
        }
    }
}

pub fn start(cfg: &Config) {
    cue(cfg, "start");
}

pub fn done(cfg: &Config) {
    cue(cfg, "stop");
}

pub fn error(cfg: &Config) {
    cue(cfg, "error");
}
