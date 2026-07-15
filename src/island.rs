// Floating always-on-top indicator (like a Dynamic Island). Shows app state:
// ready → a small bar; recording → a live waveform driven by the mic level;
// toggle recording → waveform flanked by ✕ / ✓; processing → a spinner;
// error → a red bar for ~2s. Drawn with GDI, runs on the main message loop.
use core::ffi::c_void;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    GetStockObject, InvalidateRect, LineTo, MoveToEx, SelectObject, SetWindowRgn, HDC, NULL_PEN,
    PAINTSTRUCT, PS_SOLID,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, LoadCursorW, RegisterClassW, SetTimer,
    ShowWindow, SystemParametersInfoW, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, SPI_GETWORKAREA,
    SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_PAINT, WM_TIMER, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const READY: u8 = 0;
pub const HOLD: u8 = 1;
pub const TOGGLE: u8 = 2;
pub const PROCESSING: u8 = 3;
pub const ERROR: u8 = 4;

static STATE: AtomicU8 = AtomicU8::new(READY);
static FRAME: AtomicU32 = AtomicU32::new(0);
static ERROR_AT: AtomicU32 = AtomicU32::new(0);

pub fn set_state(s: u8) {
    if s == ERROR {
        ERROR_AT.store(FRAME.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    STATE.store(s, Ordering::Relaxed);
}

const W: i32 = 168;
const H: i32 = 46;

pub fn create() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FreeFlowIsland");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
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
        let x = wa.left + (wa.right - wa.left) / 2 - W / 2;
        let y = wa.bottom - H - 14;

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
        HOLD => draw_wave(hdc, rc, frame, false),
        TOGGLE => draw_wave(hdc, rc, frame, true),
        PROCESSING => draw_spinner(hdc, cx, cy, frame),
        ERROR => {
            let b = CreateSolidBrush(rgb(230, 70, 70));
            let bar = RECT { left: cx - 24, top: cy - 3, right: cx + 24, bottom: cy + 3 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
        _ => {
            // ready — small gray bar
            let b = CreateSolidBrush(rgb(90, 90, 100));
            let bar = RECT { left: cx - 22, top: cy - 3, right: cx + 22, bottom: cy + 3 };
            FillRect(hdc, &bar, b);
            let _ = DeleteObject(b);
        }
    }
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_wave(hdc: HDC, rc: RECT, frame: u32, toggle: bool) {
    let level = (crate::audio::current_level() * 3.5).min(1.0);
    let n = 9i32;
    let bw = 4i32;
    let gap = 4i32;
    let total = n * bw + (n - 1) * gap;
    let cy = (rc.bottom - rc.top) / 2;
    let maxh = (rc.bottom - rc.top) - 16;
    let mut x = (rc.right - rc.left) / 2 - total / 2;

    let orange = CreateSolidBrush(rgb(245, 145, 30));
    for i in 0..n {
        let phase = i as f32 * 0.7 + frame as f32 * 0.35;
        let osc = 0.45 + 0.55 * (phase.sin() * 0.5 + 0.5);
        let h = (6.0 + level * maxh as f32 * osc) as i32;
        let bar = RECT { left: x, top: cy - h / 2, right: x + bw, bottom: cy + h / 2 };
        FillRect(hdc, &bar, orange);
        x += bw + gap;
    }
    let _ = DeleteObject(orange);

    if toggle {
        draw_x(hdc, 17, cy);
        draw_check(hdc, rc.right - 20, cy);
    }
}

unsafe fn draw_x(hdc: HDC, cx: i32, cy: i32) {
    let pen = CreatePen(PS_SOLID, 2, rgb(150, 150, 158));
    let old = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - 5, cy - 5, None);
    let _ = LineTo(hdc, cx + 5, cy + 5);
    let _ = MoveToEx(hdc, cx + 5, cy - 5, None);
    let _ = LineTo(hdc, cx - 5, cy + 5);
    SelectObject(hdc, old);
    let _ = DeleteObject(pen);
}

unsafe fn draw_check(hdc: HDC, cx: i32, cy: i32) {
    let pen = CreatePen(PS_SOLID, 2, rgb(245, 145, 30));
    let old = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, cx - 6, cy, None);
    let _ = LineTo(hdc, cx - 1, cy + 5);
    let _ = LineTo(hdc, cx + 7, cy - 6);
    SelectObject(hdc, old);
    let _ = DeleteObject(pen);
}

unsafe fn draw_spinner(hdc: HDC, cx: i32, cy: i32, frame: u32) {
    let n = 8i32;
    let r = 11.0f32;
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
        // small filled square as a dot
        let d = RECT { left: px - 2, top: py - 2, right: px + 2, bottom: py + 2 };
        FillRect(hdc, &d, br);
        SelectObject(hdc, ob);
        let _ = DeleteObject(br);
    }
    SelectObject(hdc, old_pen);
}
