use std::thread::sleep;
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, VIRTUAL_KEY,
};

use crate::config::Config;

const VK_CONTROL: u16 = 0x11;
const VK_V: u16 = 0x56;

/// Insert text into whatever window has focus, per config (`paste` or `type`).
pub fn insert(text: &str, cfg: &Config) {
    if text.is_empty() {
        return;
    }
    if cfg.insert.mode == "type" {
        type_unicode(text);
    } else {
        paste(text, cfg);
    }
}

fn paste(text: &str, cfg: &Config) {
    let saved = if cfg.insert.restore_clipboard { get_clipboard() } else { None };

    if let Err(e) = set_clipboard(text) {
        log::error!("clipboard set failed ({e}), fallback to typing");
        type_unicode(text);
        return;
    }
    // Let the target app observe the new clipboard, then confirm our text is
    // actually there before pasting — a clipboard manager may have raced us.
    // Re-set once if it doesn't match, so Ctrl+V never pastes someone else's text.
    sleep(Duration::from_millis(30));
    if get_clipboard().as_deref() != Some(text) {
        let _ = set_clipboard(text);
        sleep(Duration::from_millis(30));
    }
    send_ctrl_v();

    if let Some(prev) = saved {
        sleep(Duration::from_millis(cfg.insert.restore_delay_ms));
        let _ = set_clipboard(&prev);
    }
}

fn get_clipboard() -> Option<String> {
    arboard::Clipboard::new().ok()?.get_text().ok()
}

fn set_clipboard(text: &str) -> Result<(), String> {
    arboard::Clipboard::new()
        .map_err(|e| e.to_string())?
        .set_text(text.to_string())
        .map_err(|e| e.to_string())
}

fn key(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_ctrl_v() {
    let inputs = [
        key(VK_CONTROL, 0, KEYBD_EVENT_FLAGS(0)),
        key(VK_V, 0, KEYBD_EVENT_FLAGS(0)),
        key(VK_V, 0, KEYEVENTF_KEYUP),
        key(VK_CONTROL, 0, KEYEVENTF_KEYUP),
    ];
    send(&inputs);
}

/// Fallback insertion: synthesize the text as Unicode keystrokes.
fn type_unicode(text: &str) {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(text.len() * 2);
    for cu in text.encode_utf16() {
        inputs.push(key(0, cu, KEYEVENTF_UNICODE));
        inputs.push(key(0, cu, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    if !inputs.is_empty() {
        send(&inputs);
    }
}
