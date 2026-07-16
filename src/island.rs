// Small always-on-top indicator (a compact pill, Wispr-styled). Shows app state:
// ready → a short dim bar; recording → a live waveform + rainbow ring; processing
// → the Wispr pulsing-circle Lottie; error → a red bar for ~2s. Draggable; the
// position is remembered between launches.
//
// Two renderers share this window: `web` (WebView2, in island_web.rs — the Wispr
// visuals) and `gdi` (the lightweight fallback drawn below). The renderer is
// chosen at startup from config.island_renderer, auto-falling back to GDI.
use core::ffi::c_void;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    GetStockObject, InvalidateRect, SelectObject, SetWindowRgn, HDC, NULL_PEN, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, GetWindowRect, LoadCursorW,
    RegisterClassW, SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_SIZEALL, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE,
    SW_HIDE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_DPICHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SIZE, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::island_web;

pub const READY: u8 = 0;
pub const HOLD: u8 = 1;
pub const TOGGLE: u8 = 2;
pub const PROCESSING: u8 = 3;
pub const ERROR: u8 = 4;
pub const PAUSED: u8 = 5;

static STATE: AtomicU8 = AtomicU8::new(READY);
static FRAME: AtomicU32 = AtomicU32::new(0);
static ERROR_AT: AtomicU32 = AtomicU32::new(0);

static WEB_MODE: AtomicBool = AtomicBool::new(false);
static LAST_SIZED: AtomicU8 = AtomicU8::new(255); // force first size+push

// Drag state (shared by both renderers).
static DRAGGING: AtomicBool = AtomicBool::new(false);
static DRAG_DX: AtomicI32 = AtomicI32::new(0);
static DRAG_DY: AtomicI32 = AtomicI32::new(0);

pub fn set_state(s: u8) {
    if s == ERROR {
        ERROR_AT.store(FRAME.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    STATE.store(s, Ordering::Relaxed);
}

// GDI fallback pill size (fixed).
const W: i32 = 116;
const H: i32 = 30;

// Web pill logical sizes (CSS px; WebView2 scales to DPI). The window hugs the
// pill so transparent margins never eat clicks. Idle is small; recording grows
// to a full ~46px-tall pill like Wispr's.
// Handy geometry: 40px-tall card, width per state. Idle is hidden (see timer).
fn logical_w(state: u8) -> i32 {
    match state {
        HOLD | TOGGLE => 172,
        PROCESSING => 216,
        ERROR => 150,
        PAUSED => 140,
        _ => 172,
    }
}
fn logical_h(_state: u8) -> i32 {
    40
}

/// State to display: pause overrides everything while it's on.
fn display_state() -> u8 {
    if crate::hotkey::is_paused() {
        PAUSED
    } else {
        STATE.load(Ordering::Relaxed)
    }
}

fn pos_file() -> std::path::PathBuf {
    crate::config::config_dir().join("island.pos")
}

/// Saved "x y", clamped to the work area; None → default bottom-center.
fn load_pos(wa: &RECT) -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(pos_file()).ok()?;
    let mut it = text.split_whitespace();
    let x: i32 = it.next()?.parse().ok()?;
    let y: i32 = it.next()?.parse().ok()?;
    let x = x.clamp(wa.left, wa.right - W);
    let y = y.clamp(wa.top, wa.bottom - H);
    Some((x, y))
}

fn save_pos(x: i32, y: i32) {
    let _ = std::fs::write(pos_file(), format!("{x} {y}"));
}

pub fn create() {
    let want_web = crate::config::load().island_renderer != "gdi";
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FreeFlowIsland");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_SIZEALL).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let (x, y) = load_pos(&wa).unwrap_or_else(|| {
            (wa.left + (wa.right - wa.left) / 2 - W / 2, wa.bottom - H - 14)
        });

        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            x,
            y,
            W,
            H,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let web = want_web && island_web::init(hwnd);
        if web {
            WEB_MODE.store(true, Ordering::Relaxed);
            size_web(hwnd, READY);
        } else {
            // GDI fallback: fixed rounded pill.
            let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, H, H);
            let _ = SetWindowRgn(hwnd, rgn, true);
        }

        let _ = SetTimer(hwnd, 1, 45, None);
        // Web pill starts hidden (idle) and the timer shows it on activity; the
        // GDI fallback pill is always visible.
        if !web {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// Resize the (web) window to hug the pill for `state`, keeping its centre, and
/// re-clip to a rounded region. Also nudges the webview to refill.
unsafe fn size_web(hwnd: HWND, state: u8) {
    let scale = (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0);
    let w = (logical_w(state) as f32 * scale) as i32;
    let h = (logical_h(state) as f32 * scale) as i32;
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let cx = (rc.left + rc.right) / 2;
    let cy = (rc.top + rc.bottom) / 2;
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, cx - w / 2, cy - h / 2, w, h, SWP_NOACTIVATE);
    // No window region clip in web mode: the WebView2 background is transparent
    // and the CSS pill draws its own anti-aliased rounded corners. A region clip
    // would give jagged, aliased edges. The corners of the rect stay transparent.
    let _ = SetWindowRgn(hwnd, None, true);
    island_web::resize(hwnd);
}

// --- drag (called from GDI wndproc and from island_web message handler) ---
pub fn drag_begin(hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        DRAG_DX.store(pt.x - rc.left, Ordering::Relaxed);
        DRAG_DY.store(pt.y - rc.top, Ordering::Relaxed);
        DRAGGING.store(true, Ordering::Relaxed);
    }
}
pub fn drag_to(hwnd: HWND) {
    if !DRAGGING.load(Ordering::Relaxed) {
        return;
    }
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let x = pt.x - DRAG_DX.load(Ordering::Relaxed);
        let y = pt.y - DRAG_DY.load(Ordering::Relaxed);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}
pub fn drag_end(hwnd: HWND) {
    if !DRAGGING.swap(false, Ordering::Relaxed) {
        return;
    }
    unsafe {
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        save_pos(rc.left, rc.top);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // GDI-mode drag (in web mode the webview handles mouse and forwards it).
        WM_LBUTTONDOWN => {
            drag_begin(hwnd);
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE if DRAGGING.load(Ordering::Relaxed) => {
            drag_to(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP if DRAGGING.load(Ordering::Relaxed) => {
            let _ = ReleaseCapture();
            drag_end(hwnd);
            LRESULT(0)
        }
        WM_SIZE if WEB_MODE.load(Ordering::Relaxed) => {
            island_web::resize(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED if WEB_MODE.load(Ordering::Relaxed) => {
            size_web(hwnd, STATE.load(Ordering::Relaxed));
            LRESULT(0)
        }
        WM_TIMER => {
            let f = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
            if STATE.load(Ordering::Relaxed) == ERROR
                && f.wrapping_sub(ERROR_AT.load(Ordering::Relaxed)) > 45
            {
                STATE.store(READY, Ordering::Relaxed);
            }
            let st = display_state();
            if WEB_MODE.load(Ordering::Relaxed) {
                if LAST_SIZED.swap(st, Ordering::Relaxed) != st {
                    // At rest the pill is hidden entirely (like Handy/Wispr); it
                    // only appears while recording / transcribing / error / paused.
                    if st == READY {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    } else {
                        size_web(hwnd, st);
                        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        island_web::push(st, crate::audio::current_level());
                    }
                } else if st == HOLD || st == TOGGLE {
                    island_web::push(st, crate::audio::current_level());
                }
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF((b << 16) | (g << 8) | r)
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);

    let bg = CreateSolidBrush(rgb(28, 28, 34));
    FillRect(hdc, &rc, bg);
    let _ = DeleteObject(bg);

    let cx = (rc.right - rc.left) / 2;
    let cy = (rc.bottom - rc.top) / 2;
    let frame = FRAME.load(Ordering::Relaxed);
    match display_state() {
        HOLD | TOGGLE => draw_wave(hdc, rc, frame),
        PROCESSING => draw_spinner(hdc, cx, cy, frame),
        ERROR => {
            let b = CreateSolidBrush(rgb(230, 70, 70));
            let bar = RECT { left: cx - 16, top: cy - 2, right: cx + 16, bottom: cy + 2 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
        PAUSED => {
            let b = CreateSolidBrush(rgb(60, 60, 66));
            let bar = RECT { left: cx - 10, top: cy - 2, right: cx + 10, bottom: cy + 2 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
        _ => {
            let b = CreateSolidBrush(rgb(80, 80, 90));
            let bar = RECT { left: cx - 12, top: cy - 2, right: cx + 12, bottom: cy + 2 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_wave(hdc: HDC, rc: RECT, frame: u32) {
    let level = (crate::audio::current_level() * 3.5).min(1.0);
    let n = 7i32;
    let bw = 3i32;
    let gap = 3i32;
    let total = n * bw + (n - 1) * gap;
    let cy = (rc.bottom - rc.top) / 2;
    let maxh = (rc.bottom - rc.top) - 12;
    let mut x = (rc.right - rc.left) / 2 - total / 2;

    let orange = CreateSolidBrush(rgb(245, 145, 30));
    for i in 0..n {
        let phase = i as f32 * 0.7 + frame as f32 * 0.35;
        let osc = 0.45 + 0.55 * (phase.sin() * 0.5 + 0.5);
        let h = (4.0 + level * maxh as f32 * osc) as i32;
        let bar = RECT { left: x, top: cy - h / 2, right: x + bw, bottom: cy + h / 2 };
        FillRect(hdc, &bar, orange);
        x += bw + gap;
    }
    let _ = DeleteObject(orange);
}

unsafe fn draw_spinner(hdc: HDC, cx: i32, cy: i32, frame: u32) {
    let n = 8i32;
    let r = 8.0f32;
    let head = (frame as f32 * 0.35) % n as f32;
    let null_pen = GetStockObject(NULL_PEN);
    let old_pen = SelectObject(hdc, null_pen);
    for i in 0..n {
        let ang = i as f32 / n as f32 * TAU;
        let px = cx + (r * ang.cos()) as i32;
        let py = cy + (r * ang.sin()) as i32;
        let dist = ((i as f32 - head).rem_euclid(n as f32)) / n as f32;
        let bright = (1.0 - dist).powf(1.5);
        let v = (60.0 + 195.0 * bright) as u32;
        let br = CreateSolidBrush(rgb(v, (v as f32 * 0.75) as u32, 30));
        let ob = SelectObject(hdc, br);
        let d = RECT { left: px - 2, top: py - 2, right: px + 2, bottom: py + 2 };
        FillRect(hdc, &d, br);
        SelectObject(hdc, ob);
        let _ = DeleteObject(br);
    }
    SelectObject(hdc, old_pen);
}
