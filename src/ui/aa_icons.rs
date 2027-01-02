//! Zero-dependency analytical SDF anti-aliased UI renderer (`SetDIBitsToDevice`, top-down 32-bit DIB).
//! Produces razor-sharp, blur-free vector icons, rounded buttons, smooth slider tracks, and circular
//! knobs at any Windows DPI with zero extra crates and zero per-frame GDI handle allocations.

use std::cell::RefCell;
use windows::Win32::Graphics::Gdi::{
    SetDIBitsToDevice, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC,
};

thread_local! {
    static AA_BUF: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

#[inline]
pub fn colorref_to_rgb(c: u32) -> (u8, u8, u8) {
    ((c & 0xFF) as u8, ((c >> 8) & 0xFF) as u8, ((c >> 16) & 0xFF) as u8)
}

#[inline]
fn pack_rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
}

#[inline]
fn blend_px(dst: u32, fg: (u8, u8, u8), alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.002 {
        return dst;
    }
    if a >= 0.998 {
        return pack_rgb(fg.0, fg.1, fg.2);
    }
    let dr = ((dst >> 16) & 0xFF) as f32;
    let dg = ((dst >> 8) & 0xFF) as f32;
    let db = (dst & 0xFF) as f32;
    let inv = 1.0 - a;
    let r = (dr * inv + fg.0 as f32 * a).round() as u8;
    let g = (dg * inv + fg.1 as f32 * a).round() as u8;
    let b = (db * inv + fg.2 as f32 * a).round() as u8;
    pack_rgb(r, g, b)
}

#[inline]
pub fn coverage(dist: f32) -> f32 {
    (0.5 - dist).clamp(0.0, 1.0)
}

#[inline]
pub fn sd_circle(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

#[inline]
pub fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let rr = r.min(hw).min(hh).max(0.0);
    let qx = (px - cx).abs() - (hw - rr);
    let qy = (py - cy).abs() - (hh - rr);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rr
}

#[inline]
pub fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 1e-8 {
        ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

/// Exact signed distance to a triangle (negative inside, positive outside).
#[inline]
pub fn sd_triangle(
    px: f32,
    py: f32,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
) -> f32 {
    let e0 = (p1.0 - p0.0, p1.1 - p0.1);
    let e1 = (p2.0 - p1.0, p2.1 - p1.1);
    let e2 = (p0.0 - p2.0, p0.1 - p2.1);
    let v0 = (px - p0.0, py - p0.1);
    let v1 = (px - p1.0, py - p1.1);
    let v2 = (px - p2.0, py - p2.1);

    let proj = |v: (f32, f32), e: (f32, f32)| -> (f32, f32) {
        let d = (e.0 * e.0 + e.1 * e.1).max(1e-8);
        let t = ((v.0 * e.0 + v.1 * e.1) / d).clamp(0.0, 1.0);
        (v.0 - e.0 * t, v.1 - e.1 * t)
    };
    let pq0 = proj(v0, e0);
    let pq1 = proj(v1, e1);
    let pq2 = proj(v2, e2);

    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let d0 = (pq0.0 * pq0.0 + pq0.1 * pq0.1, s * (v0.0 * e0.1 - v0.1 * e0.0));
    let d1 = (pq1.0 * pq1.0 + pq1.1 * pq1.1, s * (v1.0 * e1.1 - v1.1 * e1.0));
    let d2 = (pq2.0 * pq2.0 + pq2.1 * pq2.1, s * (v2.0 * e2.1 - v2.1 * e2.0));

    let min_d2 = d0.0.min(d1.0).min(d2.0);
    let min_sign = d0.1.min(d1.1).min(d2.1);
    -min_d2.sqrt() * min_sign.signum()
}

pub struct Canvas<'a> {
    buf: &'a mut [u32],
    w: usize,
    h: usize,
}

impl<'a> Canvas<'a> {
    pub fn clear(&mut self, colorref: u32) {
        let (r, g, b) = colorref_to_rgb(colorref);
        self.buf.fill(pack_rgb(r, g, b));
    }

    pub fn blend_sdf(&mut self, colorref: u32, mut dist_fn: impl FnMut(f32, f32) -> f32) {
        let fg = colorref_to_rgb(colorref);
        let w = self.w;
        let h = self.h;
        for y in 0..h {
            let py = y as f32 + 0.5;
            let row = y * w;
            for x in 0..w {
                let px = x as f32 + 0.5;
                let a = coverage(dist_fn(px, py));
                if a > 0.002 {
                    self.buf[row + x] = blend_px(self.buf[row + x], fg, a);
                }
            }
        }
    }

    pub fn round_rect_filled_bordered(
        &mut self,
        cx: f32,
        cy: f32,
        hw: f32,
        hh: f32,
        r: f32,
        border_w: f32,
        fill_clr: u32,
        border_clr: u32,
    ) {
        let fg_fill = colorref_to_rgb(fill_clr);
        let fg_bdr = colorref_to_rgb(border_clr);
        let w = self.w;
        let h = self.h;
        for y in 0..h {
            let py = y as f32 + 0.5;
            let row = y * w;
            for x in 0..w {
                let px = x as f32 + 0.5;
                let d_out = sd_round_box(px, py, cx, cy, hw, hh, r);
                let a_out = coverage(d_out);
                if a_out > 0.002 {
                    let mut p = blend_px(self.buf[row + x], fg_bdr, a_out);
                    let a_in = coverage(d_out + border_w);
                    if a_in > 0.002 {
                        p = blend_px(p, fg_fill, a_in);
                    }
                    self.buf[row + x] = p;
                }
            }
        }
    }

    pub fn circle_filled(&mut self, cx: f32, cy: f32, r: f32, clr: u32) {
        self.blend_sdf(clr, |x, y| sd_circle(x, y, cx, cy, r));
    }

    pub fn round_box_filled(&mut self, cx: f32, cy: f32, hw: f32, hh: f32, r: f32, clr: u32) {
        self.blend_sdf(clr, |x, y| sd_round_box(x, y, cx, cy, hw, hh, r));
    }
}

/// Renders into the reusable thread-local 32-bit DIB and blits directly to `hdc` at `(x, y)`.
pub unsafe fn render_to_dc(
    hdc: HDC,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    draw: impl FnOnce(&mut Canvas<'_>),
) {
    if w <= 0 || h <= 0 {
        return;
    }
    let need = (w as usize).saturating_mul(h as usize);
    AA_BUF.with(|cell| {
        let mut vec = cell.borrow_mut();
        if vec.len() < need {
            vec.resize(need, 0);
        }
        {
            let mut canvas = Canvas {
                buf: &mut vec[..need],
                w: w as usize,
                h: h as usize,
            };
            draw(&mut canvas);
        }
        let bmi = BITMAPINFO {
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
        let _ = SetDIBitsToDevice(
            hdc,
            x,
            y,
            w as u32,
            h as u32,
            0,
            0,
            0,
            h as u32,
            vec.as_ptr() as *const _,
            &bmi,
            DIB_RGB_COLORS,
        );
    });
}
