// Always-on-top indicator, ported 1:1 from Wispr Flow's "Flow Status
// Indicator" (values extracted from their app bundle — see
// assets/DESIGN-NOTES.md). Bottom-dock geometry:
//   resting   40×8   translucent bar, always on screen
//   recording 73×30  black capsule + 10-bar live waveform (toggle: 103×30)
//   processing 98×30 capsule + pulsing dots
//   error     91×30  capsule with red border (~2s, then resting)
// States morph into each other (size/radius/colors ease like Wispr's 0.1s
// curve). Drawn by island_render (layered window, per-pixel alpha).
// Draggable; the position is remembered between launches.
use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetWindowRect, LoadCursorW, RegisterClassW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOPMOST, IDC_SIZEALL,
    SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::island_render::{render, Scene};

pub const READY: u8 = 0;
pub const HOLD: u8 = 1;
pub const TOGGLE: u8 = 2;
pub const PROCESSING: u8 = 3;
pub const ERROR: u8 = 4;
pub const PAUSED: u8 = 5;

static STATE: AtomicU8 = AtomicU8::new(READY);
static TICK: AtomicU32 = AtomicU32::new(0);
static ERROR_AT: AtomicU32 = AtomicU32::new(0);

// Drag state.
static DRAGGING: AtomicBool = AtomicBool::new(false);
static DRAG_DX: AtomicI32 = AtomicI32::new(0);
static DRAG_DY: AtomicI32 = AtomicI32::new(0);

// Window frame (logical px): fits the widest pill (103) + margin; the bar is
// drawn centered inside and the transparent margin is click-through.
const FRAME_W: i32 = 120;
const FRAME_H: i32 = 44;
const TIMER_MS: u32 = 16; // ~60fps so the 0.1s morph and waveform run smooth
const ERROR_TICKS: u32 = 2000 / TIMER_MS; // error resets to resting after ~2s

pub fn set_state(s: u8) {
    if s == ERROR {
        ERROR_AT.store(TICK.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    STATE.store(s, Ordering::Relaxed);
}

/// State to display: pause overrides everything while it's on.
fn display_state() -> u8 {
    if crate::hotkey::is_paused() {
        PAUSED
    } else {
        STATE.load(Ordering::Relaxed)
    }
}

// ── Wispr bottom-dock targets per state (logical px + colors) ──────────────
struct Target {
    w: f32,
    h: f32,
    r: f32,
    bg: [f32; 4],
    border: [f32; 4],
}

const PILL_BG: [f32; 4] = [0.0, 0.0, 0.0, 1.0]; // shade-black
const PILL_BORDER: [f32; 4] = [0.702, 0.698, 0.678, 0.55]; // neutral-700 @ 55%
const ERROR_BORDER: [f32; 4] = [0.973, 0.443, 0.443, 0.85]; // destructive-400

fn target(state: u8) -> Target {
    match state {
        HOLD => Target { w: 73.0, h: 30.0, r: 15.0, bg: PILL_BG, border: PILL_BORDER },
        TOGGLE => Target { w: 103.0, h: 30.0, r: 15.0, bg: PILL_BG, border: PILL_BORDER },
        PROCESSING => Target { w: 98.0, h: 30.0, r: 15.0, bg: PILL_BG, border: PILL_BORDER },
        ERROR => Target { w: 91.0, h: 30.0, r: 15.0, bg: PILL_BG, border: ERROR_BORDER },
        PAUSED => Target {
            w: 40.0,
            h: 8.0,
            r: 6.0,
            bg: [0.0, 0.0, 0.0, 0.35],
            border: [1.0, 1.0, 1.0, 0.35],
        },
        _ => Target {
            w: 40.0,
            h: 8.0,
            r: 6.0,
            bg: [0.0, 0.0, 0.0, 0.5],
            border: [1.0, 1.0, 1.0, 0.5],
        },
    }
}

// ── Animation state (UI thread only) ───────────────────────────────────────
struct Anim {
    w: f32,
    h: f32,
    r: f32,
    bg: [f32; 4],
    border: [f32; 4],
    level: f32,   // smoothed mic level
    wave: f32,    // 0..1 waveform fade-in
    t: f32,       // seconds, drives keyframe animations
}

thread_local! {
    static ANIM: std::cell::RefCell<Anim> = std::cell::RefCell::new(Anim {
        w: 40.0, h: 8.0, r: 6.0,
        bg: [0.0, 0.0, 0.0, 0.5],
        border: [1.0, 1.0, 1.0, 0.5],
        level: 0.0, wave: 0.0, t: 0.0,
    });
}

#[inline]
fn approach(v: &mut f32, target: f32, k: f32) {
    *v += (target - *v) * k;
}

/// Wispr's `wave` keyframes: scale 1 → 1.2 (20%) → 1.5 (40%) → 1.1 (80%)
/// → 1.3 (90%) → 1, eased per segment, looping each second.
fn wave_keyframe(t: f32) -> f32 {
    const K: [(f32, f32); 6] =
        [(0.0, 1.0), (0.2, 1.2), (0.4, 1.5), (0.8, 1.1), (0.9, 1.3), (1.0, 1.0)];
    let t = t.rem_euclid(1.0);
    for i in 0..K.len() - 1 {
        let (t0, v0) = K[i];
        let (t1, v1) = K[i + 1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            let e = f * f * (3.0 - 2.0 * f); // ease-in-out per segment
            return v0 + (v1 - v0) * e;
        }
    }
    1.0
}

/// Processing-dot pulse: opacity .25→1→.25 over 1s, staggered per dot.
fn dot_pulse(t: f32, stagger: f32) -> (f32, f32) {
    let f = (t - stagger).rem_euclid(1.0);
    let p = 1.0 - (2.0 * f - 1.0).abs(); // 0→1→0 triangle
    let e = p * p * (3.0 - 2.0 * p);
    (0.7 + 0.3 * e, 0.25 + 0.75 * e) // (scale, alpha)
}

fn frame(hwnd: HWND) {
    let st = display_state();
    let tgt = target(st);
    let scale = unsafe { (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0) };

    ANIM.with(|a| {
        let a = &mut *a.borrow_mut();
        a.t += TIMER_MS as f32 / 1000.0;
        // Wispr's morph is `all 0.1s`; exponential approach reaching ~95% in
        // ~100ms at 60fps gives the same feel.
        let k = 0.45;
        approach(&mut a.w, tgt.w, k);
        approach(&mut a.h, tgt.h, k);
        approach(&mut a.r, tgt.r, k);
        for i in 0..4 {
            approach(&mut a.bg[i], tgt.bg[i], k);
            approach(&mut a.border[i], tgt.border[i], k);
        }
        let recording = st == HOLD || st == TOGGLE;
        approach(&mut a.wave, if recording { 1.0 } else { 0.0 }, k);
        let lvl = if recording { crate::audio::current_level() } else { 0.0 };
        // fast attack / slower release so the wave jumps with speech and
        // settles gently in pauses
        let lk = if lvl > a.level { 0.55 } else { 0.22 };
        approach(&mut a.level, lvl, lk);

        // waveform: Wispr's 10 bars — 2px wide, 2px gap, base 2px, scaleY =
        // audio-scale × center-bulge × keyframe; stagger 0.1s (2nd half wraps).
        let mut bars = [0.0f32; 10];
        if a.wave > 0.02 {
            // Normalise speech peaks (~0.1..0.8) to 0..1, then a soft power
            // curve so quiet speech still visibly moves the bars; ×8 lets a
            // loud center bar reach the pill's full inner height.
            let v = (a.level * 3.0).min(1.0);
            let audio = 1.0 + v.powf(0.6) * 8.0;
            for (c, b) in bars.iter_mut().enumerate() {
                let m = (4.5 - c as f32).abs();
                let hs = (1.0 - m * m / 48.0).max(0.0);
                let delay = if c < 5 { 0.1 * c as f32 } else { 0.1 * (c as f32 - 10.0) };
                let kf = wave_keyframe(a.t - delay);
                let h = 2.0 * audio * hs * kf * a.wave;
                *b = (h * scale).min((a.h - 8.0).max(0.0) * scale);
            }
        }

        let mut dots = [(0.0f32, 0.0f32); 3];
        if st == PROCESSING {
            for (i, d) in dots.iter_mut().enumerate() {
                *d = dot_pulse(a.t, i as f32 * 0.15);
            }
        }

        let scene = Scene {
            buf_w: (FRAME_W as f32 * scale) as i32,
            buf_h: (FRAME_H as f32 * scale) as i32,
            w: a.w * scale,
            h: a.h * scale,
            r: a.r * scale,
            bg: a.bg,
            border: a.border,
            border_w: scale.max(1.0),
            bars,
            bar_w: 2.0 * scale,
            bar_gap: 2.0 * scale,
            bar_color: [1.0, 1.0, 1.0, 0.85 * a.wave],
            dots,
            dot_r: 2.5 * scale,
            dot_gap: 5.0 * scale,
            dot_color: [1.0, 1.0, 1.0, 0.9],
        };
        render(hwnd, &scene);
    });
}

fn pos_file() -> std::path::PathBuf {
    crate::config::config_dir().join("island.pos")
}

/// Saved "x y", clamped to the work area; None → default bottom-center.
fn load_pos(wa: &RECT, w: i32, h: i32) -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(pos_file()).ok()?;
    let mut it = text.split_whitespace();
    let x: i32 = it.next()?.parse().ok()?;
    let y: i32 = it.next()?.parse().ok()?;
    Some((x.clamp(wa.left, wa.right - w), y.clamp(wa.top, wa.bottom - h)))
}

fn save_pos(x: i32, y: i32) {
    let _ = std::fs::write(pos_file(), format!("{x} {y}"));
}

pub fn create() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FreeFlowIsland");
        let wc = WNDCLASSW {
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
        // Logical size is refined per-DPI by the first frame's UpdateLayeredWindow.
        let (x, y) = load_pos(&wa, FRAME_W, FRAME_H).unwrap_or_else(|| {
            (wa.left + (wa.right - wa.left) / 2 - FRAME_W / 2, wa.bottom - FRAME_H - 4)
        });

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            x,
            y,
            FRAME_W,
            FRAME_H,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();

        let _ = SetTimer(hwnd, 1, TIMER_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        frame(hwnd); // first paint so the bar appears immediately
    }
}

// ── drag ────────────────────────────────────────────────────────────────────
fn drag_begin(hwnd: HWND) {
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
fn drag_to(hwnd: HWND) {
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
fn drag_end(hwnd: HWND) {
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
        WM_DPICHANGED => {
            frame(hwnd);
            LRESULT(0)
        }
        WM_TIMER => {
            let t = TICK.fetch_add(1, Ordering::Relaxed) + 1;
            if STATE.load(Ordering::Relaxed) == ERROR
                && t.wrapping_sub(ERROR_AT.load(Ordering::Relaxed)) > ERROR_TICKS
            {
                STATE.store(READY, Ordering::Relaxed);
            }
            frame(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
