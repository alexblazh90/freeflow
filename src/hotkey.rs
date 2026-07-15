use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, HHOOK, KBDLLHOOKSTRUCT, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// Push-to-talk transitions produced by the low-level keyboard hook.
#[derive(Debug, Clone, Copy)]
pub enum Ptt {
    Down,
    Up,
}

static SENDER: Mutex<Option<Sender<Ptt>>> = Mutex::new(None);
static TARGET_VK: AtomicU32 = AtomicU32::new(0xA3); // RightCtrl
static HELD: AtomicBool = AtomicBool::new(false);

/// Map a human hotkey name to a Win32 virtual-key code. Falls back to RightCtrl.
pub fn vk_from_name(name: &str) -> u32 {
    match name.to_ascii_lowercase().replace(['_', '-', ' '], "").as_str() {
        "rightctrl" | "rctrl" => 0xA3,
        "leftctrl" | "lctrl" => 0xA2,
        "rightalt" | "ralt" => 0xA5,
        "leftalt" | "lalt" => 0xA4,
        "rightshift" | "rshift" => 0xA1,
        "leftshift" | "lshift" => 0xA0,
        "capslock" | "caps" => 0x14,
        "f1" => 0x70, "f2" => 0x71, "f3" => 0x72, "f4" => 0x73,
        "f5" => 0x74, "f6" => 0x75, "f7" => 0x76, "f8" => 0x77,
        "f9" => 0x78, "f10" => 0x79, "f11" => 0x7A, "f12" => 0x7B,
        _ => 0xA3,
    }
}

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if kb.vkCode == TARGET_VK.load(Ordering::Relaxed) {
            match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => {
                    if !HELD.swap(true, Ordering::SeqCst) {
                        emit(Ptt::Down);
                    }
                }
                WM_KEYUP | WM_SYSKEYUP => {
                    if HELD.swap(false, Ordering::SeqCst) {
                        emit(Ptt::Up);
                    }
                }
                _ => {}
            }
        }
    }
    CallNextHookEx(HHOOK(std::ptr::null_mut()), code, wparam, lparam)
}

fn emit(ev: Ptt) {
    if let Ok(guard) = SENDER.lock() {
        if let Some(tx) = guard.as_ref() {
            let _ = tx.send(ev);
        }
    }
}

/// Install the low-level keyboard hook. Must be called on the thread that runs
/// the message loop (see `run_message_loop`).
pub fn install(vk: u32, tx: Sender<Ptt>) -> windows::core::Result<HHOOK> {
    TARGET_VK.store(vk, Ordering::SeqCst);
    *SENDER.lock().unwrap() = Some(tx);
    unsafe {
        let hmod = GetModuleHandleW(None)?;
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), hmod, 0)
    }
}
