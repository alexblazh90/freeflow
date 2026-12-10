// Always-on-top indicator, ported 1:1 from Wispr Flow's "Flow Status
// Indicator" (values extracted from their app bundle — see
// assets/DESIGN-NOTES.md). Bottom-dock geometry:
//   resting    40×8   translucent bar, always on screen
//   ready       50×30  black capsule + mic icon (shown while hovered; click = start)
//   recording   73×30  black capsule + 10-bar live waveform (hold)
//   toggle     103×30  capsule + ✕ / waveform / stop buttons (toggle recording)
//   processing  98×30  capsule + shimmering "Распознаю" label
//   error       91×30  capsule, red 1.5px border, "Ошибка" (~2s → resting)
// States morph into each other on Wispr's 0.1s curve; content fades in 200ms.
// Rendered by island_render into a layered window (per-pixel alpha: transparent
// margins are click-through). Draggable; position remembered between launches.
use core::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromRect, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetCursorPos, GetForegroundWindow, GetWindowRect, LoadCursorW,
    RegisterClassW,
    SetTimer, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_TOPMOST, IDC_ARROW,
    SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_DPICHANGED, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

// WM_MOUSELEAVE lives in UI::Controls (needs an extra crate feature); the value
// is stable, so define it locally to avoid pulling that feature in.
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::island_render::{register_font, render, Button, Icon, Label, Scene};

pub const READY: u8 = 0;
pub const HOLD: u8 = 1;
pub const TOGGLE: u8 = 2;
pub const PROCESSING: u8 = 3;
pub const ERROR: u8 = 4;
pub const PAUSED: u8 = 5;

static STATE: AtomicU8 = AtomicU8::new(READY);
static TICK: AtomicU32 = AtomicU32::new(0);
static ERROR_AT: AtomicU32 = AtomicU32::new(0);
static HOVER: AtomicBool = AtomicBool::new(false);
// Monitor the island currently follows (HMONITOR as isize; 0 = unknown).
static LAST_MON: AtomicIsize = AtomicIsize::new(0);

// Mouse gesture state: distinguish a click (start/stop/cancel) from a drag.
static MOUSE_DOWN: AtomicBool = AtomicBool::new(false);
static DRAGGING: AtomicBool = AtomicBool::new(false);
static DOWN_X: AtomicI32 = AtomicI32::new(0);
static DOWN_Y: AtomicI32 = AtomicI32::new(0);
static DRAG_DX: AtomicI32 = AtomicI32::new(0);
static DRAG_DY: AtomicI32 = AtomicI32::new(0);

const FRAME_W: i32 = 120;
const FRAME_H: i32 = 44;
const TIMER_MS: u32 = 16;
const ERROR_TICKS: u32 = 2000 / TIMER_MS;
const DRAG_SLOP: i32 = 4; // px of movement before a press becomes a drag
const REASSERT_TICKS: u32 = 30; // ~480ms — re-clamp + re-topmost cadence
const FOLLOW_TICKS: u32 = 8; // ~130ms — how fast the island notices a screen switch

/// True when nothing is being recorded or transcribed right now.
pub fn is_idle() -> bool {
    matches!(STATE.load(Ordering::Relaxed), READY | ERROR)
}

pub fn set_state(s: u8) {
    if s == ERROR {
        ERROR_AT.store(TICK.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    STATE.store(s, Ordering::Relaxed);
}

/// Effective display state: pause wins; a hover over the idle bar shows READY.
fn display_state() -> u8 {
    if crate::hotkey::is_paused() {
        return PAUSED;
    }
    STATE.load(Ordering::Relaxed)
}

fn is_ready_hover() -> bool {
    display_state() == READY && HOVER.load(Ordering::Relaxed)
}

// ── per-state target geometry (logical px) + colors ─────────────────────────
struct Target {
    w: f32,
    h: f32,
    r: f32,
    bg: [f32; 4],
    border: [f32; 4],
    border_w: f32,
}

const PILL_BG: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const PILL_BORDER: [f32; 4] = [0.702, 0.698, 0.678, 0.55]; // neutral-700 @ 55%
const ERROR_BORDER: [f32; 4] = [0.973, 0.443, 0.443, 0.9]; // destructive-400
const BAR: f32 = 40.0;

fn target(state: u8, ready_hover: bool) -> Target {
    let pill = |w: f32| Target { w, h: 30.0, r: 15.0, bg: PILL_BG, border: PILL_BORDER, border_w: 1.0 };
    match state {
        _ if ready_hover => pill(50.0),
        HOLD => pill(73.0),
        TOGGLE => pill(103.0),
        PROCESSING => pill(98.0),
        ERROR => Target { w: 91.0, border: ERROR_BORDER, border_w: 1.5, ..pill(91.0) },
        PAUSED => Target { w: BAR, h: 8.0, r: 6.0, bg: [0.0, 0.0, 0.0, 0.35], border: [1.0, 1.0, 1.0, 0.35], border_w: 1.0 },
        _ => Target { w: BAR, h: 8.0, r: 6.0, bg: [0.0, 0.0, 0.0, 0.5], border: [1.0, 1.0, 1.0, 0.5], border_w: 1.0 },
    }
}

// ── cached shimmer-label bitmaps (rasterized once per text+dpi) ─────────────
struct CachedLabel {
    w: i32,
    h: i32,
    mask: std::rc::Rc<Vec<f32>>,
}

// ── animation state (UI thread only) ────────────────────────────────────────
struct Anim {
    w: f32,
    h: f32,
    r: f32,
    bg: [f32; 4],
    border: [f32; 4],
    border_w: f32,
    level: f32,
    content: f32, // 0..1 fade of the inner content
    t: f32,
    prev_disp: u8, // last display state, to reset content fade on change
    labels: std::collections::HashMap<(String, i32), CachedLabel>,
}

thread_local! {
    static ANIM: std::cell::RefCell<Anim> = std::cell::RefCell::new(Anim {
        w: BAR, h: 8.0, r: 6.0,
        bg: [0.0, 0.0, 0.0, 0.5], border: [1.0, 1.0, 1.0, 0.5], border_w: 1.0,
        level: 0.0, content: 0.0, t: 0.0, prev_disp: 255,
        labels: std::collections::HashMap::new(),
    });
}

#[inline]
fn approach(v: &mut f32, target: f32, k: f32) {
    *v += (target - *v) * k;
}

fn wave_keyframe(t: f32) -> f32 {
    const K: [(f32, f32); 6] =
        [(0.0, 1.0), (0.2, 1.2), (0.4, 1.5), (0.8, 1.1), (0.9, 1.3), (1.0, 1.0)];
    let t = t.rem_euclid(1.0);
    for i in 0..K.len() - 1 {
        let (t0, v0) = K[i];
        let (t1, v1) = K[i + 1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0)).clamp(0.0, 1.0);
            let e = f * f * (3.0 - 2.0 * f);
            return v0 + (v1 - v0) * e;
        }
    }
    1.0
}

fn frame(hwnd: HWND) {
    let st = display_state();
    let ready_hover = is_ready_hover();
    let disp_key = if ready_hover { 200 } else { st };
    let tgt = target(st, ready_hover);
    let scale = unsafe { (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0) };

    ANIM.with(|a| {
        let a = &mut *a.borrow_mut();
        a.t += TIMER_MS as f32 / 1000.0;
        if a.prev_disp != disp_key {
            a.content = 0.0; // fade inner content back in on state change
            a.prev_disp = disp_key;
        }
        let k = 0.45;
        approach(&mut a.w, tgt.w, k);
        approach(&mut a.h, tgt.h, k);
        approach(&mut a.r, tgt.r, k);
        approach(&mut a.border_w, tgt.border_w, k);
        for i in 0..4 {
            approach(&mut a.bg[i], tgt.bg[i], k);
            approach(&mut a.border[i], tgt.border[i], k);
        }
        // content fade ~200ms (0.08/frame ≈ full in ~200ms at 60fps)
        approach(&mut a.content, 1.0, 0.12);

        let recording = st == HOLD || st == TOGGLE;
        let lvl = if recording { crate::audio::current_level() } else { 0.0 };
        let lk = if lvl > a.level { 0.55 } else { 0.22 };
        approach(&mut a.level, lvl, lk);

        let cx = FRAME_W as f32 / 2.0 * scale;
        let cy = FRAME_H as f32 / 2.0 * scale;

        // ── waveform ──
        let mut bars = [0.0f32; 10];
        let bars_cx = cx;
        let mut buttons = Vec::new();
        if recording {
            // toggle mode makes room for ✕ (left) and stop (right); the wave
            // sits centered between them.
            if st == TOGGLE {
                // symmetric inside the 103px capsule; must match handle_click
                let cancel_cx = cx - 36.5 * scale;
                let stop_cx = cx + 36.5 * scale;
                // Wispr look: gray circle with a dark ✕, red circle with a dark
                // stop square.
                buttons.push(Button {
                    cx: cancel_cx,
                    cy,
                    r: 9.0 * scale,
                    bg: [0.62, 0.61, 0.59, a.content],
                    icon: Icon::Cross,
                    icon_color: [0.08, 0.08, 0.08, a.content],
                });
                buttons.push(Button {
                    cx: stop_cx,
                    cy,
                    r: 9.5 * scale,
                    bg: [0.937, 0.298, 0.235, a.content], // #ef4c3c
                    icon: Icon::Stop,
                    icon_color: [0.06, 0.06, 0.06, a.content],
                });
            }
            // Baseline 2.5 keeps the idle wave visibly animated (1.0 collapsed
            // the bars into a dotted line between words); voice adds on top.
            let audio = {
                let v = (a.level * 3.0).min(1.0);
                2.5 + v.powf(0.6) * 6.5
            };
            for (c, b) in bars.iter_mut().enumerate() {
                let m = (4.5 - c as f32).abs();
                let hs = (1.0 - m * m / 48.0).max(0.0);
                let delay = if c < 5 { 0.1 * c as f32 } else { 0.1 * (c as f32 - 10.0) };
                let kf = wave_keyframe(a.t - delay);
                let hgt = 2.0 * audio * hs * kf * a.content;
                *b = (hgt * scale).min((a.h - 8.0).max(0.0) * scale);
            }
        }
        // bar fill: dim when quiet, bright white on voice
        let voice = (a.level * 4.0).min(1.0);
        let bar_alpha = (0.6 + 0.4 * voice) * a.content;

        // ── mic icon (ready) ──
        let mic = if ready_hover { Some((cx, cy, scale)) } else { None };

        // ── shimmer label (processing / error) ──
        let label = match st {
            PROCESSING => Some(("Распознаю", [0.435, 0.435, 0.463f32], [1.0, 1.0, 1.0f32])),
            ERROR => Some(("Ошибка", [0.973, 0.443, 0.443f32], [0.973, 0.443, 0.443f32])),
            _ => None,
        }
        .map(|(text, base, bright)| {
            let px_h = (13.0 * scale) as i32;
            let key = (text.to_string(), px_h);
            let cl = a.labels.entry(key).or_insert_with(|| {
                // Segoe UI: Figtree ships no Cyrillic (renders as tofu); for a
                // tiny status word the system UI font is imperceptibly different.
                let (w, h, mask) = crate::island_render::rasterize_text(text, px_h, "Segoe UI");
                CachedLabel { w, h, mask: std::rc::Rc::new(mask) }
            });
            // processing shimmer sweeps left→right over ~1.6s; error is static.
            let shimmer = if st == PROCESSING { (a.t / 1.6).rem_euclid(1.0) * 1.4 - 0.2 } else { -1.0 };
            Label {
                w: cl.w,
                h: cl.h,
                mask: cl.mask.clone(),
                cx,
                cy,
                alpha: a.content,
                shimmer,
                base,
                bright,
            }
        });

        let scene = Scene {
            buf_w: (FRAME_W as f32 * scale) as i32,
            buf_h: (FRAME_H as f32 * scale) as i32,
            w: a.w * scale,
            h: a.h * scale,
            r: a.r * scale,
            bg: a.bg,
            border: a.border,
            border_w: a.border_w * scale,
            bars,
            bars_cx,
            bar_w: 2.0 * scale,
            bar_gap: 2.0 * scale,
            bar_color: [1.0, 1.0, 1.0, bar_alpha],
            mic,
            buttons,
            label,
        };
        render(hwnd, &scene);
    });
}

fn pos_file() -> std::path::PathBuf {
    crate::config::config_dir().join("island.pos")
}

/// Full bounds of the monitor nearest to `rc` — NOT just the primary one, so a
/// position on a second monitor (including negative coords) survives clamping.
/// Deliberately rcMonitor and not rcWork: the island is topmost and may dock
/// over the taskbar (Wispr's pill lives at the very bottom edge) — clamping to
/// the work area kept yanking it back up whenever the user dropped it there.
fn monitor_bounds_near(rc: &RECT) -> RECT {
    unsafe {
        let mon = MonitorFromRect(rc, MONITOR_DEFAULTTONEAREST);
        let mut mi =
            MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return mi.rcMonitor;
        }
    }
    let mut wa = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    wa
}

/// Bottom-centre of a monitor: centred horizontally, frame resting on the very
/// bottom edge (the pill sits over the taskbar, like Wispr Flow).
fn bottom_center(mon: &RECT, w: i32, h: i32) -> (i32, i32) {
    (mon.left + (mon.right - mon.left - w) / 2, mon.bottom - h)
}

/// The island jumps only when the active screen really changed (and we already
/// knew where it was), so a dragged position is kept while you stay on a screen.
fn monitor_switch(last: isize, current: isize) -> bool {
    last != 0 && last != current
}

/// Monitor of the focused window; falls back to the mouse cursor's monitor.
fn active_monitor() -> HMONITOR {
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.0.is_null() {
            let m = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            if !m.0.is_null() {
                return m;
            }
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
    }
}

/// Move the island to the bottom-centre of whichever screen is active now.
fn follow_active_monitor(hwnd: HWND) {
    let mon = active_monitor();
    let id = mon.0 as isize;
    if id == 0 {
        return;
    }
    let last = LAST_MON.swap(id, Ordering::Relaxed);
    if !monitor_switch(last, id) {
        return;
    }
    unsafe {
        let mut mi =
            MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        let (x, y) = bottom_center(&mi.rcMonitor, rc.right - rc.left, rc.bottom - rc.top);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

fn load_pos(w: i32, h: i32) -> Option<(i32, i32)> {
    let text = std::fs::read_to_string(pos_file()).ok()?;
    let mut it = text.split_whitespace();
    let x: i32 = it.next()?.parse().ok()?;
    let y: i32 = it.next()?.parse().ok()?;
    let rc = RECT { left: x, top: y, right: x + w, bottom: y + h };
    let wa = monitor_bounds_near(&rc);
    Some((
        x.clamp(wa.left, (wa.right - w).max(wa.left)),
        y.clamp(wa.top, (wa.bottom - h).max(wa.top)),
    ))
}

fn save_pos(x: i32, y: i32) {
    let _ = std::fs::write(pos_file(), format!("{x} {y}"));
}

/// Re-clamp inside the current work area and re-assert HWND_TOPMOST. The
/// taskbar can finish claiming its screen space a couple of seconds after
/// login/launch — a window positioned before that (from a stale saved
/// position or a work area that didn't yet exclude the taskbar) ends up
/// overlapped and stuck below it in z-order, since WS_EX_TOPMOST is only
/// asserted once at creation.
fn reassert_topmost(hwnd: HWND) {
    unsafe {
        let mut rc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rc);
        // Clamp within the monitor the island is actually on (multi-monitor:
        // clamping to the primary work area would yank it off a second screen).
        let wa = monitor_bounds_near(&rc);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let x = rc.left.clamp(wa.left, (wa.right - w).max(wa.left));
        let y = rc.top.clamp(wa.top, (wa.bottom - h).max(wa.top));
        if x != rc.left || y != rc.top {
            save_pos(x, y);
        }
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

pub fn create() {
    // "Show Flow Bar at all times" off → don't create the window at all.
    if !crate::config::load().show_island {
        return;
    }
    register_font(&crate::config::assets_dir().join("fonts").join("Figtree-VariableFont_wght.ttf"));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FreeFlowIsland");
        let wc = WNDCLASSW {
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
        let (x, y) = load_pos(FRAME_W, FRAME_H).unwrap_or_else(|| {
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

        LAST_MON.store(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0 as isize, Ordering::Relaxed);
        let _ = SetTimer(hwnd, 1, TIMER_MS, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        frame(hwnd);
    }
}

// ── mouse ───────────────────────────────────────────────────────────────────
fn client_xy(lp: LPARAM) -> (i32, i32) {
    let x = (lp.0 & 0xFFFF) as i16 as i32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

/// Handle a real (non-drag) click at logical center-relative coords.
fn handle_click(lx: f32, ly: f32) {
    let st = display_state();
    if is_ready_hover() {
        crate::hotkey::island_start();
        return;
    }
    if st == TOGGLE {
        // ✕ at -36.5, stop at +36.5 (logical), r≈9-10
        if (lx + 36.5).hypot(ly) <= 11.0 {
            crate::hotkey::island_cancel();
        } else if (lx - 36.5).hypot(ly) <= 11.0 {
            crate::hotkey::island_stop();
        }
    }
}

fn track_leave(hwnd: HWND) {
    let mut tme = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut tme);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            if !HOVER.swap(true, Ordering::Relaxed) {
                track_leave(hwnd);
            }
            if MOUSE_DOWN.load(Ordering::Relaxed) && !DRAGGING.load(Ordering::Relaxed) {
                let (x, y) = client_xy(lp);
                if (x - DOWN_X.load(Ordering::Relaxed)).abs() > DRAG_SLOP
                    || (y - DOWN_Y.load(Ordering::Relaxed)).abs() > DRAG_SLOP
                {
                    // promote to drag: anchor offset from window origin
                    let mut rc = RECT::default();
                    let _ = GetWindowRect(hwnd, &mut rc);
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    DRAG_DX.store(pt.x - rc.left, Ordering::Relaxed);
                    DRAG_DY.store(pt.y - rc.top, Ordering::Relaxed);
                    DRAGGING.store(true, Ordering::Relaxed);
                }
            }
            if DRAGGING.load(Ordering::Relaxed) {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let x = pt.x - DRAG_DX.load(Ordering::Relaxed);
                let y = pt.y - DRAG_DY.load(Ordering::Relaxed);
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            HOVER.store(false, Ordering::Relaxed);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = client_xy(lp);
            DOWN_X.store(x, Ordering::Relaxed);
            DOWN_Y.store(y, Ordering::Relaxed);
            MOUSE_DOWN.store(true, Ordering::Relaxed);
            DRAGGING.store(false, Ordering::Relaxed);
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            MOUSE_DOWN.store(false, Ordering::Relaxed);
            if DRAGGING.swap(false, Ordering::Relaxed) {
                let mut rc = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rc);
                save_pos(rc.left, rc.top);
            } else {
                // a click: convert client px → logical center-relative
                let (x, y) = client_xy(lp);
                let scale = (GetDpiForWindow(hwnd) as f32 / 96.0).max(1.0);
                let lx = x as f32 / scale - FRAME_W as f32 / 2.0;
                let ly = y as f32 / scale - FRAME_H as f32 / 2.0;
                handle_click(lx, ly);
            }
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
            if t % FOLLOW_TICKS == 0 && !DRAGGING.load(Ordering::Relaxed) {
                follow_active_monitor(hwnd);
            }
            if t % REASSERT_TICKS == 0 && !DRAGGING.load(Ordering::Relaxed) {
                reassert_topmost(hwnd);
            }
            frame(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn bottom_center_primary_monitor() {
        assert_eq!(bottom_center(&rect(0, 0, 1920, 1080), 120, 44), (900, 1036));
    }

    #[test]
    fn bottom_center_monitor_left_of_primary_has_negative_coords() {
        assert_eq!(bottom_center(&rect(-1920, 0, 0, 1080), 120, 44), (-1020, 1036));
    }

    #[test]
    fn bottom_center_monitor_above_primary() {
        assert_eq!(bottom_center(&rect(0, -1080, 1920, 0), 120, 44), (900, -44));
    }

    #[test]
    fn monitor_switch_only_on_real_change() {
        assert!(!monitor_switch(0, 5)); // first sighting: just remember it
        assert!(!monitor_switch(5, 5)); // same screen: keep dragged position
        assert!(monitor_switch(5, 7)); // switched screen: jump
    }
}
