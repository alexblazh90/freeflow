// Silence other apps' audio (Spotify, browser, video) while recording and put it
// back afterwards — Wispr Flow's "pause media during dictation".
//
// Two layers, because one is not enough:
//   * the system media-session API (what the hardware play/pause key talks to)
//     really pauses the track — but only apps that publish a session are there,
//     which leaves out several browsers, games and local players;
//   * per-app volume covers everything else: whatever is making sound gets muted
//     for the length of the recording and restored to its own level after.
use std::sync::Mutex;

use windows::core::Interface;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};

/// Sessions we paused at record start; resumed (and cleared) at record end.
static PAUSED_BY_US: Mutex<Vec<Session>> = Mutex::new(Vec::new());

/// Volumes we muted at record start: (process id, level it had before us).
/// Keyed by process rather than by session pointer so a player that rebuilds
/// its session mid-recording still gets its level back.
static MUTED_BY_US: Mutex<Vec<(u32, f32)>> = Mutex::new(Vec::new());

/// Pause every media session that is currently playing and remember it.
/// All errors are logged and swallowed — dictation must never break over music.
pub fn pause() {
    let paused = (|| -> windows::core::Result<Vec<Session>> {
        let mgr = Manager::RequestAsync()?.get()?;
        let mut v = Vec::new();
        for s in mgr.GetSessions()? {
            let playing = s
                .GetPlaybackInfo()
                .and_then(|i| i.PlaybackStatus())
                .map(|st| st == Status::Playing)
                .unwrap_or(false);
            if playing {
                if let Ok(op) = s.TryPauseAsync() {
                    if op.get().unwrap_or(false) {
                        v.push(s);
                    }
                }
            }
        }
        Ok(v)
    })()
    .unwrap_or_else(|e| {
        log::warn!("не удалось поставить музыку на паузу: {e}");
        Vec::new()
    });
    if !paused.is_empty() {
        log::info!("музыка на паузе ({} источн.)", paused.len());
    }
    *PAUSED_BY_US.lock().unwrap() = paused;
}

/// Resume the sessions pause() stopped. No-op when nothing was paused, so it's
/// safe to call on every record end/cancel.
pub fn resume() {
    let sessions = std::mem::take(&mut *PAUSED_BY_US.lock().unwrap());
    for s in sessions {
        // Play unconditionally: a session can still report Playing right after
        // our pause (the status lags behind), and skipping the play on that
        // check is what used to leave the music paused for good.
        if let Ok(op) = s.TryPlayAsync() {
            let _ = op.get();
        }
    }
}

/// Resume music specifically in the browser (Chrome/Vivaldi), bypassing whatever
/// session Windows currently routes hardware media keys to — a WhatsApp voice
/// note grabs that routing even after it's done playing, leaving Play/Pause
/// unable to reach the actual music. Bound to its own hotkey (see hotkey.rs).
pub fn play_now() {
    let hit = (|| -> windows::core::Result<bool> {
        let mgr = Manager::RequestAsync()?.get()?;
        let mut hit = false;
        for s in mgr.GetSessions()? {
            let app = s
                .SourceAppUserModelId()
                .map(|h| h.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if app.contains("chrome") || app.contains("vivaldi") {
                if let Ok(op) = s.TryPlayAsync() {
                    if op.get().unwrap_or(false) {
                        hit = true;
                    }
                }
            }
        }
        Ok(hit)
    })()
    .unwrap_or_else(|e| {
        log::warn!("не удалось включить музыку: {e}");
        false
    });
    if hit {
        log::info!("музыка включена по горячей клавише");
    } else {
        log::warn!("не нашёл сессию браузера с музыкой (Chrome/Vivaldi)");
    }
}

/// Every audio session on the default output device: (process id, volume, playing).
fn output_sessions() -> windows::core::Result<Vec<(u32, ISimpleAudioVolume, bool)>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let speakers = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = speakers.Activate(CLSCTX_ALL, None)?;
        let list = manager.GetSessionEnumerator()?;
        let mut sessions = Vec::new();
        for i in 0..list.GetCount()? {
            let control: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
            let active = control
                .GetState()
                .map(|s| s == AudioSessionStateActive)
                .unwrap_or(false);
            let pid = control.GetProcessId().unwrap_or(0);
            sessions.push((pid, control.cast()?, active));
        }
        Ok(sessions)
    }
}

/// Mute every other app that is making sound right now. Works with any player,
/// including the ones the media keys never reach; our own beeps stay audible.
pub fn mute_others() {
    let me = std::process::id();
    let mut muted: Vec<(u32, f32)> = Vec::new();
    match output_sessions() {
        Ok(sessions) => {
            for (pid, volume, active) in sessions {
                if !active || pid == me || pid == 0 {
                    continue;
                }
                let level = unsafe { volume.GetMasterVolume() }.unwrap_or(0.0);
                if level <= 0.01 {
                    continue; // already silent — nothing of ours to undo
                }
                if unsafe { volume.SetMasterVolume(0.0, std::ptr::null()) }.is_ok() {
                    muted.push((pid, level));
                }
            }
        }
        Err(e) => log::warn!("не удалось приглушить звук: {e}"),
    }
    if !muted.is_empty() {
        log::info!("звук приглушён ({} прогр.)", muted.len());
    }
    save_crash_note(&muted);
    *MUTED_BY_US.lock().unwrap() = muted;
}

/// Put every volume we muted back to its own level.
pub fn unmute_others() {
    let muted = std::mem::take(&mut *MUTED_BY_US.lock().unwrap());
    restore(&muted);
}

fn restore(muted: &[(u32, f32)]) {
    if muted.is_empty() {
        return;
    }
    match output_sessions() {
        Ok(sessions) => {
            for (pid, level) in muted {
                for (session_pid, volume, _) in &sessions {
                    if session_pid == pid {
                        let _ = unsafe { volume.SetMasterVolume(*level, std::ptr::null()) };
                    }
                }
            }
        }
        Err(e) => log::warn!("не удалось вернуть звук: {e}"),
    }
    let _ = std::fs::remove_file(crash_note_path());
}

fn crash_note_path() -> std::path::PathBuf {
    crate::config::config_dir().join("muted.json")
}

/// Levels we muted are written down while a recording is in flight, so a crash
/// (or a kill from the task manager) can't leave the user's browser silent —
/// the next start reads the note and puts the volumes back.
fn save_crash_note(muted: &[(u32, f32)]) {
    if muted.is_empty() {
        return;
    }
    if let Ok(json) = serde_json::to_string(muted) {
        let _ = std::fs::write(crash_note_path(), json);
    }
}

/// Called once at startup: undo a mute a previous run died without undoing.
pub fn restore_after_crash() {
    let Ok(json) = std::fs::read_to_string(crash_note_path()) else {
        return;
    };
    let muted: Vec<(u32, f32)> = serde_json::from_str(&json).unwrap_or_default();
    if !muted.is_empty() {
        log::info!("возвращаю звук после аварийного выхода ({} прогр.)", muted.len());
    }
    restore(&muted);
    let _ = std::fs::remove_file(crash_note_path());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual end-to-end check: pauses/mutes whatever is playing for 2 s, restores.
    /// Run: cargo test media::tests::pause_resume_cycle -- --ignored --nocapture
    #[test]
    #[ignore]
    fn pause_resume_cycle() {
        mute_others();
        pause();
        std::thread::sleep(std::time::Duration::from_secs(2));
        resume();
        unmute_others();
    }

    /// End-to-end check with something actually playing: every app making sound
    /// goes silent while "recording", and gets its own level back after.
    /// Run: cargo test media::tests::mute_restores_levels -- --ignored --nocapture
    #[test]
    #[ignore]
    fn mute_restores_levels() {
        let me = std::process::id();
        let before: Vec<(u32, f32)> = output_sessions()
            .unwrap()
            .into_iter()
            .filter(|(pid, _, active)| *active && *pid != me && *pid != 0)
            .map(|(pid, volume, _)| (pid, unsafe { volume.GetMasterVolume() }.unwrap_or(0.0)))
            .filter(|(_, level)| *level > 0.01)
            .collect();
        println!("playing before: {before:?}");
        assert!(!before.is_empty(), "start some audio first — nothing to mute");

        mute_others();
        for (pid, _) in &before {
            let level = level_of(*pid);
            println!("during: pid {pid} level {level:.3}");
            assert!(level <= 0.001, "pid {pid} still audible at {level}");
        }

        unmute_others();
        for (pid, was) in &before {
            let level = level_of(*pid);
            println!("after: pid {pid} level {level:.3} (was {was:.3})");
            assert!((level - was).abs() < 0.01, "pid {pid} came back at {level}, was {was}");
        }
    }

    /// Volume of the first session belonging to `pid`, or -1 when it is gone.
    fn level_of(pid: u32) -> f32 {
        for (session_pid, volume, _) in output_sessions().unwrap() {
            if session_pid == pid {
                return unsafe { volume.GetMasterVolume() }.unwrap_or(-1.0);
            }
        }
        -1.0
    }

    /// Read-only probe: the session manager must answer and list sessions
    /// without erroring (count may be 0 when nothing is playing).
    #[test]
    fn session_manager_responds() {
        let mgr = Manager::RequestAsync().unwrap().get().unwrap();
        let sessions = mgr.GetSessions().unwrap();
        for s in &sessions {
            let st = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus());
            println!(
                "session: {:?} status: {st:?}",
                s.SourceAppUserModelId().map(|h| h.to_string_lossy())
            );
        }
    }

    /// Read-only probe: per-app volumes must be listable, and every level must
    /// look like a volume (0..=1). Prints what is currently making sound.
    #[test]
    #[ignore = "needs a real audio device (absent on CI)"]
    fn output_sessions_listable() {
        let sessions = output_sessions().unwrap();
        for (pid, volume, active) in &sessions {
            let level = unsafe { volume.GetMasterVolume() }.unwrap_or(-1.0);
            println!("pid {pid} active {active} level {level:.2}");
            assert!((0.0..=1.0).contains(&level));
        }
    }
}
