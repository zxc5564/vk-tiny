//! Dark theme palette, crisp GDI vector icons, custom dark resizable header, splitters, and sliders.

use super::{
    get_text, relayout_now, to_wide, APP, ID_BTN_ACCOUNT, ID_BTN_CLEAR_QUEUE_SEARCH,
    ID_BTN_CLEAR_SEARCH, ID_BTN_LIB_ACTION, ID_BTN_NEXT, ID_BTN_PLAY_PAUSE, ID_BTN_PREV,
    ID_BTN_REPEAT, ID_BTN_SHUFFLE, ID_BTN_SHUFFLE_ALL, INTERACT, THEME,
};
use crate::config;
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush, DeleteDC,
    DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect, InvalidateRect, LineTo, MoveToEx,
    Polygon, RoundRect, ScreenToClient, SelectObject, SetBkMode, SetTextColor, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, HBITMAP,
    PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DefWindowProcW, GetClientRect, GetCursorPos, LoadCursorW, SetCursor, HICON,
    ICONINFO, IDC_ARROW, IDC_SIZEWE, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_PAINT, WM_SETCURSOR,
};

const WM_CAPTURECHANGED: u32 = 0x0215;

// Cohesive obsidian dark theme palette (Windows COLORREF = 0x00BBGGRR)
pub const CLR_BG: u32 = 0x00110E0D;         // #0D0E11 deep obsidian canvas
pub const CLR_PANEL: u32 = 0x00110E0D;      // #0D0E11 seamless canvas matching window bg (zero gray slab!)
pub const CLR_HDR_BG: u32 = 0x00161311;     // #111316 subtle header strip
pub const CLR_EDIT_BG: u32 = 0x001C1815;    // #15181C recessed search pill
pub const CLR_BTN_BG: u32 = 0x00221D19;     // #191D22 refined slate button
pub const CLR_BTN_PRESS: u32 = 0x002E2722;  // #22272E
pub const CLR_BTN_ACTIVE: u32 = 0x00B85A18; // #185AB8 fallback VK blue active button
pub const CLR_BTN_BORDER: u32 = 0x00332B25; // #252B33 subtle hairline border
pub const CLR_TEXT: u32 = 0x00F4EFEA;       // #EAEFF4 crisp soft white
pub const CLR_MUTED: u32 = 0x008E8178;      // #78818E calm slate muted text
pub const CLR_ACCENT: u32 = 0x00FF8B2E;     // #2E8BFF fallback VK blue accent
pub const CLR_ACCENT_ROW: u32 = 0x00332419; // #192433 subtle row tint
pub const CLR_ACCENT_TXT: u32 = 0x00FFB36B; // #6BB3FF bright pastel accent text
pub const CLR_MANUAL_Q_TXT: u32 = 0x00F0C27B;
pub const CLR_TRACK_BG: u32 = 0x002A231E;   // #1E232A sleek slider track
pub const CLR_DIVIDER: u32 = 0x0026201C;    // #1C2026 soft hairline divider

#[derive(Clone, Copy)]
pub struct AccentPalette {
    pub accent: u32,
    pub btn_active: u32,
    pub accent_row: u32,
    pub accent_txt: u32,
}

impl Default for AccentPalette {
    fn default() -> Self {
        Self {
            accent: CLR_ACCENT,
            btn_active: CLR_BTN_ACTIVE,
            accent_row: CLR_ACCENT_ROW,
            accent_txt: CLR_ACCENT_TXT,
        }
    }
}

/// Reads the live Windows system accent color via `DwmGetColorizationColor` (zero registry parsing).
/// Returns `COLORREF` (`0x00BBGGRR`) or `None` if DWM is unavailable.
pub fn windows_accent_color() -> Option<u32> {
    unsafe {
        let mut argb: u32 = 0;
        let mut opaque = windows::core::BOOL(0);
        if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut argb, &mut opaque).is_ok() {
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
            // Ignore completely grayscale system accents so we keep a clean blue default
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            if max_c.saturating_sub(min_c) >= 18 {
                return Some((b << 16) | (g << 8) | r);
            }
        }
    }
    None
}

/// Derives a contrast-safe accent palette from Windows accent `COLORREF` (`0x00BBGGRR`).
pub fn accent_from_color(colorref: Option<u32>) -> AccentPalette {
    let Some(c) = colorref else {
        return AccentPalette::default();
    };
    let r = (c & 0xFF) as f32;
    let g = ((c >> 8) & 0xFF) as f32;
    let b = ((c >> 16) & 0xFF) as f32;
    let max_c = r.max(g).max(b).max(1.0);

    // 1. Seek/volume bar & active border: vibrant mid-high luminance
    let s_acc = (210.0 / max_c).clamp(0.75, 1.35);
    let accent = pack_rgb(r * s_acc, g * s_acc, b * s_acc);

    // 2. Active button fill: clamped dark enough so white text/icons ALWAYS pop cleanly
    let s_btn = (148.0 / max_c).clamp(0.45, 0.90);
    let btn_active = pack_rgb(r * s_btn, g * s_btn, b * s_btn);

    // 3. Playing row tint: calm 22% blend over CLR_PANEL (#121417)
    let (pr, pg, pb) = (
        (CLR_PANEL & 0xFF) as f32,
        ((CLR_PANEL >> 8) & 0xFF) as f32,
        ((CLR_PANEL >> 16) & 0xFF) as f32,
    );
    let accent_row = pack_rgb(
        pr * 0.78 + r * 0.22,
        pg * 0.78 + g * 0.22,
        pb * 0.78 + b * 0.22,
    );

    // 4. Playing row text: lifted bright pastel tint for high legibility
    let accent_txt = pack_rgb(
        r * 0.55 + 255.0 * 0.45,
        g * 0.55 + 255.0 * 0.45,
        b * 0.55 + 255.0 * 0.45,
    );

    AccentPalette {
        accent,
        btn_active,
        accent_row,
        accent_txt,
    }
}

#[inline]
fn pack_rgb(r: f32, g: f32, b: f32) -> u32 {
    let rb = r.clamp(0.0, 255.0) as u32;
    let gb = g.clamp(0.0, 255.0) as u32;
    let bb = b.clamp(0.0, 255.0) as u32;
    (bb << 16) | (gb << 8) | rb
}

pub fn create_app_icon() -> HICON {
    let w: i32 = 16;
    let h: i32 = 16;
    let mut pixels = vec![0u32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            if (dx * dx + dy * dy).sqrt() <= 7.4 {
                let in_tri = (5..=12).contains(&x) && {
                    let p = (x - 5) as f32 / 7.0;
                    (y as f32 - 7.5).abs() <= (1.0 - p) * 4.2
                };
                pixels[(y * w + x) as usize] = if in_tri { 0xFFFFFFFF } else { 0xFF0077FF };
            }
        }
    }
    let mask_bits = vec![0u8; ((w * h) / 8) as usize];
    unsafe {
        let color_bmp = CreateBitmap(w, h, 1, 32, Some(pixels.as_ptr() as _));
        let mask_bmp = CreateBitmap(w, h, 1, 1, Some(mask_bits.as_ptr() as _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        icon
    }
}

fn header_hit_divider(x: i32, cols: [i32; 4]) -> i32 {
    let d0 = cols[0];
    let d1 = d0 + cols[1];
    let d2 = d1 + cols[2];
    if (x - d0).abs() <= 5 {
        0
    } else if (x - d1).abs() <= 5 {
        1
    } else if (x - d2).abs() <= 5 {
        2
    } else {
        -1
    }
}

/// Custom dark resizable column header for Tracks (`# | Исполнитель | Название | Время`).
pub unsafe extern "system" fn header_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETCURSOR => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(hwnd, &mut pt);
            let (cols, drag) = INTERACT.with(|s| {
                let st = s.get();
                (st.col_widths, st.hdr_drag_div)
            });
            let cur_id = if drag >= 0 || header_hit_divider(pt.x, cols) >= 0 {
                IDC_SIZEWE
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = LoadCursorW(None, cur_id) {
                SetCursor(Some(cur));
            }
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let cols = INTERACT.with(|s| s.get().col_widths);
            let div = header_hit_divider(x, cols);
            if div >= 0 {
                SetCapture(hwnd);
                let start_w = match div {
                    0 => cols[0],
                    1 => cols[1],
                    2 => cols[3],
                    _ => 0,
                };
                INTERACT.with(|s| {
                    let mut st = s.get();
                    st.hdr_drag_div = div;
                    st.hdr_drag_start_x = x;
                    st.hdr_drag_start_w = start_w;
                    s.set(st);
                });
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (div, start_x, start_w) = INTERACT.with(|s| {
                let st = s.get();
                (st.hdr_drag_div, st.hdr_drag_start_x, st.hdr_drag_start_w)
            });
            if div >= 0 {
                let dx = ((lparam.0 & 0xFFFF) as i16 as i32) - start_x;
                let changed = APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            match div {
                                0 => {
                                    let nw = (start_w + dx).clamp(32, 120);
                                    if app.cfg.col_num_w != nw {
                                        app.cfg.col_num_w = nw;
                                        return true;
                                    }
                                }
                                1 => {
                                    let nw = (start_w + dx).clamp(56, 480);
                                    if app.cfg.col_artist_w != nw {
                                        app.cfg.col_artist_w = nw;
                                        return true;
                                    }
                                }
                                2 => {
                                    let nw = (start_w - dx).clamp(46, 140);
                                    if app.cfg.col_time_w != nw {
                                        app.cfg.col_time_w = nw;
                                        return true;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    false
                });
                if changed {
                    relayout_now();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let was = INTERACT.with(|s| {
                let mut st = s.get();
                let d = st.hdr_drag_div >= 0;
                st.hdr_drag_div = -1;
                s.set(st);
                d
            });
            if msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            if was {
                APP.with(|a| {
                    if let Ok(b) = a.try_borrow() {
                        if let Some(app) = b.as_ref() {
                            config::save_config(&app.cfg);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            let bg = CreateSolidBrush(COLORREF(CLR_HDR_BG));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg.into());

            let theme = THEME.with(|t| t.get());
            let old_font = SelectObject(hdc, theme.font_normal.into());
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(CLR_MUTED));

            let cols = INTERACT.with(|s| s.get().col_widths);
            let en = APP.with(|a| a.try_borrow().ok().is_some_and(|b| b.as_ref().is_some_and(|app| app.cfg.english)));
            let s = super::i18n::tr(en);
            let labels = ["#", s.col_artist, s.col_title, s.col_time];
            let aligns = [DT_RIGHT, DT_LEFT, DT_LEFT, DT_RIGHT];

            let pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_DIVIDER));
            let old_pen = SelectObject(hdc, pen.into());

            let mut x = 0;
            for i in 0..4 {
                let cw = cols[i].max(8);
                let mut cell = RECT {
                    left: x + 6,
                    top: rc.top,
                    right: (x + cw - 6).max(x + 6),
                    bottom: rc.bottom,
                };
                let mut wtxt = to_wide(labels[i]);
                let len = wtxt.len().saturating_sub(1);
                DrawTextW(
                    hdc,
                    &mut wtxt[..len],
                    &mut cell,
                    aligns[i] | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                x += cw;
                if i < 3 {
                    let _ = MoveToEx(hdc, x, rc.top + 4, None);
                    let _ = LineTo(hdc, x, rc.bottom - 4);
                }
            }

            let _ = MoveToEx(hdc, rc.left, rc.bottom - 1, None);
            let _ = LineTo(hdc, rc.right, rc.bottom - 1);

            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_font);
            let _ = DeleteObject(pen.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Draggable vertical splitter for Left (Playlists) and Right (Queue) panels.
pub unsafe extern "system" fn splitter_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let theme = THEME.with(|t| t.get());
    let is_left = hwnd == theme.splitter_left;
    let is_right = hwnd == theme.splitter_right;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            INTERACT.with(|s| {
                let mut st = s.get();
                if is_left {
                    st.split_left_dragging = true;
                } else if is_right {
                    st.split_right_dragging = true;
                }
                s.set(st);
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dragging = INTERACT.with(|s| {
                let st = s.get();
                (is_left && st.split_left_dragging) || (is_right && st.split_right_dragging)
            });
            if dragging {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(theme.main_hwnd, &mut pt);
                let mut rc = RECT::default();
                let _ = GetClientRect(theme.main_hwnd, &mut rc);
                let win_w = rc.right - rc.left;

                let changed = APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            if is_left {
                                let new_w = (pt.x - 8).clamp(100, (win_w - 280).max(110));
                                if (app.cfg.playlist_width - new_w).abs() >= 2 {
                                    app.cfg.playlist_width = new_w;
                                    return true;
                                }
                            } else if is_right {
                                let left_used = if win_w >= 680 {
                                    app.cfg.playlist_width + 240
                                } else {
                                    210
                                };
                                let max_q = (win_w - left_used).max(110);
                                let new_w = (win_w - 8 - pt.x).clamp(110, max_q);
                                if (app.cfg.queue_width - new_w).abs() >= 2 {
                                    app.cfg.queue_width = new_w;
                                    return true;
                                }
                            }
                        }
                    }
                    false
                });
                if changed {
                    relayout_now();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let was = INTERACT.with(|s| {
                let mut st = s.get();
                let d =
                    (is_left && st.split_left_dragging) || (is_right && st.split_right_dragging);
                if is_left {
                    st.split_left_dragging = false;
                }
                if is_right {
                    st.split_right_dragging = false;
                }
                s.set(st);
                d
            });
            if msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            if was {
                APP.with(|a| {
                    if let Ok(b) = a.try_borrow() {
                        if let Some(app) = b.as_ref() {
                            config::save_config(&app.cfg);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_PAINT => {
            // Invisible seamless splitter gap — no extra double vertical line next to scrollbars!
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bg = CreateSolidBrush(COLORREF(CLR_BG));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg.into());
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Custom pixel-accurate dark slider window procedure (Seek + Volume with built-in speaker icon).
pub unsafe extern "system" fn slider_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let theme = THEME.with(|t| t.get());
    let is_seek = hwnd == theme.slider_seek;
    let is_vol = hwnd == theme.slider_vol;

    let ratio_from_x = |lparam_val: isize| -> f64 {
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let left_pad = if is_vol { 24.0 } else { 7.0 };
        let track_w = ((rc.right - rc.left) as f64 - left_pad - 7.0).max(1.0);
        (((lparam_val as i16) as f64 - left_pad) / track_w).clamp(0.0, 1.0)
    };

    let apply_ratio = |r: f64, commit: bool| {
        INTERACT.with(|s| {
            let mut st = s.get();
            if is_seek {
                st.seek_ratio = r;
            } else if is_vol {
                st.vol_ratio = r;
            }
            s.set(st);
        });
        let _ = InvalidateRect(Some(hwnd), None, false);
        if is_seek {
            APP.with(|a| {
                if let Ok(b) = a.try_borrow() {
                    if let Some(app) = b.as_ref() {
                        app.seek_to_ratio(r, commit);
                    }
                }
            });
        } else if is_vol {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.set_volume_ratio(r, commit);
                    }
                }
            });
        }
    };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
            INTERACT.with(|s| {
                let mut st = s.get();
                if is_seek {
                    st.seek_dragging = true;
                } else if is_vol {
                    st.vol_dragging = true;
                }
                s.set(st);
            });
            apply_ratio(ratio_from_x(lparam.0), false);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dragging = INTERACT.with(|s| {
                let st = s.get();
                (is_seek && st.seek_dragging) || (is_vol && st.vol_dragging)
            });
            if dragging {
                apply_ratio(ratio_from_x(lparam.0), false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let was = INTERACT.with(|s| {
                let mut st = s.get();
                let d = (is_seek && st.seek_dragging) || (is_vol && st.vol_dragging);
                if is_seek {
                    st.seek_dragging = false;
                }
                if is_vol {
                    st.vol_dragging = false;
                }
                s.set(st);
                d
            });
            if msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
                if was {
                    apply_ratio(ratio_from_x(lparam.0), true);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            let bg = CreateSolidBrush(COLORREF(CLR_BG));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg.into());

            let ratio = INTERACT.with(|s| {
                let st = s.get();
                if is_seek { st.seek_ratio } else { st.vol_ratio }
            });
            let cy = (rc.top + rc.bottom) / 2;

            if is_vol {
                let sp_pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_MUTED));
                let sp_brush = CreateSolidBrush(COLORREF(CLR_MUTED));
                let op = SelectObject(hdc, sp_pen.into());
                let ob = SelectObject(hdc, sp_brush.into());
                let pts = [
                    POINT { x: 2, y: cy - 2 },
                    POINT { x: 6, y: cy - 2 },
                    POINT { x: 10, y: cy - 6 },
                    POINT { x: 10, y: cy + 6 },
                    POINT { x: 6, y: cy + 2 },
                    POINT { x: 2, y: cy + 2 },
                ];
                let _ = Polygon(hdc, &pts);
                if ratio > 0.02 {
                    let _ = MoveToEx(hdc, 13, cy - 3, None);
                    let _ = LineTo(hdc, 14, cy);
                    let _ = LineTo(hdc, 13, cy + 3);
                }
                if ratio > 0.45 {
                    let _ = MoveToEx(hdc, 16, cy - 5, None);
                    let _ = LineTo(hdc, 17, cy);
                    let _ = LineTo(hdc, 16, cy + 5);
                }
                SelectObject(hdc, op);
                SelectObject(hdc, ob);
                let _ = DeleteObject(sp_pen.into());
                let _ = DeleteObject(sp_brush.into());
            }

            let left = rc.left + if is_vol { 24 } else { 7 };
            let right = (rc.right - 7).max(left + 4);
            let knob_x = left + ((right - left) as f64 * ratio.clamp(0.0, 1.0)).round() as i32;

            let track_pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_TRACK_BG));
            let track_brush = CreateSolidBrush(COLORREF(CLR_TRACK_BG));
            let old_p = SelectObject(hdc, track_pen.into());
            let old_b = SelectObject(hdc, track_brush.into());
            let _ = RoundRect(hdc, left, cy - 3, right, cy + 3, 4, 4);

            let acc = THEME.with(|t| t.get().palette.accent);
            let fill_pen = CreatePen(PS_SOLID, 1, COLORREF(acc));
            let fill_brush = CreateSolidBrush(COLORREF(acc));
            SelectObject(hdc, fill_pen.into());
            SelectObject(hdc, fill_brush.into());
            if knob_x > left + 1 {
                let _ = RoundRect(hdc, left, cy - 3, knob_x, cy + 3, 4, 4);
            }

            let knob_pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_TEXT));
            let knob_brush = CreateSolidBrush(COLORREF(CLR_TEXT));
            SelectObject(hdc, knob_pen.into());
            SelectObject(hdc, knob_brush.into());
            let _ = Ellipse(hdc, knob_x - 6, cy - 6, knob_x + 6, cy + 6);

            SelectObject(hdc, old_p);
            SelectObject(hdc, old_b);
            for obj in [
                track_pen.into(),
                track_brush.into(),
                fill_pen.into(),
                fill_brush.into(),
                knob_pen.into(),
                knob_brush.into(),
            ] {
                let _ = DeleteObject(obj);
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Paints the single active 48x48 album cover (or a clean dark music-note placeholder).
pub unsafe extern "system" fn cover_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            let bmp_raw = THEME.with(|t| t.get().cover_bmp);
            if bmp_raw != 0 {
                let mem = CreateCompatibleDC(Some(hdc));
                if !mem.is_invalid() {
                    let hbmp = HBITMAP(bmp_raw as *mut _);
                    let old = SelectObject(mem, hbmp.into());
                    let _ = BitBlt(hdc, 0, 0, 48, 48, Some(mem), 0, 0, SRCCOPY);
                    SelectObject(mem, old);
                    let _ = DeleteDC(mem);
                }
            } else {
                let bg = CreateSolidBrush(COLORREF(CLR_HDR_BG));
                let pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_DIVIDER));
                let op = SelectObject(hdc, pen.into());
                let ob = SelectObject(hdc, bg.into());
                let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);
                SelectObject(hdc, op);
                SelectObject(hdc, ob);
                let _ = DeleteObject(bg.into());
                let _ = DeleteObject(pen.into());

                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(CLR_MUTED));
                let mut note = to_wide("♪");
                let len = note.len().saturating_sub(1);
                DrawTextW(
                    hdc,
                    &mut note[..len],
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Draws dark rounded buttons; bottom playback buttons use crisp GDI vector icons (zero text).
pub unsafe fn draw_dark_button(dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as usize;
    let is_pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let is_disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;

    // Subtle borderless '×' clear button seated inside dark rounded search boxes
    if id == ID_BTN_CLEAR_SEARCH || id == ID_BTN_CLEAR_QUEUE_SEARCH {
        let bg = CreateSolidBrush(COLORREF(CLR_EDIT_BG));
        FillRect(dis.hDC, &dis.rcItem, bg);
        let _ = DeleteObject(bg.into());

        let cx = (dis.rcItem.left + dis.rcItem.right) / 2;
        let cy = (dis.rcItem.top + dis.rcItem.bottom) / 2;
        let r = if id == ID_BTN_CLEAR_SEARCH { 4 } else { 3 };
        let clr = if is_pressed { CLR_TEXT } else { CLR_MUTED };
        let pen = CreatePen(PS_SOLID, 2, COLORREF(clr));
        let op = SelectObject(dis.hDC, pen.into());
        let _ = MoveToEx(dis.hDC, cx - r, cy - r, None);
        let _ = LineTo(dis.hDC, cx + r + 1, cy + r + 1);
        let _ = MoveToEx(dis.hDC, cx + r, cy - r, None);
        let _ = LineTo(dis.hDC, cx - r - 1, cy + r + 1);
        SelectObject(dis.hDC, op);
        let _ = DeleteObject(pen.into());
        return;
    }

    let (is_playing_now, is_accent, cur_in_lib) = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| {
                let app = b.as_ref()?;
                let playing = app.audio.as_ref().is_some_and(|e| {
                    e.state.is_playing.load(Ordering::Relaxed)
                        && !e.state.is_paused.load(Ordering::Relaxed)
                });
                let accent = id == ID_BTN_SHUFFLE_ALL
                    || match id {
                        ID_BTN_SHUFFLE => app.cfg.shuffle,
                        ID_BTN_REPEAT => app.cfg.repeat_one,
                        ID_BTN_PLAY_PAUSE => playing,
                        _ => false,
                    };
                Some((playing, accent, app.is_current_in_library()))
            })
            .unwrap_or((false, id == ID_BTN_SHUFFLE_ALL, false))
    });

    let pal = THEME.with(|t| t.get().palette);
    let fill_clr = if is_disabled {
        CLR_PANEL
    } else if is_pressed {
        CLR_BTN_PRESS
    } else if is_accent {
        pal.btn_active
    } else {
        CLR_BTN_BG
    };
    let border_clr = if is_accent { pal.accent } else { CLR_BTN_BORDER };
    let fg_clr = if is_disabled { CLR_MUTED } else { CLR_TEXT };

    let bg = CreateSolidBrush(COLORREF(CLR_BG));
    FillRect(dis.hDC, &dis.rcItem, bg);
    let _ = DeleteObject(bg.into());

    let pen = CreatePen(PS_SOLID, 1, COLORREF(border_clr));
    let brush = CreateSolidBrush(COLORREF(fill_clr));
    let old_p = SelectObject(dis.hDC, pen.into());
    let old_b = SelectObject(dis.hDC, brush.into());
    let _ = RoundRect(
        dis.hDC,
        dis.rcItem.left,
        dis.rcItem.top,
        dis.rcItem.right,
        dis.rcItem.bottom,
        6,
        6,
    );
    SelectObject(dis.hDC, old_p);
    SelectObject(dis.hDC, old_b);
    let _ = DeleteObject(pen.into());
    let _ = DeleteObject(brush.into());

    let cx = (dis.rcItem.left + dis.rcItem.right) / 2;
    let cy = (dis.rcItem.top + dis.rcItem.bottom) / 2;

    match id {
        ID_BTN_PREV
        | ID_BTN_PLAY_PAUSE
        | ID_BTN_NEXT
        | ID_BTN_SHUFFLE
        | ID_BTN_REPEAT
        | ID_BTN_LIB_ACTION
        | ID_BTN_ACCOUNT => {
            let ipen = CreatePen(PS_SOLID, 2, COLORREF(fg_clr));
            let ipen1 = CreatePen(PS_SOLID, 1, COLORREF(fg_clr));
            let ibrush = CreateSolidBrush(COLORREF(fg_clr));
            let op = SelectObject(dis.hDC, ipen1.into());
            let ob = SelectObject(dis.hDC, ibrush.into());

            match id {
                ID_BTN_PREV => {
                    FillRect(
                        dis.hDC,
                        &RECT {
                            left: cx - 7,
                            top: cy - 5,
                            right: cx - 4,
                            bottom: cy + 6,
                        },
                        ibrush,
                    );
                    let tri = [
                        POINT { x: cx - 3, y: cy },
                        POINT { x: cx + 6, y: cy - 5 },
                        POINT { x: cx + 6, y: cy + 5 },
                    ];
                    let _ = Polygon(dis.hDC, &tri);
                }
                ID_BTN_NEXT => {
                    let tri = [
                        POINT { x: cx - 6, y: cy - 5 },
                        POINT { x: cx + 3, y: cy },
                        POINT { x: cx - 6, y: cy + 5 },
                    ];
                    let _ = Polygon(dis.hDC, &tri);
                    FillRect(
                        dis.hDC,
                        &RECT {
                            left: cx + 4,
                            top: cy - 5,
                            right: cx + 7,
                            bottom: cy + 6,
                        },
                        ibrush,
                    );
                }
                ID_BTN_PLAY_PAUSE => {
                    if is_playing_now {
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 5,
                                top: cy - 6,
                                right: cx - 1,
                                bottom: cy + 6,
                            },
                            ibrush,
                        );
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx + 2,
                                top: cy - 6,
                                right: cx + 6,
                                bottom: cy + 6,
                            },
                            ibrush,
                        );
                    } else {
                        let tri = [
                            POINT { x: cx - 4, y: cy - 6 },
                            POINT { x: cx + 7, y: cy },
                            POINT { x: cx - 4, y: cy + 6 },
                        ];
                        let _ = Polygon(dis.hDC, &tri);
                    }
                }
                ID_BTN_SHUFFLE => {
                    SelectObject(dis.hDC, ipen.into());
                    let _ = MoveToEx(dis.hDC, cx - 7, cy - 4, None);
                    let _ = LineTo(dis.hDC, cx - 2, cy - 4);
                    let _ = LineTo(dis.hDC, cx + 3, cy + 4);
                    let _ = LineTo(dis.hDC, cx + 7, cy + 4);
                    let _ = MoveToEx(dis.hDC, cx - 7, cy + 4, None);
                    let _ = LineTo(dis.hDC, cx - 2, cy + 4);
                    let _ = LineTo(dis.hDC, cx + 3, cy - 4);
                    let _ = LineTo(dis.hDC, cx + 7, cy - 4);
                    SelectObject(dis.hDC, ipen1.into());
                    let _ = Polygon(
                        dis.hDC,
                        &[
                            POINT { x: cx + 5, y: cy - 7 },
                            POINT { x: cx + 9, y: cy - 4 },
                            POINT { x: cx + 5, y: cy - 1 },
                        ],
                    );
                    let _ = Polygon(
                        dis.hDC,
                        &[
                            POINT { x: cx + 5, y: cy + 1 },
                            POINT { x: cx + 9, y: cy + 4 },
                            POINT { x: cx + 5, y: cy + 7 },
                        ],
                    );
                }
                ID_BTN_REPEAT => {
                    SelectObject(dis.hDC, ipen.into());
                    let _ = MoveToEx(dis.hDC, cx - 6, cy + 1, None);
                    let _ = LineTo(dis.hDC, cx - 6, cy - 4);
                    let _ = LineTo(dis.hDC, cx + 5, cy - 4);
                    let _ = MoveToEx(dis.hDC, cx + 6, cy - 1, None);
                    let _ = LineTo(dis.hDC, cx + 6, cy + 4);
                    let _ = LineTo(dis.hDC, cx - 5, cy + 4);
                    SelectObject(dis.hDC, ipen1.into());
                    let _ = Polygon(
                        dis.hDC,
                        &[
                            POINT { x: cx + 4, y: cy - 7 },
                            POINT { x: cx + 8, y: cy - 4 },
                            POINT { x: cx + 4, y: cy - 1 },
                        ],
                    );
                    let _ = Polygon(
                        dis.hDC,
                        &[
                            POINT { x: cx - 4, y: cy + 1 },
                            POINT { x: cx - 8, y: cy + 4 },
                            POINT { x: cx - 4, y: cy + 7 },
                        ],
                    );
                    let _ = MoveToEx(dis.hDC, cx, cy - 2, None);
                    let _ = LineTo(dis.hDC, cx, cy + 3);
                    let _ = MoveToEx(dis.hDC, cx - 1, cy - 1, None);
                    let _ = LineTo(dis.hDC, cx, cy - 2);
                }
                ID_BTN_ACCOUNT => {
                    // Crisp centered vector gear (settings) icon
                    let tooth_r = 7.0f32;
                    let inner_r = 4.6f32;
                    for i in 0..8 {
                        let ang = (i as f32) * std::f32::consts::FRAC_PI_4;
                        let tx = cx + (ang.cos() * tooth_r).round() as i32;
                        let ty = cy + (ang.sin() * tooth_r).round() as i32;
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: tx - 1,
                                top: ty - 1,
                                right: tx + 2,
                                bottom: ty + 2,
                            },
                            ibrush,
                        );
                    }
                    let ring_pen = CreatePen(PS_SOLID, 2, COLORREF(fg_clr));
                    let ring_fill = CreateSolidBrush(COLORREF(fill_clr));
                    let rop = SelectObject(dis.hDC, ring_pen.into());
                    let rob = SelectObject(dis.hDC, ring_fill.into());
                    let ir = inner_r.round() as i32;
                    let _ = Ellipse(dis.hDC, cx - ir, cy - ir, cx + ir + 1, cy + ir + 1);
                    SelectObject(dis.hDC, rop);
                    SelectObject(dis.hDC, rob);
                    let _ = DeleteObject(ring_pen.into());
                    let _ = DeleteObject(ring_fill.into());
                }
                ID_BTN_LIB_ACTION => {
                    if cur_in_lib {
                        // Crisp mathematically centered trash can (delete from Моя музыка)
                        // Lid bar
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 6,
                                top: cy - 4,
                                right: cx + 6,
                                bottom: cy - 2,
                            },
                            ibrush,
                        );
                        // Lid handle
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 2,
                                top: cy - 6,
                                right: cx + 2,
                                bottom: cy - 4,
                            },
                            ibrush,
                        );
                        // Can body (symmetric left/right/bottom walls + center stripe)
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 4,
                                top: cy - 1,
                                right: cx - 3,
                                bottom: cy + 5,
                            },
                            ibrush,
                        );
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx + 3,
                                top: cy - 1,
                                right: cx + 4,
                                bottom: cy + 5,
                            },
                            ibrush,
                        );
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 4,
                                top: cy + 5,
                                right: cx + 4,
                                bottom: cy + 6,
                            },
                            ibrush,
                        );
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 1,
                                top: cy,
                                right: cx + 1,
                                bottom: cy + 4,
                            },
                            ibrush,
                        );
                    } else {
                        // Crisp mathematically centered '+' icon (exact 2px bars around (cx, cy))
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 5,
                                top: cy - 1,
                                right: cx + 5,
                                bottom: cy + 1,
                            },
                            ibrush,
                        );
                        FillRect(
                            dis.hDC,
                            &RECT {
                                left: cx - 1,
                                top: cy - 5,
                                right: cx + 1,
                                bottom: cy + 5,
                            },
                            ibrush,
                        );
                    }
                }
                _ => {}
            }

            SelectObject(dis.hDC, op);
            SelectObject(dis.hDC, ob);
            let _ = DeleteObject(ipen.into());
            let _ = DeleteObject(ipen1.into());
            let _ = DeleteObject(ibrush.into());
        }
        _ => {
            let txt = get_text(dis.hwndItem);
            let mut wtxt = to_wide(&txt);
            let len = wtxt.len().saturating_sub(1);
            SetBkMode(dis.hDC, TRANSPARENT);
            SetTextColor(dis.hDC, COLORREF(fg_clr));
            let mut rc = dis.rcItem;
            DrawTextW(
                dis.hDC,
                &mut wtxt[..len],
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
}
