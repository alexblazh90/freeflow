use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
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
}

const VK_ESCAPE: u32 = 0x1B;

// A hotkey is a list of requirements; each requirement is satisfied by ANY of
// its virtual-key codes (so "Ctrl" matches left OR right control).
type Req = Vec<u32>;

static SENDER: Mutex<Option<Sender<Cmd>>> = Mutex::new(None);
static HOTKEY: Mutex<Vec<Req>> = Mutex::new(Vec::new());
static PRESSED: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static MODE: AtomicU8 = AtomicU8::new(0); // 0 = hold, 1 = toggle
static COMBO_ACTIVE: AtomicBool = AtomicBool::new(false);
static RECORDING: AtomicBool = AtomicBool::new(false);
static ACTIVE_REC: AtomicBool = AtomicBool::new(false); // a recording is in flight
static PAUSED: AtomicBool = AtomicBool::new(false);
// After an Esc-cancel, ignore the still-held chord until it's fully released,
// otherwise the next key event would re-arm recording.
static SUPPRESS_UNTIL_RELEASE: AtomicBool = AtomicBool::new(false);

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
    RECORDING.store(true, Ordering::SeqCst);
    ACTIVE_REC.store(true, Ordering::SeqCst);
    emit(Cmd::Begin(Mode::Toggle));
}

/// Stop the in-flight recording from a click on the island's stop button.
pub fn island_stop() {
    if !ACTIVE_REC.swap(false, Ordering::SeqCst) {
        return;
    }
    RECORDING.store(false, Ordering::SeqCst);
    // If the physical chord is still held, don't let its release re-fire.
    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
    emit(Cmd::End);
}

/// Cancel + discard the in-flight recording from a click on the island's ✕.
pub fn island_cancel() {
    if !ACTIVE_REC.swap(false, Ordering::SeqCst) {
        return;
    }
    RECORDING.store(false, Ordering::SeqCst);
    SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
    emit(Cmd::Cancel);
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
            COMBO_ACTIVE.store(false, Ordering::SeqCst);
            RECORDING.store(false, Ordering::SeqCst);
            SUPPRESS_UNTIL_RELEASE.store(true, Ordering::SeqCst);
            emit(Cmd::Cancel);
            return LRESULT(1);
        }
        // Paused: pass keys through, never start/stop a recording.
        if PAUSED.load(Ordering::Relaxed) {
            return CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam);
        }
        if is_down || is_up {
            let active = {
                let mut pg = PRESSED.lock().unwrap();
                let pressed = pg.get_or_insert_with(HashSet::new);
                if is_down {
                    pressed.insert(vk);
                } else {
                    pressed.remove(&vk);
                }
                let hk = HOTKEY.lock().unwrap();
                satisfied(&hk, pressed)
            };
            // Post-cancel: swallow the still-held chord until it's released.
            if SUPPRESS_UNTIL_RELEASE.load(Ordering::SeqCst) {
                if !active {
                    SUPPRESS_UNTIL_RELEASE.store(false, Ordering::SeqCst);
                }
                COMBO_ACTIVE.store(active, Ordering::SeqCst);
                return CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam);
            }
            let prev = COMBO_ACTIVE.swap(active, Ordering::SeqCst);
            let toggle = MODE.load(Ordering::Relaxed) == 1;
            if active && !prev {
                if toggle {
                    // flip recording on each chord press
                    if RECORDING.fetch_xor(true, Ordering::SeqCst) {
                        ACTIVE_REC.store(false, Ordering::SeqCst);
                        emit(Cmd::End);
                    } else {
                        ACTIVE_REC.store(true, Ordering::SeqCst);
                        emit(Cmd::Begin(Mode::Toggle));
                    }
                } else {
                    ACTIVE_REC.store(true, Ordering::SeqCst);
                    emit(Cmd::Begin(Mode::Hold));
                }
            } else if !active && prev && !toggle {
                ACTIVE_REC.store(false, Ordering::SeqCst);
                emit(Cmd::End);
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

/// Install the low-level keyboard hook. Must be called on the thread that runs
/// the message loop.
pub fn install(hotkey: &str, mode: Mode, tx: Sender<Cmd>) -> windows::core::Result<HHOOK> {
    *HOTKEY.lock().unwrap() = parse_hotkey(hotkey);
    *PRESSED.lock().unwrap() = Some(HashSet::new());
    MODE.store(if mode == Mode::Toggle { 1 } else { 0 }, Ordering::SeqCst);
    *SENDER.lock().unwrap() = Some(tx);
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0)
    }
}
