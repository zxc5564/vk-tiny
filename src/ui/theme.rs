//! Dark theme palette, cached GDI brushes/pens (0 per-frame kernel GDI allocations!),
//! zero-alloc text drawing, crisp GDI vector icons, custom dark resizable header, splitters, and sliders.

use super::{
    get_text, relayout_now, to_wide, APP, ID_BTN_ACCOUNT, ID_BTN_CLEAR_QUEUE_SEARCH,
    ID_BTN_CLEAR_SEARCH, ID_BTN_LIB_ACTION, ID_BTN_NEXT, ID_BTN_PLAY_PAUSE, ID_BTN_PREV,
    ID_BTN_REPEAT, ID_BTN_SHUFFLE, ID_BTN_SHUFFLE_ALL, INTERACT, THEME,
};
use crate::config;
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetTextExtentPoint32W, IntersectClipRect, InvalidateRect, LineTo, MoveToEx, Polygon,
    RestoreDC, RoundRect, SaveDC, ScreenToClient, SelectObject, SetBkMode, SetTextColor,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    HBITMAP, HBRUSH, HDC, HPEN, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::Foundation::SIZE;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DefWindowProcW, GetClientRect, GetCursorPos, IsIconic, IsWindowVisible,
    KillTimer, LoadCursorW, SendMessageW, SetCursor, SetTimer, HICON, ICONINFO, IDC_ARROW,
    IDC_SIZEWE, WM_CONTEXTMENU, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SETTEXT, WM_SIZE, WM_TIMER,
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

/// Cached UI-thread GDI brushes and pens — cuts per-frame GDI kernel handle churn by >95%.
#[derive(Clone, Copy, Default)]
struct GdiCache {
    initialized: bool,
    br_bg: HBRUSH,
    br_hdr: HBRUSH,
    br_edit: HBRUSH,
    br_btn: HBRUSH,
    br_btn_press: HBRUSH,
    br_track: HBRUSH,
    br_text: HBRUSH,
    br_muted: HBRUSH,
    pen_divider: HPEN,
    pen_btn_border: HPEN,
    pen_track: HPEN,
    pen_text_1: HPEN,
    pen_text_2: HPEN,
    pen_muted_1: HPEN,
    pen_muted_2: HPEN,
    // Dynamic accent handles (rebuilt only on Windows accent change)
    br_accent: HBRUSH,
    pen_accent: HPEN,
    br_btn_active: HBRUSH,
    pen_btn_active: HPEN,
    br_accent_row: HBRUSH,
    pen_accent_row: HPEN,
    cover_mem_dc: HDC,
}

struct MarqueeState {
    text_w16: Vec<u16>,
    text_w: i32,
    has_split: bool,
    title_w16: Vec<u16>,
    title_w: i32,
    artist_w16: Vec<u16>,
    artist_w: i32,
    offset_px: i32,
    dir: i32, // +1 = scrolling left (showing end), -1 = returning right (showing start)
    pause_ticks: u32,
    timer_active: bool,
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    buf_w: i32,
    buf_h: i32,
}

impl Default for MarqueeState {
    fn default() -> Self {
        Self {
            text_w16: Vec::new(),
            text_w: 0,
            has_split: false,
            title_w16: Vec::new(),
            title_w: 0,
            artist_w16: Vec::new(),
            artist_w: 0,
            offset_px: 0,
            dir: 1,
            pause_ticks: MARQUEE_PAUSE_SHORT_OFF,
            timer_active: false,
            mem_dc: HDC::default(),
            mem_bmp: HBITMAP::default(),
            buf_w: 0,
            buf_h: 0,
        }
    }
}

const MARQUEE_STACKED_MIN_H: i32 = 40;

#[inline]
fn marquee_overflow(st: &MarqueeState, cw: i32, ch: i32) -> i32 {
    if ch >= MARQUEE_STACKED_MIN_H && st.has_split {
        st.title_w.max(st.artist_w) - cw
    } else {
        st.text_w - cw
    }
}

unsafe fn measure_w16(hdc: HDC, font: windows::Win32::Graphics::Gdi::HFONT, w16: &[u16]) -> i32 {
    if w16.is_empty() {
        return 0;
    }
    let old = SelectObject(hdc, font.into());
    let mut sz = SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, w16, &mut sz);
    SelectObject(hdc, old);
    sz.cx
}

const MARQUEE_TIMER_ID: usize = 1;
const MARQUEE_INTERVAL_MS: u32 = 30;
const MARQUEE_PAUSE_SHORT_OFF: u32 = 100; // ~3.0s pause when only a small tail overflows (never annoying!)
const MARQUEE_PAUSE_LONG_OFF: u32 = 50;   // ~1.5s pause for long scrolling titles
const MARQUEE_MIN_OVERFLOW: i32 = 6;

/// Adaptive pause: short overflow waits longer (~3.0s), long overflow waits ~1.5s.
#[inline]
fn marquee_pause_for_overflow(overflow_px: i32) -> u32 {
    if overflow_px <= 50 {
        MARQUEE_PAUSE_SHORT_OFF
    } else if overflow_px >= 180 {
        MARQUEE_PAUSE_LONG_OFF
    } else {
        let t = (overflow_px - 50) as f32 / 130.0;
        let ticks = (MARQUEE_PAUSE_SHORT_OFF as f32) * (1.0 - t)
            + (MARQUEE_PAUSE_LONG_OFF as f32) * t;
        ticks.round() as u32
    }
}

thread_local! {
    static GDI: Cell<GdiCache> = Cell::new(GdiCache::default());
    static PAINT_WBUF: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    static MARQUEE: RefCell<MarqueeState> = RefCell::new(MarqueeState::default());
    static MARQUEE_ENABLED: Cell<bool> = const { Cell::new(true) };
    static TWO_LINE_LISTS: Cell<bool> = const { Cell::new(false) };
    static LIST_COVERS: Cell<bool> = const { Cell::new(false) };
    static ENGLISH_UI: Cell<bool> = const { Cell::new(false) };
}

pub fn set_english(enabled: bool) {
    ENGLISH_UI.with(|f| f.set(enabled));
}

#[inline]
pub fn is_english() -> bool {
    ENGLISH_UI.with(|f| f.get())
}

/// Updates the cached two-line list view flag so `NM_CUSTOMDRAW` / header never need to borrow `APP`.
pub fn set_two_line_lists(enabled: bool) {
    TWO_LINE_LISTS.with(|f| f.set(enabled));
}

#[inline]
pub fn is_two_line_lists() -> bool {
    TWO_LINE_LISTS.with(|f| f.get())
}

pub fn set_list_covers(enabled: bool) {
    LIST_COVERS.with(|f| f.set(enabled));
}

#[inline]
pub fn is_list_covers() -> bool {
    LIST_COVERS.with(|f| f.get())
}

/// Updates the cached marquee flag so `WM_SETTEXT` / `WM_TIMER` / `WM_PAINT` never need to borrow `APP`.
pub fn set_marquee_enabled(enabled: bool) {
    MARQUEE_ENABLED.with(|f| f.set(enabled));
}

pub unsafe fn init_gdi_cache(pal: AccentPalette) {
    let mut c = GDI.with(|g| g.get());
    if c.initialized {
        update_gdi_accent(pal);
        return;
    }
    c.br_bg = CreateSolidBrush(COLORREF(CLR_BG));
    c.br_hdr = CreateSolidBrush(COLORREF(CLR_HDR_BG));
    c.br_edit = CreateSolidBrush(COLORREF(CLR_EDIT_BG));
    c.br_btn = CreateSolidBrush(COLORREF(CLR_BTN_BG));
    c.br_btn_press = CreateSolidBrush(COLORREF(CLR_BTN_PRESS));
    c.br_track = CreateSolidBrush(COLORREF(CLR_TRACK_BG));
    c.br_text = CreateSolidBrush(COLORREF(CLR_TEXT));
    c.br_muted = CreateSolidBrush(COLORREF(CLR_MUTED));
    c.pen_divider = CreatePen(PS_SOLID, 1, COLORREF(CLR_DIVIDER));
    c.pen_btn_border = CreatePen(PS_SOLID, 1, COLORREF(CLR_BTN_BORDER));
    c.pen_track = CreatePen(PS_SOLID, 1, COLORREF(CLR_TRACK_BG));
    c.pen_text_1 = CreatePen(PS_SOLID, 1, COLORREF(CLR_TEXT));
    c.pen_text_2 = CreatePen(PS_SOLID, 2, COLORREF(CLR_TEXT));
    c.pen_muted_1 = CreatePen(PS_SOLID, 1, COLORREF(CLR_MUTED));
    c.pen_muted_2 = CreatePen(PS_SOLID, 2, COLORREF(CLR_MUTED));
    c.br_accent = CreateSolidBrush(COLORREF(pal.accent));
    c.pen_accent = CreatePen(PS_SOLID, 1, COLORREF(pal.accent));
    c.br_btn_active = CreateSolidBrush(COLORREF(pal.btn_active));
    c.pen_btn_active = CreatePen(PS_SOLID, 1, COLORREF(pal.btn_active));
    c.br_accent_row = CreateSolidBrush(COLORREF(pal.accent_row));
    c.pen_accent_row = CreatePen(PS_SOLID, 1, COLORREF(pal.accent_row));
    c.initialized = true;
    GDI.with(|g| g.set(c));
}

pub unsafe fn update_gdi_accent(pal: AccentPalette) {
    let mut c = GDI.with(|g| g.get());
    if !c.initialized {
        init_gdi_cache(pal);
        return;
    }
    for obj in [
        c.br_accent.into(),
        c.pen_accent.into(),
        c.br_btn_active.into(),
        c.pen_btn_active.into(),
        c.br_accent_row.into(),
        c.pen_accent_row.into(),
    ] {
        let _ = DeleteObject(obj);
    }
    c.br_accent = CreateSolidBrush(COLORREF(pal.accent));
    c.pen_accent = CreatePen(PS_SOLID, 1, COLORREF(pal.accent));
    c.br_btn_active = CreateSolidBrush(COLORREF(pal.btn_active));
    c.pen_btn_active = CreatePen(PS_SOLID, 1, COLORREF(pal.btn_active));
    c.br_accent_row = CreateSolidBrush(COLORREF(pal.accent_row));
    c.pen_accent_row = CreatePen(PS_SOLID, 1, COLORREF(pal.accent_row));
    GDI.with(|g| g.set(c));
}

pub unsafe fn destroy_gdi_cache() {
    MARQUEE.with(|m| {
        let mut st = m.borrow_mut();
        if !st.mem_bmp.is_invalid() {
            let _ = DeleteObject(st.mem_bmp.into());
            st.mem_bmp = HBITMAP::default();
        }
        if !st.mem_dc.is_invalid() {
            let _ = DeleteDC(st.mem_dc);
            st.mem_dc = HDC::default();
        }
        st.buf_w = 0;
        st.buf_h = 0;
    });
    let c = GDI.with(|g| g.replace(GdiCache::default()));
    if !c.initialized {
        return;
    }
    if !c.cover_mem_dc.is_invalid() {
        let _ = DeleteDC(c.cover_mem_dc);
    }
    for obj in [
        c.br_bg.into(),
        c.br_hdr.into(),
        c.br_edit.into(),
        c.br_btn.into(),
        c.br_btn_press.into(),
        c.br_track.into(),
        c.br_text.into(),
        c.br_muted.into(),
        c.pen_divider.into(),
        c.pen_btn_border.into(),
        c.pen_track.into(),
        c.pen_text_1.into(),
        c.pen_text_2.into(),
        c.pen_muted_1.into(),
        c.pen_muted_2.into(),
        c.br_accent.into(),
        c.pen_accent.into(),
        c.br_btn_active.into(),
        c.pen_btn_active.into(),
        c.br_accent_row.into(),
        c.pen_accent_row.into(),
    ] {
        let _ = DeleteObject(obj);
    }
}

/// Zero-allocation wide text draw reusing thread-local `PAINT_WBUF`.
#[inline]
unsafe fn draw_text_cached(
    hdc: HDC,
    text: &str,
    rc: &mut RECT,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    if text.is_empty() {
        return;
    }
    PAINT_WBUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend(OsStr::new(text).encode_wide());
        DrawTextW(hdc, &mut buf, rc, flags);
    });
}

/// Paints a recessed dark rounded search box border using cached GDI objects.
pub unsafe fn paint_search_pill(hdc: HDC, rc: &RECT) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    let op = SelectObject(hdc, g.pen_divider.into());
    let ob = SelectObject(hdc, g.br_edit.into());
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 8, 8);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);
}

/// Paints the exact same rounded dark header pill used by `hdr_tracks` (e.g. behind `ОЧЕРЕДЬ`).
pub unsafe fn paint_header_pill(hdc: HDC, rc: &RECT) {
    let g = GDI.with(|c| c.get());
    if !g.initialized || rc.right <= rc.left || rc.bottom <= rc.top {
        return;
    }
    let op = SelectObject(hdc, g.pen_btn_border.into());
    let ob = SelectObject(hdc, g.br_hdr.into());
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);
}

/// Paints a crisp 1px horizontal divider line using the cached hairline border pen.
pub unsafe fn paint_h_divider(hdc: HDC, rc: &RECT) {
    let g = GDI.with(|c| c.get());
    if !g.initialized || rc.right <= rc.left {
        return;
    }
    let op = SelectObject(hdc, g.pen_btn_border.into());
    let _ = MoveToEx(hdc, rc.left, rc.top, None);
    let _ = LineTo(hdc, rc.right, rc.top);
    SelectObject(hdc, op);
}

/// Paints a sidebar section header row (`ПЛЕЙЛИСТЫ`, `ДЛЯ ВАС`) with a crisp 1px hairline divider above it.
pub unsafe fn paint_sidebar_header_row(hdc: HDC, rc: &RECT, text: &str) {
    paint_rounded_single_row(hdc, rc, RowPill::None, CLR_MUTED, text);
    let g = GDI.with(|c| c.get());
    if g.initialized && rc.right > rc.left + 2 {
        let op = SelectObject(hdc, g.pen_btn_border.into());
        let y = rc.top;
        let _ = MoveToEx(hdc, rc.left, y, None);
        let _ = LineTo(hdc, rc.right, y);
        SelectObject(hdc, op);
    }
}

/// Reads the live Windows system accent color via `DwmGetColorizationColor` (zero registry parsing).
pub fn windows_accent_color() -> Option<u32> {
    unsafe {
        let mut argb: u32 = 0;
        let mut opaque = windows::core::BOOL(0);
        if windows::Win32::Graphics::Dwm::DwmGetColorizationColor(&mut argb, &mut opaque).is_ok() {
            let r = (argb >> 16) & 0xFF;
            let g = (argb >> 8) & 0xFF;
            let b = argb & 0xFF;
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

    let s_acc = (210.0 / max_c).clamp(0.75, 1.35);
    let accent = pack_rgb(r * s_acc, g * s_acc, b * s_acc);

    let s_btn = (148.0 / max_c).clamp(0.45, 0.90);
    let btn_active = pack_rgb(r * s_btn, g * s_btn, b * s_btn);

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
    let mut pixels = [0u32; 256];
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
    let mask_bits = [0u8; 32];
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowPill {
    None,
    AccentRow,
    DragActive,
}

/// Paints a smooth full-row rounded pill (0 heap allocations, 0 kernel GDI allocations!).
pub unsafe fn paint_rounded_single_row(
    hdc: HDC,
    rc: &RECT,
    pill: RowPill,
    fg_clr: u32,
    text: &str,
) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    FillRect(hdc, rc, g.br_bg);

    if pill != RowPill::None && rc.right > rc.left + 4 {
        let (br, pen) = match pill {
            RowPill::AccentRow => (g.br_accent_row, g.pen_accent_row),
            RowPill::DragActive => (g.br_btn_active, g.pen_btn_active),
            RowPill::None => unreachable!(),
        };
        let op = SelectObject(hdc, pen.into());
        let ob = SelectObject(hdc, br.into());
        let _ = RoundRect(hdc, rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1, 10, 10);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
    }

    let font = THEME.with(|t| t.get().font_normal);
    let old_font = SelectObject(hdc, font.into());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(fg_clr));
    let mut cell = RECT {
        left: rc.left + 8,
        top: rc.top,
        right: (rc.right - 8).max(rc.left + 8),
        bottom: rc.bottom,
    };
    draw_text_cached(
        hdc,
        text,
        &mut cell,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(hdc, old_font);
}

/// Paints a smooth two-line single-column row (e.g. Queue: optional 32x32 cover + Title bold / Artist muted).
pub unsafe fn paint_rounded_two_line_single_row(
    hdc: HDC,
    rc: &RECT,
    pill: RowPill,
    title_fg: u32,
    title: &str,
    artist: &str,
    thumb_key: Option<(i64, i64)>,
) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    let saved_dc = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, rc.left, rc.top, rc.right, rc.bottom);
    FillRect(hdc, rc, g.br_bg);

    if pill != RowPill::None && rc.right > rc.left + 4 {
        let (br, pen) = match pill {
            RowPill::AccentRow => (g.br_accent_row, g.pen_accent_row),
            RowPill::DragActive => (g.br_btn_active, g.pen_btn_active),
            RowPill::None => unreachable!(),
        };
        let op = SelectObject(hdc, pen.into());
        let ob = SelectObject(hdc, br.into());
        let _ = RoundRect(hdc, rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1, 10, 10);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
    }

    let th = THEME.with(|t| t.get());
    let text_left = if let Some(key) = thumb_key {
        let ty = rc.top + ((rc.bottom - rc.top) - super::thumbs::THUMB_SIZE) / 2;
        super::thumbs::draw_thumb(
            hdc,
            key,
            rc.left + 6,
            ty,
            g.br_btn,
            g.pen_btn_border,
            th.font_normal,
            CLR_MUTED,
        );
        rc.left + 6 + super::thumbs::THUMB_SIZE + 8
    } else {
        rc.left + 8
    };
    let mid = (rc.top + rc.bottom) / 2;
    let right = (rc.right - 8).max(text_left);
    SetBkMode(hdc, TRANSPARENT);

    let old_font = SelectObject(hdc, th.font_bold.into());
    SetTextColor(hdc, COLORREF(title_fg));
    let mut top_rc = RECT {
        left: text_left,
        top: rc.top + 2,
        right,
        bottom: (mid + 1).max(rc.top + 4),
    };
    draw_text_cached(
        hdc,
        title,
        &mut top_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    let _ = SelectObject(hdc, th.font_normal.into());
    SetTextColor(hdc, COLORREF(CLR_MUTED));
    let mut bot_rc = RECT {
        left: text_left,
        top: mid,
        right,
        bottom: (rc.bottom - 2).max(mid + 2),
    };
    draw_text_cached(
        hdc,
        artist,
        &mut bot_rc,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(hdc, old_font);
    let _ = RestoreDC(hdc, saved_dc);
}

/// Paints a smooth two-line track row:
/// `[# (centered)] | [optional 32x32 cover + Title bold / Artist muted] | [Time (right)]`.
pub unsafe fn paint_rounded_two_line_track_row(
    hdc: HDC,
    rc: &RECT,
    cols: [i32; 4],
    pill: RowPill,
    fg_clr: u32,
    num: &str,
    title: &str,
    artist: &str,
    dur: &str,
    thumb_key: Option<(i64, i64)>,
) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    let saved_dc = SaveDC(hdc);
    let _ = IntersectClipRect(hdc, rc.left, rc.top, rc.right, rc.bottom);
    FillRect(hdc, rc, g.br_bg);

    let fitted = fit_cols_to_width(cols, rc.right - rc.left);
    let col_num = fitted[0];
    let col_mid = fitted[1] + fitted[2];
    let col_time = fitted[3];

    if pill == RowPill::None {
        let div_pen = SelectObject(hdc, g.pen_divider.into());
        if col_num > 0 && (col_mid > 0 || col_time > 0) {
            let dx = rc.left + col_num;
            let _ = MoveToEx(hdc, dx, rc.top, None);
            let _ = LineTo(hdc, dx, rc.bottom);
        }
        SelectObject(hdc, div_pen);
    }

    if pill != RowPill::None && rc.right > rc.left + 4 {
        let (br, pen) = match pill {
            RowPill::AccentRow => (g.br_accent_row, g.pen_accent_row),
            RowPill::DragActive => (g.br_btn_active, g.pen_btn_active),
            RowPill::None => unreachable!(),
        };
        let op = SelectObject(hdc, pen.into());
        let ob = SelectObject(hdc, br.into());
        let _ = RoundRect(hdc, rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1, 10, 10);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
    }

    let th = THEME.with(|t| t.get());
    let old_font = SelectObject(hdc, th.font_normal.into());
    SetBkMode(hdc, TRANSPARENT);
    let mut x = rc.left;

    if col_num > 0 {
        SetTextColor(
            hdc,
            COLORREF(if pill != RowPill::None { fg_clr } else { CLR_MUTED }),
        );
        let mut cell = RECT {
            left: x + 2,
            top: rc.top,
            right: (x + col_num - 2).max(x + 2),
            bottom: rc.bottom,
        };
        draw_text_cached(
            hdc,
            num,
            &mut cell,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        x += col_num;
    }

    if col_mid > 0 {
        let text_left = if let Some(key) = thumb_key {
            let ty = rc.top + ((rc.bottom - rc.top) - super::thumbs::THUMB_SIZE) / 2;
            super::thumbs::draw_thumb(
                hdc,
                key,
                x + 6,
                ty,
                g.br_btn,
                g.pen_btn_border,
                th.font_normal,
                CLR_MUTED,
            );
            x + 6 + super::thumbs::THUMB_SIZE + 8
        } else {
            x + 6
        };
        let mid_y = (rc.top + rc.bottom) / 2;
        let right = (x + col_mid - 8).max(text_left);

        let _ = SelectObject(hdc, th.font_bold.into());
        SetTextColor(hdc, COLORREF(fg_clr));
        let mut top_rc = RECT {
            left: text_left,
            top: rc.top + 2,
            right,
            bottom: (mid_y + 1).max(rc.top + 4),
        };
        draw_text_cached(
            hdc,
            title,
            &mut top_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let _ = SelectObject(hdc, th.font_normal.into());
        SetTextColor(hdc, COLORREF(CLR_MUTED));
        let mut bot_rc = RECT {
            left: text_left,
            top: mid_y,
            right,
            bottom: (rc.bottom - 2).max(mid_y + 2),
        };
        draw_text_cached(
            hdc,
            artist,
            &mut bot_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        x += col_mid;
    }

    if col_time > 0 {
        SetTextColor(
            hdc,
            COLORREF(if pill != RowPill::None { fg_clr } else { CLR_MUTED }),
        );
        let mut cell = RECT {
            left: x + 2,
            top: rc.top,
            right: (x + col_time - 2).max(x + 2),
            bottom: rc.bottom,
        };
        draw_text_cached(
            hdc,
            dur,
            &mut cell,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }

    SelectObject(hdc, old_font);
    let _ = RestoreDC(hdc, saved_dc);
}

/// Fits 4 column widths into `avail_w` so `#` and `Время` can NEVER clip past the right edge
/// even if the OS scrollbar width differs from 17 px or during rapid window resizing.
#[inline]
fn fit_cols_to_width(mut cols: [i32; 4], avail_w: i32) -> [i32; 4] {
    let sum: i32 = cols.iter().sum();
    if avail_w > 0 && sum > avail_w {
        let mut excess = sum - avail_w;
        // Shrink Title first, then Artist, preserving `#` and `Время` intact whenever possible.
        for i in [2usize, 1, 0, 3] {
            let take = excess.min(cols[i]);
            cols[i] -= take;
            excess -= take;
            if excess == 0 {
                break;
            }
        }
    }
    cols
}

/// Paints a smooth 4-column track row with ZERO vertical lines slicing through the rounded highlight pill
/// and ZERO heap/GDI allocations per row!
pub unsafe fn paint_rounded_track_row(
    hdc: HDC,
    rc: &RECT,
    cols: [i32; 4],
    pill: RowPill,
    fg_clr: u32,
    cells: [&str; 4],
) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    FillRect(hdc, rc, g.br_bg);

    let fitted = fit_cols_to_width(cols, rc.right - rc.left);

    // Draw crisp 1px vertical column dividers (# | Artist | Title) without a line before Time.
    if pill == RowPill::None {
        let div_pen = SelectObject(hdc, g.pen_divider.into());
        let mut dx = rc.left;
        for i in 0..2 {
            let cw = fitted[i];
            if cw <= 0 {
                continue;
            }
            dx += cw;
            if fitted[i + 1..].iter().any(|&w| w > 0) {
                let _ = MoveToEx(hdc, dx, rc.top, None);
                let _ = LineTo(hdc, dx, rc.bottom);
            }
        }
        SelectObject(hdc, div_pen);
    }

    if pill != RowPill::None && rc.right > rc.left + 4 {
        let (br, pen) = match pill {
            RowPill::AccentRow => (g.br_accent_row, g.pen_accent_row),
            RowPill::DragActive => (g.br_btn_active, g.pen_btn_active),
            RowPill::None => unreachable!(),
        };
        let op = SelectObject(hdc, pen.into());
        let ob = SelectObject(hdc, br.into());
        let _ = RoundRect(hdc, rc.left + 1, rc.top + 1, rc.right - 1, rc.bottom - 1, 10, 10);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
    }

    let font = THEME.with(|t| t.get().font_normal);
    let old_font = SelectObject(hdc, font.into());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(fg_clr));
    let aligns = [DT_LEFT, DT_LEFT, DT_LEFT, DT_RIGHT];

    let mut x = rc.left;
    for i in 0..4 {
        let cw = fitted[i];
        if cw <= 0 {
            continue;
        }
        let (pad_l, pad_r, align) = if i == 0 {
            (1, 1, DT_CENTER)
        } else if i == 3 {
            (2, 2, DT_CENTER)
        } else {
            (6, 6, aligns[i])
        };
        let mut cell = RECT {
            left: x + pad_l,
            top: rc.top,
            right: (x + cw - pad_r).max(x + pad_l),
            bottom: rc.bottom,
        };
        draw_text_cached(
            hdc,
            cells[i],
            &mut cell,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        x += cw;
    }
    SelectObject(hdc, old_font);
}

/// Erases Win32 `DarkMode_Explorer` stray vertical column/edge lines in empty areas below items.
pub unsafe fn clear_listview_postpaint(hdc: HDC, hwnd: HWND, is_single_col: bool) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    let mut cli = RECT::default();
    if GetClientRect(hwnd, &mut cli).is_err() || cli.right <= 0 || cli.bottom <= 0 {
        return;
    }
    let edge = RECT {
        left: (cli.right - 1).max(0),
        top: 0,
        right: cli.right,
        bottom: cli.bottom,
    };
    FillRect(hdc, &edge, g.br_bg);

    let count = SendMessageW(hwnd, 0x1004 /* LVM_GETITEMCOUNT */, None, None).0 as isize;
    if count <= 0 {
        FillRect(hdc, &cli, g.br_bg);
    } else {
        // NEVER call LVM_GETITEMRECT(count - 1) on off-screen rows in a 3,000+ item virtual list
        // (16-bit coordinate wraparound can yield negative `ir.bottom` and wipe the ENTIRE list!).
        let top_idx = SendMessageW(hwnd, 0x1027 /* LVM_GETTOPINDEX */, None, None).0 as isize;
        let per_page = SendMessageW(hwnd, 0x1028 /* LVM_GETCOUNTPERPAGE */, None, None).0 as isize;
        if top_idx >= 0 && per_page > 0 && top_idx + per_page >= count {
            let mut ir = RECT::default();
            let ok = SendMessageW(
                hwnd,
                0x100E, // LVM_GETITEMRECT
                Some(WPARAM((count - 1) as usize)),
                Some(LPARAM(&mut ir as *mut _ as isize)),
            )
            .0;
            if ok != 0 && ir.bottom >= 0 && ir.bottom < cli.bottom {
                let empty = RECT {
                    left: 0,
                    top: ir.bottom,
                    right: cli.right,
                    bottom: cli.bottom,
                };
                FillRect(hdc, &empty, g.br_bg);
            }
        }
    }
    if is_single_col {
        let left_e = RECT {
            left: 0,
            top: 0,
            right: 1,
            bottom: cli.bottom,
        };
        FillRect(hdc, &left_e, g.br_bg);
    }
}

fn header_hit_divider(x: i32, cols: [i32; 4]) -> i32 {
    if is_two_line_lists() {
        return -1;
    }
    let d0 = cols[0];
    let d1 = d0 + cols[1];
    let d2 = d1 + cols[2];
    if cols[0] > 0 && (x - d0).abs() <= 5 {
        0
    } else if (x - d1).abs() <= 5 {
        1
    } else if cols[3] > 0 && (x - d2).abs() <= 5 {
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
                let start_w = match div {
                    0 => cols[0],
                    1 => cols[1],
                    2 => cols[3],
                    _ => return LRESULT(0),
                };
                SetCapture(hwnd);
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
            if div >= 0 && !is_two_line_lists() {
                let dx = ((lparam.0 & 0xFFFF) as i16 as i32) - start_x;
                let changed = APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            match div {
                                0 => {
                                    let nw = (start_w + dx).clamp(24, 96);
                                    if app.cfg.col_num_custom != nw {
                                        app.cfg.col_num_custom = nw;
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
                                    let nw = (start_w - dx).clamp(32, 120);
                                    if app.cfg.col_time_custom != nw {
                                        app.cfg.col_time_custom = nw;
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
        WM_CONTEXTMENU => {
            use windows::Win32::UI::WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyMenu, SetForegroundWindow, TrackPopupMenu,
                MF_CHECKED, MF_STRING, MF_UNCHECKED, TPM_LEFTALIGN, TPM_TOPALIGN,
            };
            let (show_num, show_time, en, main_hwnd) = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| {
                        let app = b.as_ref()?;
                        Some((app.cfg.show_col_num, app.cfg.show_col_time, app.cfg.english, app.ctrl.hwnd))
                    })
                    .unwrap_or((true, true, false, THEME.with(|t| t.get().main_hwnd)))
            });
            let s = super::i18n::tr(en);
            if let Ok(menu) = CreatePopupMenu() {
                let f_num = if show_num { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED };
                let f_time = if show_time { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED };
                let w_num = to_wide("#");
                let w_time = to_wide(s.col_time);
                let _ = AppendMenuW(menu, f_num, super::IDM_COL_NUM, windows::core::PCWSTR(w_num.as_ptr()));
                let _ = AppendMenuW(menu, f_time, super::IDM_COL_TIME, windows::core::PCWSTR(w_time.as_ptr()));
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(main_hwnd);
                let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN, pt.x, pt.y, None, main_hwnd, None);
                let _ = DestroyMenu(menu);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let g = GDI.with(|c| c.get());
            if g.initialized {
                FillRect(hdc, &rc, g.br_bg);
                let old_pen = SelectObject(hdc, g.pen_btn_border.into());
                let old_br = SelectObject(hdc, g.br_hdr.into());
                let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);

                let theme = THEME.with(|t| t.get());
                let old_font = SelectObject(hdc, theme.font_normal.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(CLR_MUTED));

                let cols = INTERACT.with(|s| s.get().col_widths);
                let en = is_english();
                let s = super::i18n::tr(en);
                let two_line = is_two_line_lists();
                let _ = SelectObject(hdc, g.pen_divider.into());
                if two_line {
                    let mid_w = cols[1] + cols[2];
                    let parts = [
                        (cols[0], "#", DT_CENTER),
                        (mid_w, s.col_title_artist, DT_LEFT),
                        (cols[3], s.col_time, DT_CENTER),
                    ];
                    let mut x = 0;
                    for (idx, &(cw, label, align)) in parts.iter().enumerate() {
                        if cw <= 0 {
                            continue;
                        }
                        let (pad_l, pad_r, cell_r, final_align) = if idx == 0 {
                            (1, 1, (x + cw - 1).max(x + 1), align)
                        } else if idx == 2 {
                            // Extend header text into the empty strip above the scrollbar so "Время" never clips!
                            (4, 2, (rc.right - 2).max(x + 4), DT_LEFT)
                        } else {
                            (6, 6, (x + cw - 6).max(x + 6), align)
                        };
                        let mut cell = RECT {
                            left: x + pad_l,
                            top: rc.top,
                            right: cell_r,
                            bottom: rc.bottom,
                        };
                        let _ = pad_r;
                        draw_text_cached(
                            hdc,
                            label,
                            &mut cell,
                            final_align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        x += cw;
                        if idx == 0 && parts[idx + 1..].iter().any(|&(w, _, _)| w > 0) {
                            let _ = MoveToEx(hdc, x, rc.top + 3, None);
                            let _ = LineTo(hdc, x, rc.bottom);
                        }
                    }
                } else {
                    let labels = ["#", s.col_artist, s.col_title, s.col_time];
                    let aligns = [DT_CENTER, DT_LEFT, DT_LEFT, DT_CENTER];

                    let mut x = 0;
                    for i in 0..4 {
                        let cw = cols[i];
                        if cw <= 0 {
                            continue;
                        }
                        let (pad_l, cell_r, final_align) = if i == 0 {
                            (1, (x + cw - 1).max(x + 1), aligns[i])
                        } else if i == 3 {
                            (4, (rc.right - 2).max(x + 4), DT_LEFT)
                        } else {
                            (6, (x + cw - 6).max(x + 6), aligns[i])
                        };
                        let mut cell = RECT {
                            left: x + pad_l,
                            top: rc.top,
                            right: cell_r,
                            bottom: rc.bottom,
                        };
                        draw_text_cached(
                            hdc,
                            labels[i],
                            &mut cell,
                            final_align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        x += cw;
                        if i < 2 && cols[i + 1..].iter().any(|&w| w > 0) {
                            let _ = MoveToEx(hdc, x, rc.top + 3, None);
                            let _ = LineTo(hdc, x, rc.bottom);
                        }
                    }
                }

                SelectObject(hdc, old_font);
                SelectObject(hdc, old_pen);
                SelectObject(hdc, old_br);
            }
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
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let g = GDI.with(|c| c.get());
            if g.initialized {
                FillRect(hdc, &rc, g.br_bg);
                if is_left || is_right {
                    // Full-height 1px hairline connecting seamlessly to the bottom player divider.
                    let op = SelectObject(hdc, g.pen_btn_border.into());
                    let x = rc.left.max(0);
                    let _ = MoveToEx(hdc, x, 0, None);
                    let _ = LineTo(hdc, x, rc.bottom);
                    SelectObject(hdc, op);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Custom pixel-accurate dark slider window procedure (Seek + Volume with built-in speaker icon).
/// Zero per-paint GDI allocations!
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
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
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
            let (was, saved_r) = INTERACT.with(|s| {
                let mut st = s.get();
                let d = (is_seek && st.seek_dragging) || (is_vol && st.vol_dragging);
                let r = if is_seek { st.seek_ratio } else { st.vol_ratio };
                if is_seek {
                    st.seek_dragging = false;
                }
                if is_vol {
                    st.vol_dragging = false;
                }
                s.set(st);
                (d, r)
            });
            if msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
                if was {
                    apply_ratio(ratio_from_x(lparam.0), true);
                }
            } else if was {
                // Commit/save cleanly even if focus/capture was stolen mid-drag
                apply_ratio(saved_r, true);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let g = GDI.with(|c| c.get());
            if g.initialized {
                FillRect(hdc, &rc, g.br_bg);

                let ratio = INTERACT.with(|s| {
                    let st = s.get();
                    if is_seek { st.seek_ratio } else { st.vol_ratio }
                });
                let cy = (rc.top + rc.bottom) / 2;

                let old_p = SelectObject(hdc, g.pen_muted_1.into());
                let old_b = SelectObject(hdc, g.br_muted.into());

                if is_vol {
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
                }

                let left = rc.left + if is_vol { 24 } else { 7 };
                let right = (rc.right - 7).max(left + 4);
                let knob_x = left + ((right - left) as f64 * ratio.clamp(0.0, 1.0)).round() as i32;

                SelectObject(hdc, g.pen_track.into());
                SelectObject(hdc, g.br_track.into());
                let _ = RoundRect(hdc, left, cy - 3, right, cy + 3, 6, 6);

                SelectObject(hdc, g.pen_accent.into());
                SelectObject(hdc, g.br_accent.into());
                if knob_x > left + 1 {
                    let _ = RoundRect(hdc, left, cy - 3, knob_x, cy + 3, 6, 6);
                }

                SelectObject(hdc, g.pen_text_1.into());
                SelectObject(hdc, g.br_text.into());
                let _ = Ellipse(hdc, knob_x - 6, cy - 6, knob_x + 6, cy + 6);

                SelectObject(hdc, old_p);
                SelectObject(hdc, old_b);
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Starts or stops the marquee timer based on setting, overflow, and window visibility.
pub unsafe fn sync_marquee_timer(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    let enabled = MARQUEE_ENABLED.with(|f| f.get());
    let main_hwnd = THEME.with(|t| t.get().main_hwnd);
    let visible = !main_hwnd.is_invalid()
        && IsWindowVisible(main_hwnd).as_bool()
        && !IsIconic(main_hwnd).as_bool();
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let cw = rc.right - rc.left;
    let ch = rc.bottom - rc.top;

    MARQUEE.with(|m| {
        let mut st = m.borrow_mut();
        let overflow = marquee_overflow(&st, cw, ch);
        let should_run = enabled && visible && cw > 10 && overflow >= MARQUEE_MIN_OVERFLOW;
        let pause = marquee_pause_for_overflow(overflow + 4);
        if should_run && !st.timer_active {
            st.offset_px = 0;
            st.dir = 1;
            st.pause_ticks = pause;
            SetTimer(Some(hwnd), MARQUEE_TIMER_ID, MARQUEE_INTERVAL_MS, None);
            st.timer_active = true;
        } else if !should_run {
            let was = st.timer_active;
            if was {
                let _ = KillTimer(Some(hwnd), MARQUEE_TIMER_ID);
                st.timer_active = false;
            }
            if st.offset_px != 0 || was {
                st.offset_px = 0;
                st.dir = 1;
                st.pause_ticks = pause;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    });
}

/// Double-buffered dark ping-pong marquee track title control (`VkMusicLiteMarquee`).
/// - Smoothly pans left only as far as needed to reveal the hidden end (zero empty gap / zero duplicate text)
/// - Pauses cleanly at both edges and glides back to start
/// - Toggleable via Settings (`cfg.marquee_title`); 0% CPU when disabled, fits, or hidden/minimized.
pub unsafe extern "system" fn marquee_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SETTEXT => {
            let res = DefWindowProcW(hwnd, msg, wparam, lparam);
            let txt = get_text(hwnd);
            let (font_bold, font_normal) = THEME.with(|t| {
                let th = t.get();
                (th.font_bold, th.font_normal)
            });
            MARQUEE.with(|m| {
                let mut st = m.borrow_mut();
                st.text_w16.clear();
                st.text_w16.extend(OsStr::new(&txt).encode_wide());
                st.title_w16.clear();
                st.artist_w16.clear();
                if let Some((artist, title)) = txt.split_once(" — ") {
                    st.has_split = true;
                    st.title_w16.extend(OsStr::new(title).encode_wide());
                    st.artist_w16.extend(OsStr::new(artist).encode_wide());
                } else {
                    st.has_split = false;
                }
                st.offset_px = 0;
                st.dir = 1;
                st.pause_ticks = MARQUEE_PAUSE_SHORT_OFF;
                if st.text_w16.is_empty() {
                    st.text_w = 0;
                    st.title_w = 0;
                    st.artist_w = 0;
                } else {
                    let hdc = windows::Win32::Graphics::Gdi::GetDC(Some(hwnd));
                    if !hdc.is_invalid() {
                        st.text_w = measure_w16(hdc, font_bold, &st.text_w16);
                        if st.has_split {
                            st.title_w = measure_w16(hdc, font_bold, &st.title_w16);
                            st.artist_w = measure_w16(hdc, font_normal, &st.artist_w16);
                        } else {
                            st.title_w = 0;
                            st.artist_w = 0;
                        }
                        windows::Win32::Graphics::Gdi::ReleaseDC(Some(hwnd), hdc);
                    }
                }
            });
            sync_marquee_timer(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            res
        }
        WM_SIZE => {
            MARQUEE.with(|m| {
                let mut st = m.borrow_mut();
                st.offset_px = 0;
                st.dir = 1;
                st.pause_ticks = MARQUEE_PAUSE_SHORT_OFF;
            });
            sync_marquee_timer(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == MARQUEE_TIMER_ID => {
            let enabled = MARQUEE_ENABLED.with(|f| f.get());
            let main_hwnd = THEME.with(|t| t.get().main_hwnd);
            let visible = !main_hwnd.is_invalid()
                && IsWindowVisible(main_hwnd).as_bool()
                && !IsIconic(main_hwnd).as_bool();
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let cw = rc.right - rc.left;
            let ch = rc.bottom - rc.top;

            let mut need_kill = false;
            let mut need_paint = false;
            MARQUEE.with(|m| {
                let mut st = m.borrow_mut();
                let overflow = marquee_overflow(&st, cw, ch);
                let max_off = (overflow + 4).max(0);
                let pause = marquee_pause_for_overflow(max_off);
                if !enabled || !visible || cw <= 10 || overflow < MARQUEE_MIN_OVERFLOW {
                    st.offset_px = 0;
                    st.dir = 1;
                    st.pause_ticks = pause;
                    st.timer_active = false;
                    need_kill = true;
                    need_paint = true;
                    return;
                }
                if st.pause_ticks > 0 {
                    st.pause_ticks -= 1;
                } else {
                    st.offset_px = (st.offset_px + st.dir).clamp(0, max_off);
                    if st.offset_px >= max_off {
                        st.dir = -1;
                        st.pause_ticks = pause;
                    } else if st.offset_px <= 0 {
                        st.dir = 1;
                        st.pause_ticks = pause;
                    }
                    need_paint = true;
                }
            });
            if need_kill {
                let _ = KillTimer(Some(hwnd), MARQUEE_TIMER_ID);
            }
            if need_paint {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let cw = (rc.right - rc.left).max(1);
            let ch = (rc.bottom - rc.top).max(1);
            let g = GDI.with(|c| c.get());
            let (font_bold, font_normal) = THEME.with(|t| {
                let th = t.get();
                (th.font_bold, th.font_normal)
            });
            let marquee_on = MARQUEE_ENABLED.with(|f| f.get());

            if g.initialized {
                MARQUEE.with(|m| {
                    let mut st = m.borrow_mut();
                    if st.mem_dc.is_invalid() {
                        st.mem_dc = CreateCompatibleDC(Some(hdc));
                    }
                    if st.buf_w != cw || st.buf_h != ch || st.mem_bmp.is_invalid() {
                        if !st.mem_bmp.is_invalid() {
                            let _ = DeleteObject(st.mem_bmp.into());
                        }
                        st.mem_bmp = CreateCompatibleBitmap(hdc, cw, ch);
                        st.buf_w = cw;
                        st.buf_h = ch;
                    }
                    let old_bmp = SelectObject(st.mem_dc, st.mem_bmp.into());
                    let fill_rc = RECT {
                        left: 0,
                        top: 0,
                        right: cw,
                        bottom: ch,
                    };
                    FillRect(st.mem_dc, &fill_rc, g.br_bg);
                    let old_font = SelectObject(st.mem_dc, font_bold.into());
                    SetBkMode(st.mem_dc, TRANSPARENT);

                    if ch >= MARQUEE_STACKED_MIN_H && st.has_split {
                        let draw_line = |dc: HDC,
                                         buf: &mut Vec<u16>,
                                         line_w: i32,
                                         top: i32,
                                         bottom: i32,
                                         off_px: i32| {
                            if buf.is_empty() {
                                return;
                            }
                            if line_w - cw < MARQUEE_MIN_OVERFLOW || !marquee_on {
                                let mut trc = RECT {
                                    left: 0,
                                    top,
                                    right: cw,
                                    bottom,
                                };
                                DrawTextW(
                                    dc,
                                    buf,
                                    &mut trc,
                                    DT_LEFT
                                        | DT_VCENTER
                                        | DT_SINGLELINE
                                        | DT_END_ELLIPSIS
                                        | DT_NOPREFIX,
                                );
                            } else {
                                let max_l = (line_w - cw + 4).max(0);
                                let x = -off_px.clamp(0, max_l);
                                let mut trc = RECT {
                                    left: x,
                                    top,
                                    right: x + line_w + 4,
                                    bottom,
                                };
                                DrawTextW(
                                    dc,
                                    buf,
                                    &mut trc,
                                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                            }
                        };
                        let off = st.offset_px;
                        let title_w = st.title_w;
                        let artist_w = st.artist_w;
                        let mid = (ch / 2).clamp(20, (ch - 18).max(20));

                        SetTextColor(st.mem_dc, COLORREF(CLR_TEXT));
                        draw_line(st.mem_dc, &mut st.title_w16, title_w, 1, mid, off);

                        let _ = SelectObject(st.mem_dc, font_normal.into());
                        SetTextColor(st.mem_dc, COLORREF(CLR_MUTED));
                        draw_line(st.mem_dc, &mut st.artist_w16, artist_w, mid, ch - 1, off);
                    } else if !st.text_w16.is_empty() {
                        SetTextColor(st.mem_dc, COLORREF(CLR_TEXT));
                        if st.text_w - cw < MARQUEE_MIN_OVERFLOW || !marquee_on {
                            let mut trc = fill_rc;
                            DrawTextW(
                                st.mem_dc,
                                &mut st.text_w16,
                                &mut trc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        } else {
                            let x = -st.offset_px;
                            let mut trc = RECT {
                                left: x,
                                top: 0,
                                right: x + st.text_w + 4,
                                bottom: ch,
                            };
                            DrawTextW(
                                st.mem_dc,
                                &mut st.text_w16,
                                &mut trc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }

                    SelectObject(st.mem_dc, old_font);
                    let _ = BitBlt(hdc, 0, 0, cw, ch, Some(st.mem_dc), 0, 0, SRCCOPY);
                    SelectObject(st.mem_dc, old_bmp);
                });
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DESTROY => {
            let active = MARQUEE.with(|m| {
                let mut st = m.borrow_mut();
                let a = st.timer_active;
                st.timer_active = false;
                a
            });
            if active {
                let _ = KillTimer(Some(hwnd), MARQUEE_TIMER_ID);
            }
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

            let theme = THEME.with(|t| t.get());
            if theme.cover_bmp != 0 {
                let g = GDI.with(|c| c.get());
                if g.initialized {
                    FillRect(hdc, &rc, g.br_bg);
                }
                let mem = if !g.cover_mem_dc.is_invalid() {
                    g.cover_mem_dc
                } else {
                    let ndc = CreateCompatibleDC(Some(hdc));
                    if !ndc.is_invalid() {
                        let mut g2 = g;
                        g2.cover_mem_dc = ndc;
                        GDI.with(|c| c.set(g2));
                    }
                    ndc
                };
                if !mem.is_invalid() {
                    let hbmp = HBITMAP(theme.cover_bmp as *mut _);
                    let old = SelectObject(mem, hbmp.into());
                    super::thumbs::alpha_blend_48(hdc, mem, 0, 0);
                    SelectObject(mem, old);
                }
            } else {
                let g = GDI.with(|c| c.get());
                if g.initialized {
                    let op = SelectObject(hdc, g.pen_divider.into());
                    let ob = SelectObject(hdc, g.br_hdr.into());
                    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 6, 6);
                    SelectObject(hdc, op);
                    SelectObject(hdc, ob);
                }
                let old_font = SelectObject(hdc, theme.font_normal.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(CLR_MUTED));
                draw_text_cached(
                    hdc,
                    "♪",
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
                SelectObject(hdc, old_font);
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Draws dark rounded buttons using cached GDI handles (0 per-draw kernel GDI allocations!).
pub unsafe fn draw_dark_button(dis: &DRAWITEMSTRUCT) {
    let g = GDI.with(|c| c.get());
    if !g.initialized {
        return;
    }
    let id = dis.CtlID as usize;
    let is_pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;
    let is_disabled = (dis.itemState.0 & ODS_DISABLED.0) != 0;

    if id == ID_BTN_CLEAR_SEARCH || id == ID_BTN_CLEAR_QUEUE_SEARCH {
        FillRect(dis.hDC, &dis.rcItem, g.br_edit);
        let cx = (dis.rcItem.left + dis.rcItem.right) / 2;
        let cy = (dis.rcItem.top + dis.rcItem.bottom) / 2;
        let r = if id == ID_BTN_CLEAR_SEARCH { 4 } else { 3 };
        let pen = if is_pressed { g.pen_text_2 } else { g.pen_muted_2 };
        let op = SelectObject(dis.hDC, pen.into());
        let _ = MoveToEx(dis.hDC, cx - r, cy - r, None);
        let _ = LineTo(dis.hDC, cx + r + 1, cy + r + 1);
        let _ = MoveToEx(dis.hDC, cx + r, cy - r, None);
        let _ = LineTo(dis.hDC, cx - r - 1, cy + r + 1);
        SelectObject(dis.hDC, op);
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

    let fill_br = if is_disabled {
        g.br_bg
    } else if is_pressed {
        g.br_btn_press
    } else if is_accent {
        g.br_btn_active
    } else {
        g.br_btn
    };
    let border_pen = if is_accent {
        g.pen_accent
    } else {
        g.pen_btn_border
    };
    let fg_clr = if is_disabled { CLR_MUTED } else { CLR_TEXT };
    let ipen = if is_disabled { g.pen_muted_2 } else { g.pen_text_2 };
    let ipen1 = if is_disabled { g.pen_muted_1 } else { g.pen_text_1 };
    let ibrush = if is_disabled { g.br_muted } else { g.br_text };

    FillRect(dis.hDC, &dis.rcItem, g.br_bg);
    let old_p = SelectObject(dis.hDC, border_pen.into());
    let old_b = SelectObject(dis.hDC, fill_br.into());
    let _ = RoundRect(
        dis.hDC,
        dis.rcItem.left,
        dis.rcItem.top,
        dis.rcItem.right,
        dis.rcItem.bottom,
        8,
        8,
    );
    SelectObject(dis.hDC, old_p);
    SelectObject(dis.hDC, old_b);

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
                    let tooth_r = 7.0f32;
                    let ir = 5;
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
                    SelectObject(dis.hDC, ipen.into());
                    SelectObject(dis.hDC, fill_br.into());
                    let _ = Ellipse(dis.hDC, cx - ir, cy - ir, cx + ir + 1, cy + ir + 1);
                }
                ID_BTN_LIB_ACTION => {
                    if cur_in_lib {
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
        }
        _ => {
            let txt = get_text(dis.hwndItem);
            SetBkMode(dis.hDC, TRANSPARENT);
            SetTextColor(dis.hDC, COLORREF(fg_clr));
            let mut rc = dis.rcItem;
            draw_text_cached(
                dis.hDC,
                &txt,
                &mut rc,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
}
