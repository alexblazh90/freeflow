// Small always-on-top indicator (a compact pill, ~Wispr-sized). Shows app state:
// ready → a short dim bar; recording → a live waveform driven by the mic level;
// processing → a spinner; error → a red bar for ~2s. Draggable: click and drag it
// anywhere; the position is remembered between launches. Drawn with GDI, runs on
// the main message loop.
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
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, GetCursorPos, GetWindowRect, LoadCursorW,
    RegisterClassW, SetTimer, SetWindowPos, ShowWindow,
    SystemParametersInfoW, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_SIZEALL, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

pub const READY: u8 = 0;
pub const HOLD: u8 = 1;
pub const TOGGLE: u8 = 2;
pub const PROCESSING: u8 = 3;
pub const ERROR: u8 = 4;

static STATE: AtomicU8 = AtomicU8::new(READY);
static FRAME: AtomicU32 = AtomicU32::new(0);
static ERROR_AT: AtomicU32 = AtomicU32::new(0);

// Drag state.
static DRAGGING: AtomicBool = AtomicBool::new(false);
static DRAG_DX: AtomicI32 = AtomicI32::new(0);
static DRAG_DY: AtomicI32 = AtomicI32::new(0);

pub fn set_state(s: u8) {
    if s == ERROR {
        ERROR_AT.store(FRAME.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    STATE.store(s, Ordering::Relaxed);
}

const W: i32 = 116;
const H: i32 = 30;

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

        // rounded pill shape (transparent corners)
        let rgn = CreateRoundRectRgn(0, 0, W + 1, H + 1, H, H);
        let _ = SetWindowRgn(hwnd, rgn, true);

        let _ = SetTimer(hwnd, 1, 45, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            DRAG_DX.store(pt.x - rc.left, Ordering::Relaxed);
            DRAG_DY.store(pt.y - rc.top, Ordering::Relaxed);
            DRAGGING.store(true, Ordering::Relaxed);
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE if DRAGGING.load(Ordering::Relaxed) => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let x = pt.x - DRAG_DX.load(Ordering::Relaxed);
            let y = pt.y - DRAG_DY.load(Ordering::Relaxed);
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_LBUTTONUP if DRAGGING.load(Ordering::Relaxed) => {
            DRAGGING.store(false, Ordering::Relaxed);
            let _ = ReleaseCapture();
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            save_pos(rc.left, rc.top);
            LRESULT(0)
        }
        WM_TIMER => {
            let f = FRAME.fetch_add(1, Ordering::Relaxed) + 1;
            if STATE.load(Ordering::Relaxed) == ERROR
                && f.wrapping_sub(ERROR_AT.load(Ordering::Relaxed)) > 45
            {
                STATE.store(READY, Ordering::Relaxed);
            }
            let _ = InvalidateRect(hwnd, None, false);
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
    match STATE.load(Ordering::Relaxed) {
        HOLD | TOGGLE => draw_wave(hdc, rc, frame),
        PROCESSING => draw_spinner(hdc, cx, cy, frame),
        ERROR => {
            let b = CreateSolidBrush(rgb(230, 70, 70));
            let bar = RECT { left: cx - 16, top: cy - 2, right: cx + 16, bottom: cy + 2 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
        _ => {
            // ready — short dim bar, unobtrusive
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
