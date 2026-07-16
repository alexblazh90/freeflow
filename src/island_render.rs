// Software renderer for the island. Rasterizes the Wispr-style bar/pill
// (rounded rect + waveform + mic icon + toggle buttons + shimmer label) with
// anti-aliased edges into a premultiplied ARGB buffer and presents it via
// UpdateLayeredWindow, giving the window true per-pixel transparency over the
// desktop — zero-alpha pixels are click-through, visible pixels take the mouse.
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::{
    AddFontResourceExW, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC,
    DeleteObject, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TextOutW, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, DEFAULT_CHARSET,
    DIB_RGB_COLORS, FF_DONTCARE, FR_PRIVATE, FW_MEDIUM, LOGFONTW, TRANSPARENT,
};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

/// Register a private font from a .ttf path so CreateFontIndirectW can find it
/// by face name (Figtree). No-op-safe if the file is missing.
pub fn register_font(path: &std::path::Path) {
    let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        AddFontResourceExW(PCWSTR(wide.as_ptr()), FR_PRIVATE, None);
    }
}

/// Rasterize `text` to an anti-aliased alpha mask (white glyphs on nothing),
/// `px_h` = cap height in physical px. Returns (w, h, alpha[w*h]).
pub fn rasterize_text(text: &str, px_h: i32, face: &str) -> (i32, i32, Vec<f32>) {
    let utf16: Vec<u16> = text.encode_utf16().collect();
    if utf16.is_empty() {
        return (0, 0, Vec::new());
    }
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let mut lf = LOGFONTW {
            lfHeight: -px_h,
            lfWeight: FW_MEDIUM.0 as i32,
            lfCharSet: DEFAULT_CHARSET,
            lfQuality: CLEARTYPE_QUALITY,
            lfPitchAndFamily: FF_DONTCARE.0,
            ..Default::default()
        };
        for (i, c) in face.encode_utf16().take(31).enumerate() {
            lf.lfFaceName[i] = c;
        }
        let font = CreateFontIndirectW(&lf);
        let old_font = SelectObject(mem, font);

        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(mem, &utf16, &mut sz);
        let w = (sz.cx + 4).max(1);
        let h = (sz.cy + 2).max(1);

        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, None, 0);
        let mask = if let Ok(dib) = dib {
            let old_bmp = SelectObject(mem, dib);
            // buffer starts zeroed (black); draw white text, no bg
            SetBkMode(mem, TRANSPARENT);
            let _ = SetTextColor(mem, windows::Win32::Foundation::COLORREF(0x00FF_FFFF));
            let _ = TextOutW(mem, 2, 1, &utf16);
            let src = std::slice::from_raw_parts(bits as *const u32, (w * h) as usize);
            let m: Vec<f32> = src
                .iter()
                .map(|&p| {
                    let r = (p >> 16) & 0xFF;
                    let g = (p >> 8) & 0xFF;
                    let b = p & 0xFF;
                    (r.max(g).max(b)) as f32 / 255.0
                })
                .collect();
            SelectObject(mem, old_bmp);
            let _ = DeleteObject(dib);
            m
        } else {
            vec![0.0; (w * h) as usize]
        };

        SelectObject(mem, old_font);
        let _ = DeleteObject(font);
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        (w, h, mask)
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Cross,
    Stop,
}

pub struct Button {
    pub cx: f32,
    pub cy: f32,
    pub r: f32,
    pub bg: [f32; 4],
    pub icon: Icon,
    pub icon_color: [f32; 4],
}

/// A pre-rasterized text alpha mask, drawn centered with a horizontal shimmer.
pub struct Label {
    pub w: i32,
    pub h: i32,
    pub mask: std::rc::Rc<Vec<f32>>, // alpha 0..1, row-major w*h
    pub cx: f32,
    pub cy: f32,
    pub alpha: f32,       // fade
    pub shimmer: f32,     // 0..1 position of the bright band (None-effect if base==bright)
    pub base: [f32; 3],   // dim text color
    pub bright: [f32; 3], // shimmer highlight color
}

/// Everything needed to draw one frame, in physical pixels.
pub struct Scene {
    pub buf_w: i32,
    pub buf_h: i32,
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub bg: [f32; 4],
    pub border: [f32; 4],
    pub border_w: f32,
    pub bars: [f32; 10],   // heights (0 = not drawn)
    pub bars_cx: f32,      // waveform row center-x (px)
    pub bar_w: f32,
    pub bar_gap: f32,
    pub bar_color: [f32; 4],
    pub mic: Option<(f32, f32, f32)>, // (cx, cy, scale) — ready state
    pub buttons: Vec<Button>,
    pub label: Option<Label>,
}

#[inline]
fn over(dst: [f32; 4], src: [f32; 4], cov: f32) -> [f32; 4] {
    let sa = src[3] * cov;
    if sa <= 0.0 {
        return dst;
    }
    let da = dst[3];
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return [0.0; 4];
    }
    let mut out = [0.0f32; 4];
    for i in 0..3 {
        out[i] = (src[i] * sa + dst[i] * da * (1.0 - sa)) / oa;
    }
    out[3] = oa;
    out
}

#[inline]
fn sd_round_rect(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Fill one anti-aliased rounded rect into the buffer.
fn fill_rrect(px: &mut [[f32; 4]], w: i32, h: i32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32, color: [f32; 4]) {
    let r = r.min(hw).min(hh).max(0.0);
    let x0 = ((cx - hw - 1.0).floor() as i32).max(0);
    let x1 = ((cx + hw + 1.0).ceil() as i32).min(w);
    let y0 = ((cy - hh - 1.0).floor() as i32).max(0);
    let y1 = ((cy + hh + 1.0).ceil() as i32).min(h);
    for yi in y0..y1 {
        for xi in x0..x1 {
            let d = sd_round_rect(xi as f32 + 0.5, yi as f32 + 0.5, cx, cy, hw, hh, r);
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (yi * w + xi) as usize;
                px[idx] = over(px[idx], color, cov);
            }
        }
    }
}

pub fn render(hwnd: HWND, s: &Scene) {
    let w = s.buf_w.max(1);
    let h = s.buf_h.max(1);
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let mut px = vec![[0.0f32; 4]; (w * h) as usize];

    // ── pill fill + border ──
    let hw = s.w / 2.0;
    let hh = s.h / 2.0;
    let r = s.r.min(hh).min(hw);
    for yi in 0..h {
        for xi in 0..w {
            let x = xi as f32 + 0.5;
            let y = yi as f32 + 0.5;
            let d = sd_round_rect(x, y, cx, cy, hw, hh, r);
            if d > 1.0 {
                continue;
            }
            let idx = (yi * w + xi) as usize;
            px[idx] = over(px[idx], s.bg, (0.5 - d).clamp(0.0, 1.0));
            let db = (d + s.border_w / 2.0).abs() - s.border_w / 2.0;
            px[idx] = over(px[idx], s.border, (0.5 - db).clamp(0.0, 1.0));
        }
    }

    // ── waveform bars ──
    let n = s.bars.len() as f32;
    let step = s.bar_w + s.bar_gap;
    let row_w = n * s.bar_w + (n - 1.0) * s.bar_gap;
    for (i, bh) in s.bars.iter().enumerate() {
        if *bh <= 0.0 {
            continue;
        }
        let bcx = s.bars_cx - row_w / 2.0 + s.bar_w / 2.0 + i as f32 * step;
        fill_rrect(&mut px, w, h, bcx, cy, s.bar_w / 2.0, bh / 2.0, (s.bar_w / 2.0).min(bh / 2.0).min(1.0), s.bar_color);
    }

    // ── mic icon (ready state) ──
    if let Some((mcx, mcy, sc)) = s.mic {
        draw_mic(&mut px, w, h, mcx, mcy, sc);
    }

    // ── toggle buttons ──
    for b in &s.buttons {
        // circle background
        let x0 = ((b.cx - b.r - 1.0).floor() as i32).max(0);
        let x1 = ((b.cx + b.r + 1.0).ceil() as i32).min(w);
        let y0 = ((b.cy - b.r - 1.0).floor() as i32).max(0);
        let y1 = ((b.cy + b.r + 1.0).ceil() as i32).min(h);
        for yi in y0..y1 {
            for xi in x0..x1 {
                let d = ((xi as f32 + 0.5 - b.cx).powi(2) + (yi as f32 + 0.5 - b.cy).powi(2)).sqrt() - b.r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let idx = (yi * w + xi) as usize;
                    px[idx] = over(px[idx], b.bg, cov);
                }
            }
        }
        match b.icon {
            Icon::Cross => {
                let a = b.r * 0.5;
                draw_seg(&mut px, w, h, b.cx - a, b.cy - a, b.cx + a, b.cy + a, b.r * 0.16, b.icon_color);
                draw_seg(&mut px, w, h, b.cx - a, b.cy + a, b.cx + a, b.cy - a, b.r * 0.16, b.icon_color);
            }
            Icon::Stop => {
                let q = b.r * 0.42;
                fill_rrect(&mut px, w, h, b.cx, b.cy, q, q, b.r * 0.12, b.icon_color);
            }
        }
    }

    // ── shimmer label ──
    if let Some(l) = &s.label {
        if l.alpha > 0.01 {
            let lx0 = (l.cx - l.w as f32 / 2.0).round() as i32;
            let ly0 = (l.cy - l.h as f32 / 2.0).round() as i32;
            for my in 0..l.h {
                let yi = ly0 + my;
                if yi < 0 || yi >= h {
                    continue;
                }
                for mx in 0..l.w {
                    let xi = lx0 + mx;
                    if xi < 0 || xi >= w {
                        continue;
                    }
                    let a = l.mask[(my * l.w + mx) as usize];
                    if a <= 0.0 {
                        continue;
                    }
                    // horizontal shimmer: bright band centered at shimmer position
                    let t = mx as f32 / l.w.max(1) as f32;
                    let d = (t - l.shimmer).abs();
                    let hi = (1.0 - d / 0.28).clamp(0.0, 1.0);
                    let mut c = [0.0f32; 4];
                    for k in 0..3 {
                        c[k] = l.base[k] + (l.bright[k] - l.base[k]) * hi;
                    }
                    c[3] = l.alpha;
                    let idx = (yi * w + xi) as usize;
                    px[idx] = over(px[idx], c, a);
                }
            }
        }
    }

    present(hwnd, w, h, &px);
}

/// A rounded thick line segment (for the ✕ icon).
fn draw_seg(px: &mut [[f32; 4]], w: i32, h: i32, x0: f32, y0: f32, x1: f32, y1: f32, hw: f32, color: [f32; 4]) {
    let minx = (x0.min(x1) - hw - 1.0).floor().max(0.0) as i32;
    let maxx = (x0.max(x1) + hw + 1.0).ceil().min(w as f32) as i32;
    let miny = (y0.min(y1) - hw - 1.0).floor().max(0.0) as i32;
    let maxy = (y0.max(y1) + hw + 1.0).ceil().min(h as f32) as i32;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len2 = (dx * dx + dy * dy).max(1e-4);
    for yi in miny..maxy {
        for xi in minx..maxx {
            let px_ = xi as f32 + 0.5;
            let py_ = yi as f32 + 0.5;
            let t = (((px_ - x0) * dx + (py_ - y0) * dy) / len2).clamp(0.0, 1.0);
            let projx = x0 + t * dx;
            let projy = y0 + t * dy;
            let d = ((px_ - projx).powi(2) + (py_ - projy).powi(2)).sqrt() - hw;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (yi * w + xi) as usize;
                px[idx] = over(px[idx], color, cov);
            }
        }
    }
}

/// A filled microphone glyph centered at (cx, cy), white, `s` = px scale.
fn draw_mic(px: &mut [[f32; 4]], w: i32, h: i32, cx: f32, cy: f32, s: f32) {
    let white = [1.0, 1.0, 1.0, 1.0];
    let by = cy - 2.0 * s; // body center a touch above
    // body capsule
    fill_rrect(px, w, h, cx, by, 2.5 * s, 4.5 * s, 2.5 * s, white);
    // cradle: lower half of a ring around the body
    let ring_r = 5.0 * s;
    let ring_t = 1.0 * s;
    let x0 = ((cx - ring_r - 1.0).floor() as i32).max(0);
    let x1 = ((cx + ring_r + 1.0).ceil() as i32).min(w);
    let y0 = (by.floor() as i32).max(0);
    let y1 = ((by + ring_r + 1.0).ceil() as i32).min(h);
    for yi in y0..y1 {
        for xi in x0..x1 {
            let dx = xi as f32 + 0.5 - cx;
            let dy = yi as f32 + 0.5 - by;
            if dy < 0.0 {
                continue;
            }
            let d = ((dx * dx + dy * dy).sqrt() - ring_r).abs() - ring_t;
            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov > 0.0 {
                let idx = (yi * w + xi) as usize;
                px[idx] = over(px[idx], white, cov);
            }
        }
    }
    // stem + base
    fill_rrect(px, w, h, cx, by + ring_r + 1.5 * s, 0.7 * s, 1.5 * s, 0.5 * s, white);
    fill_rrect(px, w, h, cx, by + ring_r + 3.0 * s, 3.0 * s, 0.7 * s, 0.5 * s, white);
}

fn present(hwnd: HWND, w: i32, h: i32, px: &[[f32; 4]]) {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            return;
        };
        let old = SelectObject(mem, dib);
        let out = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        for (dst, p) in out.iter_mut().zip(px.iter()) {
            let a = p[3].clamp(0.0, 1.0);
            let pr = (p[0] * a * 255.0 + 0.5) as u32;
            let pg = (p[1] * a * 255.0 + 0.5) as u32;
            let pb = (p[2] * a * 255.0 + 0.5) as u32;
            let pa = (a * 255.0 + 0.5) as u32;
            *dst = (pa << 24) | (pr << 16) | (pg << 8) | pb;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE { cx: w, cy: h };
        let src_pos = windows::Win32::Foundation::POINT { x: 0, y: 0 };
        let _ = UpdateLayeredWindow(
            hwnd,
            screen,
            None,
            Some(&size),
            mem,
            Some(&src_pos),
            windows::Win32::Foundation::COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
        SelectObject(mem, old);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
    }
}
