use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hold,   // record while the hotkey is held, transcribe on release
    Toggle, // press to start, press again to stop and transcribe
}

/// Commands sent from the keyboard hook to the worker.
#[derive(Debug, Clone, Copy)]
pub enum Cmd {
    Begin(Mode),
    End,
    Cancel, // Esc during recording — stop and discard, no transcription
    // One shortcut's chord can be a prefix of another's (Ctrl+Alt hold vs
    // Ctrl+Alt+Space toggle): the shorter one fires first, and when the extra
    // key completes the longer chord the recording is handed over to it —
    // Switch just updates the island/mode, the recording itself continues.
    Switch(Mode),
    // Instant action, unrelated to recording — resume music in the browser.
    PlayMusic,
}

const VK_ESCAPE: u32 = 0x1B;

// A hotkey is a list of requirements; each requirement is satisfied by ANY of
// its virtual-key codes (so "Ctrl" matches left OR right control).
type Req = Vec<u32>;

/// One installed shortcut: its key requirements, whether it's a toggle
/// (press-to-start/stop) or hold, and whether its chord is currently down.
struct Binding {
    reqs: Vec<Req>,
    toggle: bool,
    active: bool,
}

static SENDER: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static BINDINGS: Mutex<Vec<Binding>> = Mutex::new(Vec::new());
static PRESSED: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static ACTIVE_REC: AtomicBool = AtomicBool::new(false); // a recording is in flight
// Which binding owns the in-flight recording: index into BINDINGS, -1 = none,
// -2 = started from the island (a click), not a binding.
static OWNER: AtomicI32 = AtomicI32::new(-1);
static PAUSED: AtomicBool = AtomicBool::new(false);
// After an Esc-cancel / island-stop, ignore still-held chords until they're
// fully released, otherwise the next key event would re-arm recording.
static SUPPRESS_UNTIL_RELEASE: AtomicBool = AtomicBool::new(false);
// Key-event tick when the in-flight recording started from a binding.
static REC_START_TICK: AtomicU32 = AtomicU32::new(0);
// An unrelated key only means "that was someone else's shortcut" right after
// the chord fired; later on it's a slip of the finger and must not cost the
// dictation.
const FOREIGN_SHORTCUT_WINDOW_MS: u32 = 1000;

/// Flip the global pause. Returns the new paused state. While paused the hotkey
/// never starts a recording (used from the tray "Пауза" toggle).
pub fn toggle_paused() -> bool {
    !PAUSED.fetch_xor(true, Ordering::SeqCst)
}

pub fn is_paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}

/// Start a toggle recording from a click on the island's idle pill. Keeps the
/// hook's own state in sync so the hotkey and the pill agree on what's running.
pub fn island_start() {
    if PAUSED.load(Ordering::Relaxed) || ACTIVE_REC.load(Ordering::SeqCst) {
        return;
    }
    OWNER.store(-2, Ordering::SeqCst);
    ACTIVE_REC.store(true, Ordering::SeqCst);
    emit(Cmd::Begin(Mode::Toggle));
}

/// Stop the in-flight recording from a click on the island's stop button.
pub fn island_stop() {
    if !ACTIVE_REC.swap(false, Ordering::SeqCst) {
        return;
    }
    OWNER.store(-1, Ordering::SeqCst);
    // If a physical chord is still held, don't let its release re-fire.
    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
    emit(Cmd::End);
}

/// Cancel + discard the in-flight recording from a click on the island's ✕.
pub fn island_cancel() {
    if !ACTIVE_REC.swap(false, Ordering::SeqCst) {
        return;
    }
    OWNER.store(-1, Ordering::SeqCst);
    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
    emit(Cmd::Cancel);
}

/// id passed to RegisterHotKey for the "play music" action (unrelated to recording).
pub const PLAY_MUSIC_HOTKEY_ID: i32 = 1;

/// Parse "Ctrl+F8" into (modifiers, vk) for RegisterHotKey — a single-key global
/// hotkey, unlike the chord-based bindings above which drive the recording hook.
fn parse_action_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for tok in s.split('+') {
        match tok.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "rightctrl" | "rctrl" | "leftctrl" | "lctrl" => mods |= MOD_CONTROL,
            "alt" | "rightalt" | "ralt" | "leftalt" | "lalt" => mods |= MOD_ALT,
            "shift" | "rightshift" | "rshift" | "leftshift" | "lshift" => mods |= MOD_SHIFT,
            "win" | "meta" => mods |= MOD_WIN,
            "space" => vk = Some(0x20),
            "tab" => vk = Some(0x09),
            "f1" => vk = Some(0x70), "f2" => vk = Some(0x71),
            "f3" => vk = Some(0x72), "f4" => vk = Some(0x73),
            "f5" => vk = Some(0x74), "f6" => vk = Some(0x75),
            "f7" => vk = Some(0x76), "f8" => vk = Some(0x77),
            "f9" => vk = Some(0x78), "f10" => vk = Some(0x79),
            "f11" => vk = Some(0x7A), "f12" => vk = Some(0x7B),
            t => {
                let mut ch = t.chars();
                if let Some(c) = ch.next() {
                    if ch.next().is_none() && c.is_ascii_alphanumeric() {
                        vk = Some(c.to_ascii_uppercase() as u32);
                    }
                }
            }
        }
    }
    vk.map(|v| (mods, v))
}

/// Register a global hotkey for an instant action (not tied to recording). Must
/// be called on the thread that runs the message loop — WM_HOTKEY arrives there.
pub fn register_action_hotkey(combo: &str, id: i32) -> bool {
    match parse_action_hotkey(combo) {
        Some((mods, vk)) => unsafe { RegisterHotKey(None, id, mods, vk).is_ok() },
        None => false,
    }
}

/// Called from the message loop when WM_HOTKEY fires for PLAY_MUSIC_HOTKEY_ID.
pub fn play_music_pressed() {
    emit(Cmd::PlayMusic);
}

fn token_to_vks(tok: &str) -> Option<Req> {
    let t = tok.trim().to_ascii_lowercase();
    let v = match t.as_str() {
        "ctrl" | "control" => vec![0xA2, 0xA3],
        "alt" => vec![0xA4, 0xA5],
        "shift" => vec![0xA0, 0xA1],
        "win" | "meta" => vec![0x5B, 0x5C],
        "rightctrl" | "rctrl" => vec![0xA3],
        "leftctrl" | "lctrl" => vec![0xA2],
        "rightalt" | "ralt" => vec![0xA5],
        "leftalt" | "lalt" => vec![0xA4],
        "rightshift" | "rshift" => vec![0xA1],
        "leftshift" | "lshift" => vec![0xA0],
        "capslock" | "caps" => vec![0x14],
        "space" => vec![0x20],
        "tab" => vec![0x09],
        "f1" => vec![0x70], "f2" => vec![0x71], "f3" => vec![0x72], "f4" => vec![0x73],
        "f5" => vec![0x74], "f6" => vec![0x75], "f7" => vec![0x76], "f8" => vec![0x77],
        "f9" => vec![0x78], "f10" => vec![0x79], "f11" => vec![0x7A], "f12" => vec![0x7B],
        _ => {
            let mut ch = t.chars();
            let c = ch.next()?;
            if ch.next().is_none() && c.is_ascii_alphanumeric() {
                vec![c.to_ascii_uppercase() as u32]
            } else {
                return None;
            }
        }
    };
    Some(v)
}

/// Parse "Ctrl+Alt+Space" into a set of requirements. Falls back to RightCtrl.
pub fn parse_hotkey(s: &str) -> Vec<Req> {
    let reqs: Vec<Req> = s.split('+').filter_map(token_to_vks).collect();
    if reqs.is_empty() {
        vec![vec![0xA3]] // RightCtrl
    } else {
        reqs
    }
}

fn satisfied(hotkey: &[Req], pressed: &HashSet<u32>) -> bool {
    !hotkey.is_empty() && hotkey.iter().all(|r| r.iter().any(|vk| pressed.contains(vk)))
}

/// Is this key part of any shortcut? Keys that aren't mean the user is doing
/// something else with the same modifiers (Ctrl+Alt+→ in an editor).
fn belongs_to_a_shortcut(bindings: &[Binding], vk: u32) -> bool {
    bindings.iter().any(|b| b.reqs.iter().any(|r| r.contains(&vk)))
}

/// Remove keys from `pressed` that the OS reports are no longer held down.
/// WH_KEYBOARD_LL can miss WM_KEYUP across focus jumps, UAC, lock/sleep, etc.;
/// without pruning, a ghost key stays in `pressed` forever and disables all
/// shortcuts (either via `unrelated_held` or `SUPPRESS_UNTIL_RELEASE`).
fn prune_released_keys(
    pressed: &mut HashSet<u32>,
    keep_vk: Option<u32>,
    mut is_down: impl FnMut(u32) -> bool,
) {
    pressed.retain(|&k| Some(k) == keep_vk || is_down(k));
}

fn is_key_physically_down(vk: u32) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

        // Esc cancels an in-flight recording and is swallowed so it doesn't also
        // reach the focused app. Only fires while actually recording.
        if is_down && vk == VK_ESCAPE && ACTIVE_REC.load(Ordering::SeqCst) {
            ACTIVE_REC.store(false, Ordering::SeqCst);
            OWNER.store(-1, Ordering::SeqCst);
            SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
            emit(Cmd::Cancel);
            return LRESULT(1);
        }
        // Paused: pass keys through, never start/stop a recording.
        if PAUSED.load(Ordering::Relaxed) {
            return CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam);
        }
        if is_down || is_up {
            let mut pg = PRESSED.lock().unwrap();
            let pressed = pg.get_or_insert_with(HashSet::new);
            if is_down {
                pressed.insert(vk);
                prune_released_keys(pressed, Some(vk), is_key_physically_down);
            } else {
                pressed.remove(&vk);
                prune_released_keys(pressed, None, is_key_physically_down);
            }
            let mut bindings = BINDINGS.lock().unwrap();

            // Post-cancel: swallow still-held chords until all are released.
            if SUPPRESS_UNTIL_RELEASE.load(Ordering::SeqCst) {
                let mut any = false;
                for b in bindings.iter_mut() {
                    b.active = satisfied(&b.reqs, pressed);
                    any |= b.active;
                }
                if !any {
                    SUPPRESS_UNTIL_RELEASE.store(false, Ordering::SeqCst);
                }
                return CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam);
            }

            // A key that belongs to no shortcut turns the chord into someone
            // else's shortcut (Ctrl+Alt+→ in an editor, Ctrl+Alt+T in a
            // terminal): throw away the recording the shorter chord just
            // started, and stay quiet until the whole chord is released.
            // Only while the owning chord is still held and the recording is
            // fresh — otherwise the key just passes through, recording goes on.
            if is_down && !belongs_to_a_shortcut(&bindings, vk) {
                let o = OWNER.load(Ordering::SeqCst);
                let fresh = kb.time.wrapping_sub(REC_START_TICK.load(Ordering::SeqCst))
                    < FOREIGN_SHORTCUT_WINDOW_MS;
                if ACTIVE_REC.load(Ordering::SeqCst)
                    && o >= 0
                    && bindings[o as usize].active
                    && fresh
                {
                    ACTIVE_REC.store(false, Ordering::SeqCst);
                    OWNER.store(-1, Ordering::SeqCst);
                    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
                    for b in bindings.iter_mut() {
                        b.active = satisfied(&b.reqs, pressed);
                    }
                    emit(Cmd::Cancel);
                }
                return CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam);
            }
            // Same idea before the fact: don't start while an unrelated key is
            // already held down.
            let unrelated_held = pressed
                .iter()
                .any(|k| !belongs_to_a_shortcut(&bindings, *k));

            for i in 0..bindings.len() {
                let sat = satisfied(&bindings[i].reqs, pressed);
                let prev = bindings[i].active;
                bindings[i].active = sat;
                if sat && !prev {
                    // rising edge
                    if unrelated_held {
                        continue;
                    }
                    if !ACTIVE_REC.load(Ordering::SeqCst) {
                        OWNER.store(i as i32, Ordering::SeqCst);
                        REC_START_TICK.store(kb.time, Ordering::SeqCst);
                        ACTIVE_REC.store(true, Ordering::SeqCst);
                        let mode = if bindings[i].toggle { Mode::Toggle } else { Mode::Hold };
                        emit(Cmd::Begin(mode));
                    } else if OWNER.load(Ordering::SeqCst) == i as i32 && bindings[i].toggle {
                        // second press of the owning toggle → stop
                        ACTIVE_REC.store(false, Ordering::SeqCst);
                        OWNER.store(-1, Ordering::SeqCst);
                        emit(Cmd::End);
                    } else {
                        // Another binding owns the recording. If its chord is a
                        // strict subset of this one (Ctrl+Alt owns, Ctrl+Alt+Space
                        // just completed), the user meant THIS shortcut — hand the
                        // in-flight recording over instead of ignoring it.
                        let o = OWNER.load(Ordering::SeqCst);
                        if o >= 0 {
                            let o = o as usize;
                            // Each of the owner's requirements must overlap one of
                            // ours (LeftCtrl counts as covered by a generic Ctrl).
                            let covered = bindings[o].reqs.iter().all(|ro| {
                                bindings[i]
                                    .reqs
                                    .iter()
                                    .any(|ri| ro.iter().any(|vk| ri.contains(vk)))
                            });
                            if o != i
                                && bindings[o].reqs.len() < bindings[i].reqs.len()
                                && covered
                            {
                                OWNER.store(i as i32, Ordering::SeqCst);
                                if bindings[o].toggle != bindings[i].toggle {
                                    let mode =
                                        if bindings[i].toggle { Mode::Toggle } else { Mode::Hold };
                                    emit(Cmd::Switch(mode));
                                }
                            } else if o != i
                                && bindings[i].reqs.len() < bindings[o].reqs.len()
                            {
                                // Reverse case: this chord is a strict prefix of the
                                // owner's (Ctrl+Alt pressed while Ctrl+Alt+Space owns
                                // a toggle recording) → stop and transcribe. Suppress
                                // so completing the longer chord while keys are still
                                // held doesn't immediately start a new recording.
                                let sub = bindings[i].reqs.iter().all(|ri| {
                                    bindings[o]
                                        .reqs
                                        .iter()
                                        .any(|ro| ri.iter().any(|vk| ro.contains(vk)))
                                });
                                if sub {
                                    ACTIVE_REC.store(false, Ordering::SeqCst);
                                    OWNER.store(-1, Ordering::SeqCst);
                                    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
                                    emit(Cmd::End);
                                }
                            }
                        }
                    }
                } else if !sat && prev {
                    // falling edge: only a hold binding stops on release
                    if OWNER.load(Ordering::SeqCst) == i as i32
                        && !bindings[i].toggle
                        && ACTIVE_REC.load(Ordering::SeqCst)
                    {
                        ACTIVE_REC.store(false, Ordering::SeqCst);
                        OWNER.store(-1, Ordering::SeqCst);
                        emit(Cmd::End);
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
}

fn emit(cmd: Cmd) {
    if let Ok(guard) = SENDER.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(cmd);
        }
    }
}

/// Install the low-level keyboard hook with a set of bindings, each `(combo,
/// is_toggle)`. Must be called on the thread that runs the message loop.
pub fn install(bindings: &[(String, bool)], tx: Sender<Cmd>) -> windows::core::Result<HHOOK> {
    let mut v = Vec::new();
    for (combo, toggle) in bindings {
        let reqs = parse_hotkey(combo);
        if !reqs.is_empty() {
            v.push(Binding { reqs, toggle: *toggle, active: false });
        }
    }
    *BINDINGS.lock().unwrap() = v;
    *PRESSED.lock().unwrap() = Some(HashSet::new());
    *SENDER.lock().unwrap() = Some(tx);
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prunes_ghost_unrelated_key_so_shortcuts_recover() {
        let bindings = vec![
            Binding { reqs: parse_hotkey("LeftCtrl+LeftAlt"), toggle: false, active: false },
            Binding { reqs: parse_hotkey("Ctrl+Alt+Space"), toggle: true, active: false },
        ];
        let mut pressed: HashSet<u32> = [0x54, 0xA2, 0xA4].into_iter().collect(); // T (ghost), LCtrl, LAlt
        let os_down: HashSet<u32> = [0xA2].into_iter().collect(); // OS reports only LCtrl down

        prune_released_keys(&mut pressed, Some(0xA4), |vk| os_down.contains(&vk));

        assert!(!pressed.contains(&0x54), "ghost unrelated key must be removed");
        assert!(pressed.contains(&0xA2), "physically held key must stay");
        assert!(pressed.contains(&0xA4), "current keydown must stay even before OS updates state");
        assert!(!pressed.iter().any(|k| !belongs_to_a_shortcut(&bindings, *k)));
    }

    #[test]
    fn prunes_ghost_shortcut_keys_so_suppress_clears() {
        let reqs = parse_hotkey("LeftCtrl+LeftAlt");
        let mut pressed: HashSet<u32> = [0xA2, 0xA4].into_iter().collect(); // both missed KEYUP

        prune_released_keys(&mut pressed, Some(0xA2), |_vk| false);

        assert!(!satisfied(&reqs, &pressed), "stuck chord must clear on next key event");
        assert!(pressed.contains(&0xA2), "keep_vk stays for the current press");
        assert!(!pressed.contains(&0xA4), "ghost modifier must be dropped");
    }

    #[test]
    fn prunes_all_released_keys_when_keep_vk_is_none() {
        let mut pressed: HashSet<u32> = [0xA2, 0xA4, 0x20].into_iter().collect();
        prune_released_keys(&mut pressed, None, |vk| vk == 0x20);
        assert_eq!(pressed, [0x20].into_iter().collect());
    }
}
