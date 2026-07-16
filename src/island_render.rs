// Software renderer for the island. Draws the Wispr-style bar/pill (rounded
// rect + waveform bars + processing dots) with anti-aliased edges into a
// premultiplied ARGB buffer and presents it through UpdateLayeredWindow, so
// the window has true per-pixel transparency over the desktop. Zero-alpha
// pixels are click-through, visible pixels take the drag.
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    UpdateLayeredWindow, ULW_ALPHA,
};
use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};

/// Everything needed to draw one frame, in physical pixels.
pub struct Scene {
    pub buf_w: i32,
    pub buf_h: i32,
    // pill (centered)
    pub w: f32,
    pub h: f32,
    pub r: f32,
    pub bg: [f32; 4],     // straight-alpha rgba, 0..1
    pub border: [f32; 4], // 1px border color
    pub border_w: f32,
    // waveform (centered row), height 0 = bar not drawn
    pub bars: [f32; 10],
    pub bar_w: f32,
    pub bar_gap: f32,
    pub bar_color: [f32; 4],
    // processing dots: (scale 0..1, alpha 0..1) each
    pub dots: [(f32, f32); 3],
    pub dot_r: f32,
    pub dot_gap: f32,
    pub dot_color: [f32; 4],
}

#[inline]
fn over(dst: [f32; 4], src: [f32; 4], cov: f32) -> [f32; 4] {
    // src over dst, src coverage-scaled; straight alpha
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

/// SDF of a rounded rectangle centered at (cx, cy).
#[inline]
fn sd_round_rect(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (x - cx).abs() - (hw - r);
    let qy = (y - cy).abs() - (hh - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

pub fn render(hwnd: HWND, s: &Scene) {
    let w = s.buf_w.max(1);
    let h = s.buf_h.max(1);
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let mut px = vec![[0.0f32; 4]; (w * h) as usize];

    // pill fill + border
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
            let cov_fill = (0.5 - d).clamp(0.0, 1.0);
            px[idx] = over(px[idx], s.bg, cov_fill);
            // border: band of border_w just inside the edge
            let db = (d + s.border_w / 2.0).abs() - s.border_w / 2.0;
            let cov_b = (0.5 - db).clamp(0.0, 1.0);
            px[idx] = over(px[idx], s.border, cov_b);
        }
    }

    // waveform bars (rects), centered row
    let n = s.bars.len() as f32;
    let step = s.bar_w + s.bar_gap;
    let row_w = n * s.bar_w + (n - 1.0) * s.bar_gap;
    for (i, bh) in s.bars.iter().enumerate() {
        if *bh <= 0.0 {
            continue;
        }
        let bcx = cx - row_w / 2.0 + s.bar_w / 2.0 + i as f32 * step;
        let bhw = s.bar_w / 2.0;
        let bhh = bh / 2.0;
        let x0 = ((bcx - bhw - 1.0).floor() as i32).max(0);
        let x1 = ((bcx + bhw + 1.0).ceil() as i32).min(w);
        let y0 = ((cy - bhh - 1.0).floor() as i32).max(0);
        let y1 = ((cy + bhh + 1.0).ceil() as i32).min(h);
        for yi in y0..y1 {
            for xi in x0..x1 {
                let x = xi as f32 + 0.5;
                let y = yi as f32 + 0.5;
                let d = sd_round_rect(x, y, bcx, cy, bhw, bhh, bhw.min(bhh).min(1.0));
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let idx = (yi * w + xi) as usize;
                    px[idx] = over(px[idx], s.bar_color, cov);
                }
            }
        }
    }

    // processing dots
    let dstep = s.dot_r * 2.0 + s.dot_gap;
    for (i, (scale, alpha)) in s.dots.iter().enumerate() {
        if *alpha <= 0.0 {
            continue;
        }
        let dcx = cx + (i as f32 - 1.0) * dstep;
        let rr = s.dot_r * scale;
        let x0 = ((dcx - rr - 1.0).floor() as i32).max(0);
        let x1 = ((dcx + rr + 1.0).ceil() as i32).min(w);
        let y0 = ((cy - rr - 1.0).floor() as i32).max(0);
        let y1 = ((cy + rr + 1.0).ceil() as i32).min(h);
        let mut c = s.dot_color;
        c[3] *= alpha;
        for yi in y0..y1 {
            for xi in x0..x1 {
                let x = xi as f32 + 0.5;
                let y = yi as f32 + 0.5;
                let d = ((x - dcx) * (x - dcx) + (y - cy) * (y - cy)).sqrt() - rr;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let idx = (yi * w + xi) as usize;
                    px[idx] = over(px[idx], c, cov);
                }
            }
        }
    }

    present(hwnd, w, h, &px);
}

/// Copy the float buffer into a premultiplied 32-bit DIB and hand it to
/// UpdateLayeredWindow (keeps current window position, sets size).
fn present(hwnd: HWND, w: i32, h: i32, px: &[[f32; 4]]) {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(screen);
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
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
