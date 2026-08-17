// Pause other apps' audio (Spotify, browser, video) while recording and
// resume it afterwards — Wispr Flow's "pause media during dictation".
// Uses the system media-session API (the same one the hardware play/pause
// key talks to): only sessions that were actually PLAYING get paused, and
// only those get resumed, so nothing starts that wasn't already playing.
use std::sync::Mutex;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};

/// Sessions we paused at record start; resumed (and cleared) at record end.
static PAUSED_BY_US: Mutex<Vec<Session>> = Mutex::new(Vec::new());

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

/// Resume only the sessions pause() stopped, and only if they are still
/// paused (the user may have hit play themselves mid-recording). No-op when
/// nothing was paused, so it's safe to call on every record end/cancel.
pub fn resume() {
    let sessions = std::mem::take(&mut *PAUSED_BY_US.lock().unwrap());
    for s in sessions {
        let still_paused = s
            .GetPlaybackInfo()
            .and_then(|i| i.PlaybackStatus())
            .map(|st| st == Status::Paused)
            .unwrap_or(true);
        if still_paused {
            if let Ok(op) = s.TryPlayAsync() {
                let _ = op.get();
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Manual end-to-end check: pauses whatever is playing for 2 s, resumes.
    /// Run: cargo test media::tests::pause_resume_cycle -- --ignored --nocapture
    #[test]
    #[ignore]
    fn pause_resume_cycle() {
        pause();
        std::thread::sleep(std::time::Duration::from_secs(2));
        resume();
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
}
