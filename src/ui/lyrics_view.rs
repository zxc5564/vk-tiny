//! Shared double-buffered Lyrics view powering BOTH:
//! 1) Inline wide panel (`VkMusicLiteLyricsPanel`) replacing playlists + tracks while keeping Queue.
//! 2) Separate compact popup window (`VkMusicLiteLyricsWnd`) opened beside the player in narrow/mini mode.
//!
//! Features:
//! - Auto + manual source switcher (`Авто`, `lrc.red`, `LRCLIB`, `VK`) with instant disk cache
//! - Line-synced LRC highlighting + enhanced word-by-word karaoke (`lrc.red`)
//! - Click any synced line to seek playback directly to its timestamp
//! - Smooth eased auto-scroll with mouse-wheel pause & floating "↓ К текущей строке" pill
//! - Custom 2-field query edit dialog (`Исполнитель` + `Название`) & 1-click clipboard copy

use super::{
    aa_icons, current_dpi, dpi_scale, get_text, set_text, to_wide, APP, CLR_BG, CLR_BTN_BG,
    CLR_BTN_BORDER, CLR_EDIT_BG, CLR_HDR_BG, CLR_MUTED, CLR_TEXT, THEME,
};
use crate::config;
use crate::lyrics::{self, LyricsData, LyricsSource};
use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, EnumDisplaySettingsW,
    ExtTextOutW, FillRect, GetMonitorInfoW, GetTextExtentPoint32W, GetTextMetricsW, InvalidateRect,
    MonitorFromWindow, RoundRect, SelectObject, SetBkColor, SetBkMode, SetTextColor, UpdateWindow,
    CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH, DEVMODEW, DRAW_TEXT_FORMAT, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, ENUM_CURRENT_SETTINGS,
    ETO_CLIPPED, FF_SWISS, FONT_CLIP_PRECISION, FW_BOLD, FW_NORMAL, HBITMAP, HBRUSH, HDC, HFONT,
    HPEN, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    PS_SOLID, SRCCOPY, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetMessageW, GetWindowRect, IsDialogMessageW, IsWindow,
    IsWindowVisible, LoadCursorW, LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, TrackPopupMenu,
    TranslateMessage, UnregisterClassW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW,
    ES_AUTOHSCROLL, HMENU, IDC_ARROW, IDC_HAND, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    MINMAXINFO, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOW, TPM_LEFTALIGN, TPM_RETURNCMD,
    TPM_TOPALIGN, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN,
    WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_PAINT, WM_QUIT,
    WM_SETFONT, WM_SIZE, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const PANEL_CLASS: PCWSTR = w!("VkMusicLiteLyricsPanel");
const POPUP_CLASS: PCWSTR = w!("VkMusicLiteLyricsWnd");
const QUERY_DLG_CLASS: PCWSTR = w!("VkMusicLiteLyricsQueryDlg");

const WM_APP_LYRICS_DONE: u32 = 0x8000 + 40;
const WM_APP_LYRICS_TICK: u32 = 0x8000 + 41;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_DPICHANGED: u32 = 0x02E0;
const VK_ESCAPE: usize = 0x1B;
const VK_C: usize = 0x43;

const POPUP_LOGICAL_W: i32 = 380;
const POPUP_LOGICAL_H: i32 = 520;
const HDR_LOGICAL_H: i32 = 44;

const ID_Q_ARTIST: usize = 701;
const ID_Q_TITLE: usize = 702;
const ID_Q_OK: usize = 703;
const ID_Q_CANCEL: usize = 704;

const IDM_SRC_AUTO: usize = 1;
const IDM_SRC_LRCRED: usize = 2;
const IDM_SRC_LRCLIB: usize = 3;
const IDM_SRC_VK: usize = 4;
const IDM_ACT_COPY: usize = 12;

#[link(name = "user32")]
extern "system" {
    fn AdjustWindowRectExForDpi(
        lp_rect: *mut RECT,
        dw_style: u32,
        b_menu: i32,
        dw_ex_style: u32,
        dpi: u32,
    ) -> i32;
    fn OpenClipboard(hwnd_new_owner: HWND) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
    fn GetKeyState(n_virt_key: i32) -> i16;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
    fn GlobalLock(hmem: isize) -> *const u16;
    fn GlobalUnlock(hmem: isize) -> i32;
    fn GlobalFree(hmem: isize) -> isize;
    fn CreateWaitableTimerExW(
        lp_timer_attributes: *const std::ffi::c_void,
        lp_timer_name: *const u16,
        dw_flags: u32,
        dw_desired_access: u32,
    ) -> isize;
    fn CreateWaitableTimerW(
        lp_timer_attributes: *const std::ffi::c_void,
        b_manual_reset: i32,
        lp_timer_name: *const u16,
    ) -> isize;
    fn SetWaitableTimer(
        h_timer: isize,
        lp_due_time: *const i64,
        l_period: i32,
        pfn_completion_routine: *const std::ffi::c_void,
        lp_arg: *const std::ffi::c_void,
        f_resume: i32,
    ) -> i32;
    fn WaitForSingleObject(h_handle: isize, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: isize) -> i32;
}

const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
const WAIT_INFINITE: u32 = 0xFFFF_FFFF;

const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;
const VK_CONTROL: i32 = 0x11;

#[derive(Clone, Default, PartialEq, Eq)]
struct TrackMeta {
    owner_id: i64,
    track_id: i64,
    artist: String,
    title: String,
    duration_sec: u32,
}

#[derive(Clone)]
struct FetchResult {
    gen: u64,
    key: (i64, i64),
    source: LyricsSource,
    res: Result<LyricsData, String>,
}

/// Pre-laid-out wrapped line (recomputed only on width / DPI / lyrics change).
#[derive(Clone)]
struct WrappedWordRun {
    x: i32,
    y: i32,
    w: i32,
    trim_w: i32,
    start_ms: u64,
    end_ms: u64,
    utf16: Vec<u16>,
}

/// Pre-laid-out inactive line (recomputed only on width / DPI / lyrics change).
#[derive(Clone)]
struct LineLayout {
    line_idx: usize,
    y: i32,
    h: i32,
    plain_utf16: Vec<Vec<u16>>,
}

#[derive(Default)]
struct SurfaceBuf {
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    buf_w: i32,
    buf_h: i32,
    dpi: u32,
    font_norm: HFONT,
    font_active: HFONT,
    font_bold: HFONT,
    font_small: HFONT,
    font_norm_h: i32,
    font_active_h: i32,
    close_dc: HDC,
    close_bmp: HBITMAP,
    close_sz: i32,
    br_bg: HBRUSH,
    br_hdr: HBRUSH,
    br_btn: HBRUSH,
    br_sb: HBRUSH,
    pen_border: HPEN,
    pen_sb: HPEN,
    accent_key: (u32, u32, u32),
    br_accent_row: HBRUSH,
    br_accent: HBRUSH,
    br_btn_active: HBRUSH,
    pen_accent_row: HPEN,
    pen_accent: HPEN,
}

impl SurfaceBuf {
    fn ensure_static_gdi(&mut self) {
        unsafe {
            if self.br_bg.is_invalid() {
                self.br_bg = CreateSolidBrush(COLORREF(CLR_BG));
            }
            if self.br_hdr.is_invalid() {
                self.br_hdr = CreateSolidBrush(COLORREF(CLR_HDR_BG));
            }
            if self.br_btn.is_invalid() {
                self.br_btn = CreateSolidBrush(COLORREF(CLR_BTN_BG));
            }
            if self.br_sb.is_invalid() {
                self.br_sb = CreateSolidBrush(COLORREF(0x004A4D59));
            }
            if self.pen_border.is_invalid() {
                self.pen_border = CreatePen(PS_SOLID, 1, COLORREF(CLR_BTN_BORDER));
            }
            if self.pen_sb.is_invalid() {
                self.pen_sb = CreatePen(PS_SOLID, 1, COLORREF(0x004A4D59));
            }
        }
    }

    fn ensure_accent_gdi(&mut self, accent: u32, accent_row: u32, btn_active: u32) {
        let key = (accent, accent_row, btn_active);
        if self.accent_key == key && !self.br_accent_row.is_invalid() {
            return;
        }
        self.free_accent_gdi();
        unsafe {
            self.br_accent_row = CreateSolidBrush(COLORREF(accent_row));
            self.br_accent = CreateSolidBrush(COLORREF(accent));
            self.br_btn_active = CreateSolidBrush(COLORREF(btn_active));
            self.pen_accent_row = CreatePen(PS_SOLID, 1, COLORREF(accent_row));
            self.pen_accent = CreatePen(PS_SOLID, 1, COLORREF(accent));
        }
        self.accent_key = key;
    }

    fn free_accent_gdi(&mut self) {
        unsafe {
            for b in [
                &mut self.br_accent_row,
                &mut self.br_accent,
                &mut self.br_btn_active,
            ] {
                if !b.is_invalid() {
                    let _ = DeleteObject((*b).into());
                    *b = HBRUSH::default();
                }
            }
            for p in [&mut self.pen_accent_row, &mut self.pen_accent] {
                if !p.is_invalid() {
                    let _ = DeleteObject((*p).into());
                    *p = HPEN::default();
                }
            }
        }
        self.accent_key = (u32::MAX, u32::MAX, u32::MAX);
    }

    fn ensure_close_icon(&mut self, hdc: HDC, dpi: u32) -> (HDC, i32) {
        let close_sz = dpi_scale(24, dpi);
        if self.close_sz == close_sz && !self.close_dc.is_invalid() && !self.close_bmp.is_invalid() {
            return (self.close_dc, close_sz);
        }
        self.free_close_icon();
        let s = (dpi as f32 / 96.0).clamp(1.0, 3.0);
        let lcx = close_sz as f32 * 0.5;
        let lcy = close_sz as f32 * 0.5;
        unsafe {
            let dc = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, close_sz.max(1), close_sz.max(1));
            SelectObject(dc, bmp.into());
            aa_icons::render_to_dc(dc, 0, 0, close_sz, close_sz, |cv| {
                cv.clear(CLR_HDR_BG);
                cv.blend_sdf(CLR_MUTED, |x, y| {
                    let r = 3.8 * s;
                    aa_icons::sd_segment(x, y, lcx - r, lcy - r, lcx + r, lcy + r)
                        .min(aa_icons::sd_segment(x, y, lcx + r, lcy - r, lcx - r, lcy + r))
                        - 0.85 * s
                });
            });
            self.close_dc = dc;
            self.close_bmp = bmp;
            self.close_sz = close_sz;
            (dc, close_sz)
        }
    }

    fn free_close_icon(&mut self) {
        unsafe {
            if !self.close_bmp.is_invalid() {
                let _ = DeleteObject(self.close_bmp.into());
                self.close_bmp = HBITMAP::default();
            }
            if !self.close_dc.is_invalid() {
                let _ = DeleteDC(self.close_dc);
                self.close_dc = HDC::default();
            }
            self.close_sz = 0;
        }
    }

    fn free_static_gdi(&mut self) {
        unsafe {
            for b in [&mut self.br_bg, &mut self.br_hdr, &mut self.br_btn, &mut self.br_sb] {
                if !b.is_invalid() {
                    let _ = DeleteObject((*b).into());
                    *b = HBRUSH::default();
                }
            }
            for p in [&mut self.pen_border, &mut self.pen_sb] {
                if !p.is_invalid() {
                    let _ = DeleteObject((*p).into());
                    *p = HPEN::default();
                }
            }
        }
        self.free_accent_gdi();
    }

    fn ensure_fonts(&mut self, dpi: u32) {
        if self.dpi == dpi && !self.font_norm.is_invalid() {
            return;
        }
        self.free_fonts();
        let make = |pt: i32, weight: i32| unsafe {
            let h = -dpi_scale(pt, dpi);
            CreateFontW(
                h,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                FONT_CLIP_PRECISION(0),
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32 | FF_SWISS.0 as u32,
                w!("Segoe UI"),
            )
        };
        self.font_norm = make(15, FW_NORMAL.0 as i32);
        self.font_active = make(18, FW_BOLD.0 as i32);
        self.font_bold = make(13, FW_BOLD.0 as i32);
        self.font_small = make(11, FW_NORMAL.0 as i32);
        self.dpi = dpi;
        self.font_norm_h = 0;
        self.font_active_h = 0;
    }

    fn ensure_font_metrics(&mut self, hdc: HDC) {
        if self.font_norm_h > 0 && self.font_active_h > 0 {
            return;
        }
        let measure = |f: HFONT, fallback: i32| unsafe {
            let old = SelectObject(hdc, f.into());
            let mut tm = TEXTMETRICW::default();
            let ok = GetTextMetricsW(hdc, &mut tm).as_bool();
            SelectObject(hdc, old);
            if ok && tm.tmHeight > 0 {
                tm.tmHeight
            } else {
                fallback
            }
        };
        self.font_norm_h = measure(self.font_norm, dpi_scale(15, self.dpi));
        self.font_active_h = measure(self.font_active, dpi_scale(18, self.dpi));
    }

    fn ensure_backbuf(&mut self, hdc: HDC, w: i32, h: i32) {
        if self.buf_w == w
            && self.buf_h == h
            && !self.mem_dc.is_invalid()
            && !self.mem_bmp.is_invalid()
        {
            return;
        }
        self.free_backbuf();
        unsafe {
            let dc = CreateCompatibleDC(Some(hdc));
            let bmp = CreateCompatibleBitmap(hdc, w.max(1), h.max(1));
            SelectObject(dc, bmp.into());
            self.mem_dc = dc;
            self.mem_bmp = bmp;
            self.buf_w = w;
            self.buf_h = h;
        }
    }

    fn free_fonts(&mut self) {
        unsafe {
            for f in [
                &mut self.font_norm,
                &mut self.font_active,
                &mut self.font_bold,
                &mut self.font_small,
            ] {
                if !f.is_invalid() {
                    let _ = DeleteObject((*f).into());
                    *f = HFONT::default();
                }
            }
        }
    }

    fn free_backbuf(&mut self) {
        unsafe {
            if !self.mem_bmp.is_invalid() {
                let _ = DeleteObject(self.mem_bmp.into());
                self.mem_bmp = HBITMAP::default();
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
            self.buf_w = 0;
            self.buf_h = 0;
        }
    }
}

impl Drop for SurfaceBuf {
    fn drop(&mut self) {
        self.free_close_icon();
        self.free_static_gdi();
        self.free_backbuf();
        self.free_fonts();
    }
}

#[derive(Clone, Copy, Default)]
struct HitRects {
    src_btn: RECT,
    close_btn: RECT,
    retry_btn: RECT,
    edit_btn: RECT,
    snap_btn: RECT,
    body_rc: RECT,
    sb_track: RECT,
    sb_thumb: RECT,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoadState {
    Idle,
    Loading,
    Ready,
    Error,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PaintSig {
    hwnd: isize,
    w: i32,
    h: i32,
    sy: i32,
    active_line: Option<usize>,
    hover_line: Option<usize>,
    data_ver: u64,
    load_state: u8,
    accent: u32,
    scroll_paused: bool,
    source: u8,
    english: bool,
    content_h: i32,
}

#[derive(Clone, Default)]
struct HeaderCache {
    key: (u64, u8, u8, bool, u32), // (data_ver, load_state, source, english, dpi)
    src_label: String,
    src_w: i32,
    title: String,
    sub: String,
}

struct LyricsState {
    panel_hwnd: HWND,
    popup_hwnd: HWND,
    owner_hwnd: HWND,
    english: bool,
    source: LyricsSource,
    track: Option<TrackMeta>,
    custom_artist: Option<String>,
    custom_title: Option<String>,
    data: Option<LyricsData>,
    load_state: LoadState,
    error_msg: String,
    active_line: Option<usize>,
    active_word: Option<usize>,
    hover_line: Option<usize>,
    scroll_y: f32,
    scroll_from: f32,
    target_scroll_y: f32,
    scroll_anim_start: Option<Instant>,
    scroll_anim_dur: f32,
    last_pos_ms: u64,
    last_pos_at: Option<Instant>,
    content_h: i32,
    user_scroll_until: Option<Instant>,
    sb_dragging: bool,
    sb_drag_off_y: i32,
    menu_closed_at: Option<Instant>,
    layouts: Vec<LineLayout>,
    layout_key: (i32, u32, u64), // (body_w, dpi, data_ver) — NEVER rebuilds whole song on line change!
    active_runs_key: (i32, u32, u64, Option<usize>),
    active_word_runs: Vec<WrappedWordRun>,
    active_plain_u16: Vec<Vec<u16>>,
    active_extra_h: i32,
    active_line_h: i32,
    data_ver: u64,
    monitor_hwnd_key: isize,
    last_mon: isize,
    monitor_hz: u32,
    primary_hz: u32,
    pacer_hwnd: HWND,
    pacer_ns: u64,
    pacer_dwm_div: u32,
    dirty_sweep_only: bool,
    last_paint_sig: PaintSig,
    last_sweep_sig: (Option<usize>, Option<usize>, i32),
    last_active_inner_rc: RECT,
    last_active_origin: (i32, i32), // (pad_x, top)
    hdr_cache: HeaderCache,
    panel_buf: SurfaceBuf,
    popup_buf: SurfaceBuf,
    panel_hits: HitRects,
    popup_hits: HitRects,
}

impl Default for LyricsState {
    fn default() -> Self {
        Self {
            panel_hwnd: HWND::default(),
            popup_hwnd: HWND::default(),
            owner_hwnd: HWND::default(),
            english: false,
            source: LyricsSource::Auto,
            track: None,
            custom_artist: None,
            custom_title: None,
            data: None,
            load_state: LoadState::Idle,
            error_msg: String::new(),
            active_line: None,
            active_word: None,
            hover_line: None,
            scroll_y: 0.0,
            scroll_from: 0.0,
            target_scroll_y: 0.0,
            scroll_anim_start: None,
            scroll_anim_dur: 0.24,
            last_pos_ms: 0,
            last_pos_at: None,
            content_h: 0,
            user_scroll_until: None,
            sb_dragging: false,
            sb_drag_off_y: 0,
            menu_closed_at: None,
            layouts: Vec::new(),
            layout_key: (0, 0, 0),
            active_runs_key: (0, 0, 0, None),
            active_word_runs: Vec::new(),
            active_plain_u16: Vec::new(),
            active_extra_h: 0,
            active_line_h: 0,
            data_ver: 0,
            monitor_hwnd_key: 0,
            last_mon: 0,
            monitor_hz: 60,
            primary_hz: 60,
            pacer_hwnd: HWND::default(),
            pacer_ns: 0,
            pacer_dwm_div: 0,
            dirty_sweep_only: false,
            last_paint_sig: PaintSig::default(),
            last_sweep_sig: (None, None, -1),
            last_active_inner_rc: RECT::default(),
            last_active_origin: (0, 0),
            hdr_cache: HeaderCache::default(),
            panel_buf: SurfaceBuf::default(),
            popup_buf: SurfaceBuf::default(),
            panel_hits: HitRects::default(),
            popup_hits: HitRects::default(),
        }
    }
}

struct PacerInner {
    shutdown: bool,
    target_hwnd: isize,
    interval_ns: u64,
    dwm_div: u32,
}

struct PacerControl {
    state: Mutex<PacerInner>,
    cv: Condvar,
    tick_pending: AtomicBool,
    thread: Mutex<Option<thread::JoinHandle<()>>>,
}

static PACER: OnceLock<PacerControl> = OnceLock::new();

fn pacer() -> &'static PacerControl {
    PACER.get_or_init(|| PacerControl {
        state: Mutex::new(PacerInner {
            shutdown: false,
            target_hwnd: 0,
            interval_ns: 0,
            dwm_div: 0,
        }),
        cv: Condvar::new(),
        tick_pending: AtomicBool::new(false),
        thread: Mutex::new(None),
    })
}

fn ensure_pacer_thread() {
    let p = pacer();
    let mut th = p.thread.lock().unwrap_or_else(|e| e.into_inner());
    if th.is_some() {
        return;
    }
    let handle = thread::Builder::new()
        .name("vk-lyr-pacer".into())
        .spawn(|| {
            let timer = unsafe {
                let hi = CreateWaitableTimerExW(
                    std::ptr::null(),
                    std::ptr::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                );
                if hi != 0 {
                    hi
                } else {
                    CreateWaitableTimerW(std::ptr::null(), 0, std::ptr::null())
                }
            };
            let p = pacer();
            let mut next_due: Option<Instant> = None;
            loop {
                let (hwnd_raw, interval_ns, dwm_div) = {
                    let mut guard = p.state.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if guard.shutdown {
                            if timer != 0 {
                                unsafe {
                                    let _ = CloseHandle(timer);
                                }
                            }
                            return;
                        }
                        if guard.interval_ns > 0 && guard.target_hwnd != 0 {
                            break (guard.target_hwnd, guard.interval_ns, guard.dwm_div);
                        }
                        next_due = None;
                        guard = p.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                    }
                };
                let mut used_dwm = false;
                if dwm_div >= 1 {
                    used_dwm = true;
                    next_due = None;
                    for _ in 0..dwm_div {
                        if unsafe { DwmFlush().is_err() } {
                            used_dwm = false;
                            break;
                        }
                        let g = p.state.lock().unwrap_or_else(|e| e.into_inner());
                        if g.shutdown || g.interval_ns == 0 || g.target_hwnd != hwnd_raw || g.dwm_div != dwm_div {
                            break;
                        }
                    }
                }
                if !used_dwm {
                    let step = Duration::from_nanos(interval_ns);
                    let now = Instant::now();
                    let due = match next_due {
                        Some(prev) if prev + step > now => prev + step,
                        _ => now + step,
                    };
                    next_due = Some(due);
                    let wait_dur = due.saturating_duration_since(now);
                    if !wait_dur.is_zero() {
                        if timer != 0 {
                            let due_100ns = -((wait_dur.as_nanos() / 100).max(1) as i64);
                            let armed = unsafe {
                                SetWaitableTimer(
                                    timer,
                                    &due_100ns,
                                    0,
                                    std::ptr::null(),
                                    std::ptr::null(),
                                    0,
                                ) != 0
                            };
                            if armed {
                                unsafe {
                                    let _ = WaitForSingleObject(timer, WAIT_INFINITE);
                                }
                            } else {
                                thread::sleep(wait_dur);
                            }
                        } else {
                            thread::sleep(wait_dur);
                        }
                    }
                }
                let still_active = {
                    let g = p.state.lock().unwrap_or_else(|e| e.into_inner());
                    !g.shutdown && g.interval_ns > 0 && g.target_hwnd == hwnd_raw
                };
                if still_active && !p.tick_pending.swap(true, Ordering::AcqRel) {
                    let ok = unsafe {
                        PostMessageW(
                            Some(HWND(hwnd_raw as *mut _)),
                            WM_APP_LYRICS_TICK,
                            WPARAM(0),
                            LPARAM(0),
                        )
                        .is_ok()
                    };
                    if !ok {
                        p.tick_pending.store(false, Ordering::Release);
                    }
                }
            }
        })
        .ok();
    *th = handle;
}

fn pacer_set(target_hwnd: isize, interval_ns: u64, dwm_div: u32) {
    if interval_ns > 0 && target_hwnd != 0 {
        ensure_pacer_thread();
    } else if PACER.get().is_none() {
        return;
    }
    let p = pacer();
    if interval_ns == 0 || target_hwnd == 0 {
        p.tick_pending.store(false, Ordering::Release);
    }
    let mut g = p.state.lock().unwrap_or_else(|e| e.into_inner());
    if g.target_hwnd == target_hwnd && g.interval_ns == interval_ns && g.dwm_div == dwm_div {
        return;
    }
    g.target_hwnd = target_hwnd;
    g.interval_ns = interval_ns;
    g.dwm_div = dwm_div;
    p.cv.notify_all();
}

fn pacer_shutdown() {
    let Some(p) = PACER.get() else {
        return;
    };
    {
        let mut g = p.state.lock().unwrap_or_else(|e| e.into_inner());
        g.shutdown = true;
        g.target_hwnd = 0;
        g.interval_ns = 0;
        g.dwm_div = 0;
        p.cv.notify_all();
    }
    if let Some(h) = p.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = h.join();
    }
}

fn detect_monitor_hz(hwnd: HWND) -> (isize, u32, u32) {
    let query_hz = |dev: PCWSTR| -> u32 {
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if unsafe { EnumDisplaySettingsW(dev, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() }
            && dm.dmDisplayFrequency >= 24
        {
            dm.dmDisplayFrequency.clamp(30, 240)
        } else {
            60
        }
    };
    let primary_hz = query_hz(PCWSTR::null());
    if hwnd.is_invalid() {
        return (0, primary_hz, primary_hz);
    }
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return (0, primary_hz, primary_hz);
        }
        let mut mix = MONITORINFOEXW::default();
        mix.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(hmon, &mut mix.monitorInfo).as_bool() {
            return (hmon.0 as isize, primary_hz, primary_hz);
        }
        let mon_hz = query_hz(PCWSTR(mix.szDevice.as_ptr()));
        (hmon.0 as isize, mon_hz, primary_hz)
    }
}

fn update_monitor_hz_if_moved(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    let changed = LYR.with(|l| {
        let mut st = l.borrow_mut();
        let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }.0 as isize;
        let hk = hwnd.0 as isize;
        if hmon == st.last_mon && hk == st.monitor_hwnd_key {
            return false;
        }
        let (mon, hz, primary_hz) = detect_monitor_hz(hwnd);
        let hz_changed = hz != st.monitor_hz || primary_hz != st.primary_hz;
        st.monitor_hwnd_key = hk;
        st.last_mon = mon;
        st.monitor_hz = hz;
        st.primary_hz = primary_hz;
        hz_changed
    });
    if changed {
        sync_timer_now();
    }
}

pub fn notify_monitor_changed() {
    let h = LYR.with(|l| l.borrow().panel_hwnd);
    if !h.is_invalid() && unsafe { IsWindowVisible(h).as_bool() } {
        update_monitor_hz_if_moved(h);
    }
}

static FETCH_GEN: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static LYR: RefCell<LyricsState> = RefCell::new(LyricsState::default());
    static PANEL_CLASS_OK: Cell<bool> = const { Cell::new(false) };
    static POPUP_CLASS_OK: Cell<bool> = const { Cell::new(false) };
    static QUERY_CLASS_OK: Cell<bool> = const { Cell::new(false) };
    static QUERY_DLG_OUT: RefCell<Option<(String, String)>> = const { RefCell::new(None) };
}

fn ensure_panel_class(hinst: HINSTANCE) {
    if PANEL_CLASS_OK.with(|c| c.get()) {
        return;
    }
    unsafe {
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(panel_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PANEL_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&wc) != 0 {
            PANEL_CLASS_OK.with(|c| c.set(true));
        }
    }
}

fn ensure_popup_class(hinst: HINSTANCE) {
    if POPUP_CLASS_OK.with(|c| c.get()) {
        return;
    }
    unsafe {
        let icon = LoadIconW(Some(hinst), PCWSTR(1 as *const u16)).unwrap_or_default();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(popup_wnd_proc),
            hInstance: hinst,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: POPUP_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&wc) != 0 {
            POPUP_CLASS_OK.with(|c| c.set(true));
        }
    }
}

pub fn create_inline_panel(parent: HWND, hinst: HINSTANCE) -> HWND {
    ensure_panel_class(hinst);
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PANEL_CLASS,
            w!(""),
            WINDOW_STYLE(WS_CHILD.0 | WS_CLIPCHILDREN.0),
            0,
            0,
            4,
            4,
            Some(parent),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default()
    };
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.panel_hwnd = hwnd;
            st.owner_hwnd = parent;
        }
    });
    hwnd
}

pub fn init_config(source: LyricsSource, english: bool) {
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.source = source;
            st.english = english;
        }
    });
}

fn open_popup_if_needed(owner: HWND) {
    let existing = LYR.with(|l| l.borrow().popup_hwnd);
    if !existing.is_invalid() && unsafe { IsWindow(Some(existing)).as_bool() } {
        unsafe {
            let _ = ShowWindow(existing, SW_SHOW);
            let _ = InvalidateRect(Some(existing), None, false);
        }
        sync_timer_now();
        return;
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    ensure_popup_class(hinst);
    let dpi = current_dpi();
    let style = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: dpi_scale(POPUP_LOGICAL_W, dpi),
        bottom: dpi_scale(POPUP_LOGICAL_H, dpi),
    };
    let (ww, wh) = unsafe {
        if AdjustWindowRectExForDpi(&mut rc, style.0, 0, 0, dpi) != 0 {
            (rc.right - rc.left, rc.bottom - rc.top)
        } else {
            (dpi_scale(POPUP_LOGICAL_W + 16, dpi), dpi_scale(POPUP_LOGICAL_H + 39, dpi))
        }
    };
    let (x, y) = popup_anchor_pos(owner, ww, wh);
    let en = LYR.with(|l| l.borrow().english);
    let title = to_wide(if en { "VK Tiny — Lyrics" } else { "VK Tiny — Текст" });

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            POPUP_CLASS,
            PCWSTR(title.as_ptr()),
            style,
            x,
            y,
            ww,
            wh,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.is_invalid() {
        return;
    }
    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
    }
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.popup_hwnd = hwnd;
            st.owner_hwnd = owner;
        }
    });
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    update_monitor_hz_if_moved(hwnd);
    sync_timer_now();
}

fn close_popup_window() {
    let pop = LYR.with(|l| {
        let mut st = l.borrow_mut();
        let h = st.popup_hwnd;
        st.popup_hwnd = HWND::default();
        st.popup_buf.free_close_icon();
        st.popup_buf.free_static_gdi();
        st.popup_buf.free_backbuf();
        h
    });
    if !pop.is_invalid() && unsafe { IsWindow(Some(pop)).as_bool() } {
        unsafe {
            let _ = DestroyWindow(pop);
        }
    }
    sync_timer_now();
}

fn popup_anchor_pos(owner: HWND, ww: i32, wh: i32) -> (i32, i32) {
    let mut orc = RECT::default();
    unsafe {
        let _ = GetWindowRect(owner, &mut orc);
    }
    let mon = unsafe { MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let work = if unsafe { GetMonitorInfoW(mon, &mut mi).as_bool() } {
        mi.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        }
    };
    let gap = 8;
    let mut x = orc.right + gap;
    if x + ww > work.right {
        x = orc.left - ww - gap;
    }
    x = x.clamp(work.left, (work.right - ww).max(work.left));
    let y = orc.top.clamp(work.top, (work.bottom - wh).max(work.top));
    (x, y)
}

/// Synchronizes inline panel vs popup window based on whether the main window is wide or narrow/mini.
pub fn sync_mode(owner: HWND, wide_mode: bool, lyrics_open: bool) {
    if !lyrics_open {
        close_popup_window();
        invalidate_panel();
        sync_timer_now();
        return;
    }
    if wide_mode {
        close_popup_window();
        let panel = LYR.with(|l| l.borrow().panel_hwnd);
        update_monitor_hz_if_moved(panel);
        ensure_loaded_for_active_track(false);
        invalidate_panel();
    } else {
        open_popup_if_needed(owner);
        ensure_loaded_for_active_track(false);
    }
    sync_timer_now();
}

pub fn notify_track_changed() {
    let active_open = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|app| app.lyrics_open))
            .unwrap_or(false)
    });
    if !active_open {
        LYR.with(|l| {
            if let Ok(mut st) = l.try_borrow_mut() {
                st.track = None;
                st.custom_artist = None;
                st.custom_title = None;
                st.data = None;
                st.load_state = LoadState::Idle;
                st.active_line = None;
                st.active_word = None;
                st.data_ver = st.data_ver.wrapping_add(1);
            }
        });
        sync_timer_now();
        return;
    }
    ensure_loaded_for_active_track(false);
}

pub fn notify_theme_or_lang(english: bool) {
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.english = english;
            st.layout_key = (0, 0, 0);
            st.active_runs_key = (0, 0, 0, None);
            st.hdr_cache.key = (0, 0, 0, false, 0);
            st.last_paint_sig = PaintSig::default();
        }
    });
    let pop = LYR.with(|l| l.borrow().popup_hwnd);
    if !pop.is_invalid() && unsafe { IsWindow(Some(pop)).as_bool() } {
        let title = if english {
            "VK Tiny — Lyrics"
        } else {
            "VK Tiny — Текст"
        };
        set_text(pop, title);
    }
    invalidate_all();
}

pub fn notify_playback_state() {
    sync_timer_now();
    invalidate_all();
}

pub fn destroy() {
    pacer_shutdown();
    close_popup_window();
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.panel_buf.free_close_icon();
            st.panel_buf.free_static_gdi();
            st.panel_buf.free_backbuf();
            st.panel_buf.free_fonts();
            st.popup_buf.free_close_icon();
            st.popup_buf.free_static_gdi();
            st.popup_buf.free_backbuf();
            st.popup_buf.free_fonts();
            st.panel_hwnd = HWND::default();
            st.pacer_hwnd = HWND::default();
            st.pacer_ns = 0;
        }
    });
}

pub fn unregister_class(hinst: HINSTANCE) {
    unsafe {
        if PANEL_CLASS_OK.with(|c| c.replace(false)) {
            let _ = UnregisterClassW(PANEL_CLASS, Some(hinst));
        }
        if POPUP_CLASS_OK.with(|c| c.replace(false)) {
            let _ = UnregisterClassW(POPUP_CLASS, Some(hinst));
        }
        if QUERY_CLASS_OK.with(|c| c.replace(false)) {
            let _ = UnregisterClassW(QUERY_DLG_CLASS, Some(hinst));
        }
    }
}

fn current_track_meta() -> Option<TrackMeta> {
    APP.with(|a| {
        a.try_borrow().ok().and_then(|b| {
            let app = b.as_ref()?;
            let t = app.active_track()?;
            Some(TrackMeta {
                owner_id: t.owner_id,
                track_id: t.id,
                artist: t.artist.to_string(),
                title: t.title.to_string(),
                duration_sec: t.duration,
            })
        })
    })
}

fn current_playback() -> (bool, u64) {
    APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| {
                let app = b.as_ref()?;
                let audio = app.audio.as_ref()?;
                let playing = audio.state.is_playing.load(Ordering::Relaxed)
                    && !audio.state.is_paused.load(Ordering::Relaxed);
                let pos = audio.state.position_ms.load(Ordering::Relaxed);
                Some((playing, pos))
            })
            .unwrap_or((false, 0))
    })
}

fn ensure_loaded_for_active_track(force_refresh: bool) {
    let meta = current_track_meta();
    let Some(meta) = meta else {
        LYR.with(|l| {
            let mut st = l.borrow_mut();
            st.track = None;
            st.custom_artist = None;
            st.custom_title = None;
            st.data = None;
            st.load_state = LoadState::Idle;
            st.error_msg.clear();
            st.active_line = None;
            st.active_word = None;
            st.hover_line = None;
            st.scroll_y = 0.0;
            st.target_scroll_y = 0.0;
            st.data_ver = st.data_ver.wrapping_add(1);
        });
        invalidate_all();
        sync_timer_now();
        return;
    };

    let Some((source, q_artist, q_title, notify_hwnd)) = LYR.with(|l| {
        let mut st = l.borrow_mut();
        let same_track = st.track.as_ref().is_some_and(|t| {
            t.owner_id == meta.owner_id && t.track_id == meta.track_id
        });
        if same_track && !force_refresh && matches!(st.load_state, LoadState::Ready | LoadState::Loading) {
            return None;
        }
        if !same_track {
            st.custom_artist = None;
            st.custom_title = None;
        }
        st.track = Some(meta.clone());
        st.data = None;
        st.error_msg.clear();
        st.active_line = None;
        st.active_word = None;
        st.hover_line = None;
        st.scroll_y = 0.0;
        st.target_scroll_y = 0.0;
        st.user_scroll_until = None;
        st.load_state = LoadState::Loading;
        st.data_ver = st.data_ver.wrapping_add(1);
        let qa = st.custom_artist.clone().unwrap_or_else(|| meta.artist.clone());
        let qt = st.custom_title.clone().unwrap_or_else(|| meta.title.clone());
        let target = if !st.popup_hwnd.is_invalid() && unsafe { IsWindow(Some(st.popup_hwnd)).as_bool() } {
            st.popup_hwnd
        } else {
            st.panel_hwnd
        };
        Some((st.source, qa, qt, target))
    }) else {
        return;
    };
    invalidate_all();

    let gen = FETCH_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let vk_client = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().and_then(|app| app.vk_client.clone()))
    });
    let owner_id = meta.owner_id;
    let track_id = meta.track_id;
    let dur = meta.duration_sec;
    let notify_raw = notify_hwnd.0 as isize;
    let fallback_raw = LYR.with(|l| l.borrow().owner_hwnd.0 as isize);

    let _ = thread::Builder::new().name("vk-lyrics".into()).spawn(move || {
        let res = lyrics::fetch_lyrics(
            owner_id,
            track_id,
            &q_artist,
            &q_title,
            dur,
            source,
            force_refresh,
            || match vk_client {
                Some(ref c) => c.fetch_track_lyrics(owner_id, track_id),
                None => Err("VK: нет сессии".into()),
            },
        );
        if FETCH_GEN.load(Ordering::Relaxed) != gen {
            return;
        }
        // Deliver through owner main window UI thread (`WM_APP_LYRICS_DONE` -> handled safely on UI thread).
        let msg_box = Box::new(FetchResult {
            gen,
            key: (owner_id, track_id),
            source,
            res,
        });
        let ptr = Box::into_raw(msg_box) as isize;
        let dst = HWND(if fallback_raw != 0 { fallback_raw } else { notify_raw } as *mut _);
        if unsafe { PostMessageW(Some(dst), WM_APP_LYRICS_DONE, WPARAM(0), LPARAM(ptr)).is_err() } {
            // Reclaim on failed PostMessage so nothing leaks.
            unsafe {
                drop(Box::from_raw(ptr as *mut FetchResult));
            }
        }
    });
}

/// Handles `WM_APP_LYRICS_DONE` on the UI thread (reclaims boxed payload unconditionally).
pub fn handle_fetch_done(lparam: LPARAM) {
    if lparam.0 == 0 {
        return;
    }
    let payload = unsafe { Box::from_raw(lparam.0 as *mut FetchResult) };
    if payload.gen != FETCH_GEN.load(Ordering::Relaxed) {
        return;
    }
    let (_, pos_ms) = current_playback();
    LYR.with(|l| {
        let mut st = l.borrow_mut();
        if st.track.as_ref().is_none_or(|t| (t.owner_id, t.track_id) != payload.key)
            || st.source != payload.source
        {
            return;
        }
        match payload.res {
            Ok(data) => {
                st.active_line = data.active_line_index(pos_ms);
                st.active_word = st
                    .active_line
                    .and_then(|li| data.active_word_index(li, pos_ms));
                st.data = Some(data);
                st.load_state = LoadState::Ready;
                st.error_msg.clear();
                st.scroll_y = 0.0;
                st.scroll_from = 0.0;
                st.target_scroll_y = 0.0;
                st.scroll_anim_start = None;
            }
            Err(e) => {
                st.data = None;
                st.load_state = LoadState::Error;
                st.error_msg = e;
            }
        }
        st.data_ver = st.data_ver.wrapping_add(1);
        st.layout_key = (0, 0, 0);
        st.active_runs_key = (0, 0, 0, None);
        st.active_word_runs.clear();
        st.active_plain_u16.clear();
        st.active_extra_h = 0;
        st.last_sweep_sig = (None, None, -1);
        st.last_paint_sig = PaintSig::default();
        st.dirty_sweep_only = false;
    });
    sync_timer_now();
    invalidate_all();
}

pub const WM_LYRICS_DONE: u32 = WM_APP_LYRICS_DONE;

fn invalidate_panel() {
    let h = LYR.with(|l| l.borrow().panel_hwnd);
    if !h.is_invalid() && unsafe { IsWindowVisible(h).as_bool() } {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

fn invalidate_all() {
    let (p, pop) = LYR.with(|l| {
        let st = l.borrow();
        (st.panel_hwnd, st.popup_hwnd)
    });
    unsafe {
        if !p.is_invalid() && IsWindowVisible(p).as_bool() {
            let _ = InvalidateRect(Some(p), None, false);
        }
        if !pop.is_invalid() && IsWindowVisible(pop).as_bool() {
            let _ = InvalidateRect(Some(pop), None, false);
        }
    }
}

#[inline]
fn line_top_and_h(lay: &LineLayout, active_idx: Option<usize>, active_extra_h: i32, active_h: i32) -> (i32, i32) {
    match active_idx {
        Some(ai) if lay.line_idx == ai => (lay.y, active_h),
        Some(ai) if lay.line_idx > ai => (lay.y + active_extra_h, lay.h),
        _ => (lay.y, lay.h),
    }
}

fn current_sweep_sig(st: &LyricsState, pos_ms: u64) -> (Option<usize>, Option<usize>, i32) {
    let Some(ai) = st.active_line else {
        return (None, None, -1);
    };
    if st.active_word_runs.is_empty() {
        return (Some(ai), None, -1);
    }
    let wx0 = st.last_active_origin.0;
    for (wi, wr) in st.active_word_runs.iter().enumerate() {
        if pos_ms < wr.start_ms {
            return (Some(ai), Some(wi), 0);
        }
        if pos_ms < wr.end_ms {
            let dur = wr.end_ms.saturating_sub(wr.start_ms).max(1) as f32;
            let t = ((pos_ms - wr.start_ms) as f32 / dur).clamp(0.0, 1.0);
            let split_x = wx0 + wr.x + (wr.trim_w as f32 * t).round() as i32;
            return (Some(ai), Some(wi), split_x);
        }
    }
    (Some(ai), Some(st.active_word_runs.len()), -2)
}

fn begin_scroll_anim(st: &mut LyricsState, target: f32, max_s: f32, now: Instant) {
    let clamped = target.clamp(0.0, max_s);
    if (clamped - st.target_scroll_y).abs() < 0.5 && st.scroll_anim_start.is_none() {
        return;
    }
    if (clamped - st.target_scroll_y).abs() < 0.5 {
        return;
    }
    let dist = (clamped - st.scroll_y).abs();
    st.scroll_from = st.scroll_y;
    st.target_scroll_y = clamped;
    st.scroll_anim_start = Some(now);
    st.scroll_anim_dur = (0.22 + (dist / 900.0).min(0.16)).clamp(0.22, 0.38);
}

fn sync_timer_now() {
    let (playing, raw_pos_ms) = current_playback();
    let (want_hwnd, want_ns, want_div, cur_hwnd, cur_ns, cur_div) = LYR.with(|l| {
        let st = l.borrow();
        let vis_panel = !st.panel_hwnd.is_invalid() && unsafe { IsWindowVisible(st.panel_hwnd).as_bool() };
        let vis_popup = !st.popup_hwnd.is_invalid() && unsafe { IsWindowVisible(st.popup_hwnd).as_bool() };
        let target = if vis_popup {
            st.popup_hwnd
        } else if vis_panel {
            st.panel_hwnd
        } else {
            HWND::default()
        };
        let mon_hz = st.monitor_hz.clamp(30, 240);
        let prim_hz = st.primary_hz.clamp(30, 240);
        let animating = st.scroll_anim_start.is_some();
        let want_hz: u32 = if target.is_invalid() {
            0
        } else if animating {
            mon_hz
        } else if let Some(ref d) = st.data {
            if playing && d.has_word_timing {
                let in_word = st.active_word_runs.iter().any(|wr| {
                    raw_pos_ms >= wr.start_ms.saturating_sub(30)
                        && raw_pos_ms <= wr.end_ms.saturating_add(30)
                });
                if in_word {
                    mon_hz
                } else {
                    30
                }
            } else if playing && d.synced {
                20
            } else {
                0
            }
        } else {
            0
        };
        let ns = if want_hz > 0 {
            1_000_000_000 / want_hz as u64
        } else {
            0
        };
        let dwm_div = if want_hz > 0 && prim_hz >= want_hz && prim_hz % want_hz == 0 {
            prim_hz / want_hz
        } else {
            0
        };
        (target, ns, dwm_div, st.pacer_hwnd, st.pacer_ns, st.pacer_dwm_div)
    });
    if want_ns == cur_ns && want_hwnd == cur_hwnd && want_div == cur_div {
        return;
    }
    pacer_set(
        if want_ns > 0 { want_hwnd.0 as isize } else { 0 },
        want_ns,
        want_div,
    );
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.pacer_hwnd = if want_ns > 0 { want_hwnd } else { HWND::default() };
            st.pacer_ns = want_ns;
            st.pacer_dwm_div = want_div;
        }
    });
}

fn smoothed_pos_ms(st: &mut LyricsState, playing: bool, raw_ms: u64, now: Instant) -> u64 {
    if !playing {
        st.last_pos_ms = raw_ms;
        st.last_pos_at = None;
        return raw_ms;
    }
    if raw_ms != st.last_pos_ms || st.last_pos_at.is_none() {
        st.last_pos_ms = raw_ms;
        st.last_pos_at = Some(now);
        return raw_ms;
    }
    let extra = st
        .last_pos_at
        .map_or(0, |t| now.duration_since(t).as_millis().min(45) as u64);
    raw_ms.saturating_add(extra)
}

fn on_timer_tick(hwnd: HWND) {
    let (playing, raw_pos_ms) = current_playback();
    let now = Instant::now();
    let action: Option<Option<RECT>> = LYR.with(|l| {
        let mut st = l.borrow_mut();
        let pos_ms = smoothed_pos_ms(&mut st, playing, raw_pos_ms, now);
        let mut full_dirty = false;
        let mut sweep_dirty = false;
        let line_eval = st.data.as_ref().map(|d| {
            let nl = d.active_line_index(pos_ms);
            let nw = nl.and_then(|li| d.active_word_index(li, pos_ms));
            (nl, nw, d.has_word_timing)
        });
        if let Some((new_line, new_word, has_word_timing)) = line_eval {
            if new_line != st.active_line {
                st.active_line = new_line;
                st.active_word = new_word;
                full_dirty = true;
            } else {
                if new_word != st.active_word {
                    st.active_word = new_word;
                }
                if playing && has_word_timing && new_line.is_some() {
                    let sig = current_sweep_sig(&st, pos_ms);
                    if sig != st.last_sweep_sig {
                        sweep_dirty = true;
                    }
                }
            }
        }
        // Clear expired user-scroll pause
        if let Some(until) = st.user_scroll_until {
            if now >= until {
                st.user_scroll_until = None;
                full_dirty = true;
            }
        }
        // Smooth deterministic ease-out auto-scroll anchored on stable `lay.h` (never jumps mid-anim!)
        if st.user_scroll_until.is_none() && !st.sb_dragging {
            let body_h = (st.panel_hits.body_rc.bottom - st.panel_hits.body_rc.top)
                .max(st.popup_hits.body_rc.bottom - st.popup_hits.body_rc.top);
            if body_h > 40 {
                if let Some(ai) = st.active_line {
                    if let Some(lay) = st.layouts.iter().find(|ll| ll.line_idx == ai) {
                        let max_s = (st.content_h + st.active_extra_h - body_h).max(0) as f32;
                        let anchor = (lay.y as f32 + lay.h as f32 * 0.5) - body_h as f32 * 0.38;
                        let want = anchor.clamp(0.0, max_s);
                        begin_scroll_anim(&mut st, want, max_s, now);
                    }
                }
            }
        }
        let prev_sy = st.scroll_y.round() as i32;
        if let Some(start) = st.scroll_anim_start {
            let t = (now.duration_since(start).as_secs_f32() / st.scroll_anim_dur.max(0.05))
                .clamp(0.0, 1.0);
            let dist = (st.target_scroll_y - st.scroll_from).abs();
            let eased = if dist > 200.0 {
                1.0 - (1.0 - t).powi(3)
            } else {
                1.0 - (1.0 - t).powi(2)
            };
            st.scroll_y = st.scroll_from + (st.target_scroll_y - st.scroll_from) * eased;
            if t >= 1.0 {
                st.scroll_y = st.target_scroll_y;
                st.scroll_anim_start = None;
            }
            if st.scroll_y.round() as i32 != prev_sy {
                full_dirty = true;
            }
        }
        if full_dirty {
            st.dirty_sweep_only = false;
            Some(None)
        } else if sweep_dirty && st.last_active_inner_rc.right > st.last_active_inner_rc.left {
            st.dirty_sweep_only = true;
            Some(Some(st.last_active_inner_rc))
        } else {
            None
        }
    });
    if let Some(rect_opt) = action {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), rect_opt.as_ref().map(|r| r as *const RECT), false);
            let _ = UpdateWindow(hwnd);
        }
    }
    sync_timer_now();
}

#[inline]
fn pt_in(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom
}

fn should_suppress_menu() -> bool {
    LYR.with(|l| {
        l.borrow()
            .menu_closed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
    })
}

fn open_source_menu(hwnd: HWND, anchor_rc: RECT) {
    if should_suppress_menu() {
        return;
    }
    let (cur_src, en, has_text) = LYR.with(|l| {
        let st = l.borrow();
        (st.source, st.english, st.data.is_some())
    });
    let cmd = unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let chk = |on: bool| {
            if on {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            }
        };
        for (id, src) in [
            (IDM_SRC_AUTO, LyricsSource::Auto),
            (IDM_SRC_LRCRED, LyricsSource::LrcRed),
            (IDM_SRC_LRCLIB, LyricsSource::LrcLib),
            (IDM_SRC_VK, LyricsSource::Vk),
        ] {
            let label = match src {
                LyricsSource::Auto => {
                    if en {
                        "Auto (best available)"
                    } else {
                        "Авто (лучший)"
                    }
                }
                other => other.label(en),
            };
            let w = to_wide(label);
            let _ = AppendMenuW(menu, chk(cur_src == src), id, PCWSTR(w.as_ptr()));
        }
        if has_text {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let w_cp = to_wide(if en { "Copy lyrics" } else { "Копировать текст" });
            let _ = AppendMenuW(menu, MF_STRING, IDM_ACT_COPY, PCWSTR(w_cp.as_ptr()));
        }

        let mut pt = POINT {
            x: anchor_rc.left,
            y: anchor_rc.bottom + 2,
        };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        picked.0 as usize
    };
    LYR.with(|l| {
        if let Ok(mut st) = l.try_borrow_mut() {
            st.menu_closed_at = Some(Instant::now());
        }
    });

    match cmd {
        IDM_SRC_AUTO | IDM_SRC_LRCRED | IDM_SRC_LRCLIB | IDM_SRC_VK => {
            let new_src = match cmd {
                IDM_SRC_AUTO => LyricsSource::Auto,
                IDM_SRC_LRCRED => LyricsSource::LrcRed,
                IDM_SRC_LRCLIB => LyricsSource::LrcLib,
                _ => LyricsSource::Vk,
            };
            LYR.with(|l| {
                l.borrow_mut().source = new_src;
            });
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.lyrics_source = new_src;
                        config::save_config(&app.cfg);
                    }
                }
            });
            ensure_loaded_for_active_track(true);
        }
        IDM_ACT_COPY => copy_lyrics_to_clipboard(hwnd),
        _ => {}
    }
}

fn copy_lyrics_to_clipboard(hwnd: HWND) {
    let text = LYR.with(|l| l.borrow().data.as_ref().map(|d| d.to_plain_text()));
    let Some(text) = text.filter(|s| !s.is_empty()) else {
        return;
    };
    let wide: Vec<u16> = OsStr::new(&text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem != 0 {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT, hmem) == 0 {
                    let _ = GlobalFree(hmem);
                }
            } else {
                let _ = GlobalFree(hmem);
            }
        }
        let _ = CloseClipboard();
    }
}

fn prompt_query_dialog(owner: HWND, artist: &str, title: &str, english: bool) -> Option<(String, String)> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        if !QUERY_CLASS_OK.with(|c| c.get()) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(query_dlg_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: CreateSolidBrush(COLORREF(CLR_BG)),
                lpszClassName: QUERY_DLG_CLASS,
                ..Default::default()
            };
            if RegisterClassW(&wc) != 0 {
                QUERY_CLASS_OK.with(|c| c.set(true));
            }
        }
        QUERY_DLG_OUT.with(|o| *o.borrow_mut() = None);

        let dpi = current_dpi();
        let sc = |v: i32| dpi_scale(v, dpi);
        let dw = sc(380);
        let dh = sc(176);
        let mut orc = RECT::default();
        let _ = GetWindowRect(owner, &mut orc);
        let x = orc.left + ((orc.right - orc.left) - dw) / 2;
        let y = orc.top + ((orc.bottom - orc.top) - dh) / 2;

        let cap = to_wide(if english { "Lyrics Search Query" } else { "Поиск текста песни" });
        let dlg = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            QUERY_DLG_CLASS,
            PCWSTR(cap.as_ptr()),
            WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_VISIBLE.0),
            x,
            y,
            dw,
            dh,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if dlg.is_invalid() {
            return None;
        }
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
        let font = THEME.with(|t| t.get().font_normal);
        let make = |cls: PCWSTR, txt: &str, style: u32, id: usize, ex: u32, cx: i32, cy: i32, cw: i32, ch: i32| {
            let wtxt = to_wide(txt);
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(ex),
                cls,
                PCWSTR(wtxt.as_ptr()),
                WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                cx,
                cy,
                cw,
                ch,
                Some(dlg),
                Some(HMENU(id as *mut _)),
                Some(hinst),
                None,
            )
            .unwrap_or_default();
            SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(0)));
            h
        };
        let l1 = if english { "Artist:" } else { "Исполнитель:" };
        let l2 = if english { "Title:" } else { "Название:" };
        let _ = make(w!("STATIC"), l1, 0, 0, 0, sc(14), sc(14), sc(100), sc(18));
        let ed_a = make(w!("EDIT"), artist, WS_TABSTOP.0 | ES_AUTOHSCROLL as u32 | WS_BORDER.0, ID_Q_ARTIST, 0, sc(14), sc(34), sc(336), sc(24));
        let _ = make(w!("STATIC"), l2, 0, 0, 0, sc(14), sc(66), sc(100), sc(18));
        let ed_t = make(w!("EDIT"), title, WS_TABSTOP.0 | ES_AUTOHSCROLL as u32 | WS_BORDER.0, ID_Q_TITLE, 0, sc(14), sc(86), sc(336), sc(24));
        let ok_lbl = if english { "Search" } else { "Найти" };
        let cancel_lbl = if english { "Cancel" } else { "Отмена" };
        let _ = make(w!("BUTTON"), ok_lbl, WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, ID_Q_OK, 0, sc(174), sc(118), sc(84), sc(26));
        let _ = make(w!("BUTTON"), cancel_lbl, WS_TABSTOP.0 | BS_PUSHBUTTON as u32, ID_Q_CANCEL, 0, sc(266), sc(118), sc(84), sc(26));
        let _ = SetWindowTheme(ed_a, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(ed_t, w!("DarkMode_Explorer"), None);
        let _ = SetFocus(Some(ed_a));

        let _ = EnableWindow(owner, false);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !IsWindow(Some(dlg)).as_bool() {
                break;
            }
        }
        if msg.message == WM_QUIT {
            PostQuitMessage(msg.wParam.0 as i32);
        }
        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
        QUERY_DLG_OUT.with(|o| o.borrow_mut().take())
    }
}

unsafe extern "system" fn query_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            SetBkColor(hdc, COLORREF(CLR_BG));
            static BR: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
            let raw = *BR.get_or_init(|| CreateSolidBrush(COLORREF(CLR_BG)).0 as isize);
            LRESULT(raw)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            SetBkColor(hdc, COLORREF(CLR_EDIT_BG));
            static BRE: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
            let raw = *BRE.get_or_init(|| CreateSolidBrush(COLORREF(CLR_EDIT_BG)).0 as isize);
            LRESULT(raw)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                ID_Q_OK => {
                    let a = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), ID_Q_ARTIST as i32)
                        .map(|h| get_text(h).trim().to_string())
                        .unwrap_or_default();
                    let t = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(Some(hwnd), ID_Q_TITLE as i32)
                        .map(|h| get_text(h).trim().to_string())
                        .unwrap_or_default();
                    if !a.is_empty() || !t.is_empty() {
                        QUERY_DLG_OUT.with(|o| *o.borrow_mut() = Some((a, t)));
                    }
                    let _ = DestroyWindow(hwnd);
                }
                ID_Q_CANCEL => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn measure_text_w(hdc: HDC, font: HFONT, s: &str) -> i32 {
    let w16: Vec<u16> = OsStr::new(s).encode_wide().collect();
    if w16.is_empty() {
        return 0;
    }
    unsafe {
        let old = SelectObject(hdc, font.into());
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &w16, &mut sz);
        SelectObject(hdc, old);
        sz.cx
    }
}

fn wrap_plain_text(hdc: HDC, font: HFONT, text: &str, max_w: i32) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    if measure_text_w(hdc, font, text) <= max_w {
        return vec![text.to_string()];
    }
    let mut rows = Vec::new();
    let mut cur = String::new();
    for word in text.split_inclusive(' ') {
        let candidate = if cur.is_empty() {
            word.to_string()
        } else {
            format!("{cur}{word}")
        };
        if !cur.is_empty() && measure_text_w(hdc, font, candidate.trim_end()) > max_w {
            rows.push(cur.trim_end().to_string());
            cur = word.to_string();
        } else {
            cur = candidate;
        }
    }
    if !cur.trim_end().is_empty() {
        rows.push(cur.trim_end().to_string());
    }
    if rows.is_empty() {
        rows.push(text.to_string());
    }
    rows
}

fn rebuild_layouts(
    st: &mut LyricsState,
    hdc: HDC,
    font_norm: HFONT,
    font_active: HFONT,
    body_w: i32,
    dpi: u32,
) {
    let sc = |v: i32| dpi_scale(v, dpi);
    let pad_x = sc(18);
    let pad_r = sc(18);
    let max_text_w = (body_w - pad_x - pad_r).max(sc(80));

    let base_key = (body_w, dpi, st.data_ver);
    if st.layout_key != base_key {
        st.layout_key = base_key;
        st.layouts.clear();
        let Some(ref data) = st.data else {
            st.content_h = 0;
            st.active_runs_key = (0, 0, 0, None);
            st.active_word_runs.clear();
            st.active_plain_u16.clear();
            st.active_extra_h = 0;
            return;
        };
        let line_h = sc(22);
        let mut y = sc(16);
        for (i, line) in data.lines.iter().enumerate() {
            let gap_after = if line.text.trim().is_empty() {
                sc(12)
            } else {
                sc(9)
            };
            let plain_rows = wrap_plain_text(hdc, font_norm, &line.text, max_text_w);
            let total_h = (plain_rows.len() as i32 * line_h).max(line_h);
            let plain_utf16 = plain_rows
                .iter()
                .map(|r| OsStr::new(r).encode_wide().collect())
                .collect();
            st.layouts.push(LineLayout {
                line_idx: i,
                y,
                h: total_h,
                plain_utf16,
            });
            y += total_h + gap_after;
        }
        st.content_h = y + sc(24);
    }

    let active_if_synced = st
        .data
        .as_ref()
        .filter(|d| d.synced)
        .and_then(|_| st.active_line);
    let act_key = (body_w, dpi, st.data_ver, active_if_synced);
    if st.active_runs_key == act_key {
        return;
    }
    st.active_runs_key = act_key;
    st.active_word_runs.clear();
    st.active_plain_u16.clear();
    st.active_extra_h = 0;
    st.active_line_h = sc(22);

    let (Some(ref data), Some(ai)) = (&st.data, active_if_synced) else {
        return;
    };
    let (Some(line), Some(lay)) = (data.lines.get(ai), st.layouts.get(ai)) else {
        return;
    };
    let line_h = sc(26);
    if !line.words.is_empty() {
        let next_line_ms = data
            .lines
            .iter()
            .skip(ai + 1)
            .find(|l| !l.text.trim().is_empty())
            .and_then(|l| l.start_ms);
        let mut rx = 0i32;
        let mut ry = 0i32;
        for (wi, w) in line.words.iter().enumerate() {
            let ww = measure_text_w(hdc, font_active, &w.text);
            let trim_w = measure_text_w(hdc, font_active, w.text.trim_end())
                .max(0)
                .min(ww);
            if rx > 0 && rx + trim_w > max_text_w {
                rx = 0;
                ry += line_h;
            }
            let start_ms = w.start_ms;
            let end_ms = if let Some(nw) = line.words.get(wi + 1) {
                nw.start_ms.max(start_ms.saturating_add(40))
            } else if let Some(nl_ms) = next_line_ms {
                nl_ms
                    .max(start_ms.saturating_add(220))
                    .min(start_ms.saturating_add(2200))
            } else {
                start_ms.saturating_add(800)
            };
            st.active_word_runs.push(WrappedWordRun {
                x: rx,
                y: ry,
                w: ww,
                trim_w,
                start_ms,
                end_ms,
                utf16: OsStr::new(&w.text).encode_wide().collect(),
            });
            rx += ww;
        }
        let ah = (ry + line_h).max(line_h);
        st.active_line_h = ah;
        st.active_extra_h = (ah - lay.h) + sc(3);
    } else {
        let rows = wrap_plain_text(hdc, font_active, &line.text, max_text_w);
        let ah = (rows.len() as i32 * line_h).max(line_h);
        st.active_plain_u16 = rows
            .iter()
            .map(|r| OsStr::new(r).encode_wide().collect())
            .collect();
        st.active_line_h = ah;
        st.active_extra_h = (ah - lay.h) + sc(3);
    }
}

fn draw_active_word_runs(
    mem_dc: HDC,
    runs: &[WrappedWordRun],
    wx0: i32,
    wy0: i32,
    line_h: i32,
    text_h: i32,
    pos_ms: u64,
    accent_txt: u32,
    dim_clr: u32,
) {
    let ty_off = (line_h - text_h) / 2;
    let pad_overhang = 6;
    for wr in runs {
        if wr.utf16.is_empty() {
            continue;
        }
        let wx = wx0 + wr.x;
        let wy = wy0 + wr.y;
        let clip_rc = RECT {
            left: wx,
            top: wy,
            right: wx + wr.w + pad_overhang,
            bottom: wy + line_h,
        };
        if pos_ms >= wr.end_ms {
            unsafe {
                SetTextColor(mem_dc, COLORREF(accent_txt));
                let _ = ExtTextOutW(
                    mem_dc,
                    wx,
                    wy + ty_off,
                    ETO_CLIPPED,
                    Some(&clip_rc),
                    PCWSTR(wr.utf16.as_ptr()),
                    wr.utf16.len() as u32,
                    None,
                );
            }
        } else if pos_ms <= wr.start_ms {
            unsafe {
                SetTextColor(mem_dc, COLORREF(dim_clr));
                let _ = ExtTextOutW(
                    mem_dc,
                    wx,
                    wy + ty_off,
                    ETO_CLIPPED,
                    Some(&clip_rc),
                    PCWSTR(wr.utf16.as_ptr()),
                    wr.utf16.len() as u32,
                    None,
                );
            }
        } else {
            let dur = wr.end_ms.saturating_sub(wr.start_ms).max(1) as f32;
            let t = ((pos_ms - wr.start_ms) as f32 / dur).clamp(0.0, 1.0);
            let split_x = wx + (wr.trim_w as f32 * t).round() as i32;
            let right_edge = wx + wr.w + pad_overhang;
            unsafe {
                if split_x > wx {
                    let r1 = RECT {
                        left: wx,
                        top: wy,
                        right: split_x,
                        bottom: wy + line_h,
                    };
                    SetTextColor(mem_dc, COLORREF(accent_txt));
                    let _ = ExtTextOutW(
                        mem_dc,
                        wx,
                        wy + ty_off,
                        ETO_CLIPPED,
                        Some(&r1),
                        PCWSTR(wr.utf16.as_ptr()),
                        wr.utf16.len() as u32,
                        None,
                    );
                }
                if split_x < right_edge {
                    let r2 = RECT {
                        left: split_x,
                        top: wy,
                        right: right_edge,
                        bottom: wy + line_h,
                    };
                    SetTextColor(mem_dc, COLORREF(dim_clr));
                    let _ = ExtTextOutW(
                        mem_dc,
                        wx,
                        wy + ty_off,
                        ETO_CLIPPED,
                        Some(&r2),
                        PCWSTR(wr.utf16.as_ptr()),
                        wr.utf16.len() as u32,
                        None,
                    );
                }
            }
        }
    }
}

fn draw_pill_cached(
    hdc: HDC,
    rc: &RECT,
    br: windows::Win32::Graphics::Gdi::HBRUSH,
    pen: windows::Win32::Graphics::Gdi::HPEN,
    radius: i32,
) {
    unsafe {
        let ob = SelectObject(hdc, br.into());
        let op = SelectObject(hdc, pen.into());
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
    }
}

fn draw_pill(hdc: HDC, rc: &RECT, fill: u32, border: u32, radius: i32) {
    unsafe {
        let br = CreateSolidBrush(COLORREF(fill));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(border));
        draw_pill_cached(hdc, rc, br, pen, radius);
        let _ = DeleteObject(br.into());
        let _ = DeleteObject(pen.into());
    }
}

fn draw_text_line(hdc: HDC, text: &str, rc: &mut RECT, clr: u32, flags: DRAW_TEXT_FORMAT) {
    unsafe {
        SetTextColor(hdc, COLORREF(clr));
        let mut w: Vec<u16> = OsStr::new(text).encode_wide().collect();
        DrawTextW(hdc, &mut w, rc, flags | DT_NOPREFIX);
    }
}

fn paint_surface(hwnd: HWND, hdc: HDC, ps_rc: RECT, is_popup: bool) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let dpi = current_dpi();
    let sc = |v: i32| dpi_scale(v, dpi);
    let pal = THEME.with(|t| t.get().palette);

    let (playing, raw_pos_ms) = current_playback();
    let now = Instant::now();
    let blt_info: Option<(HDC, RECT)> = LYR.with(|l| {
        let mut st = l.borrow_mut();
        let pos_ms = smoothed_pos_ms(&mut st, playing, raw_pos_ms, now);
        let (
            mem_dc,
            font_norm,
            font_active,
            font_bold,
            font_small,
            font_norm_h,
            font_active_h,
            close_dc,
            close_sz,
            br_bg,
            br_hdr,
            br_btn,
            br_sb,
            pen_border,
            pen_sb,
            br_accent_row,
            br_accent,
            br_btn_active,
            pen_accent_row,
            pen_accent,
        ) = {
            let buf = if is_popup {
                &mut st.popup_buf
            } else {
                &mut st.panel_buf
            };
            buf.ensure_fonts(dpi);
            buf.ensure_backbuf(hdc, w, h);
            buf.ensure_font_metrics(buf.mem_dc);
            buf.ensure_static_gdi();
            buf.ensure_accent_gdi(pal.accent, pal.accent_row, pal.btn_active);
            let (cdc, csz) = if !is_popup {
                buf.ensure_close_icon(hdc, dpi)
            } else {
                (HDC::default(), 0)
            };
            (
                buf.mem_dc,
                buf.font_norm,
                buf.font_active,
                buf.font_bold,
                buf.font_small,
                buf.font_norm_h,
                buf.font_active_h,
                cdc,
                csz,
                buf.br_bg,
                buf.br_hdr,
                buf.br_btn,
                buf.br_sb,
                buf.pen_border,
                buf.pen_sb,
                buf.br_accent_row,
                buf.br_accent,
                buf.br_btn_active,
                buf.pen_accent_row,
                buf.pen_accent,
            )
        };
        if mem_dc.is_invalid() {
            return None;
        }

        let cur_sy = st.scroll_y.round() as i32;
        let paint_sig = PaintSig {
            hwnd: hwnd.0 as isize,
            w,
            h,
            sy: cur_sy,
            active_line: st.active_line,
            hover_line: st.hover_line,
            data_ver: st.data_ver,
            load_state: st.load_state as u8,
            accent: pal.accent,
            scroll_paused: st.user_scroll_until.is_some(),
            source: st.source as u8,
            english: st.english,
            content_h: st.content_h,
        };
        let inner = st.last_active_inner_rc;
        let covers_only_sweep = ps_rc.left >= inner.left
            && ps_rc.top >= inner.top
            && ps_rc.right <= inner.right
            && ps_rc.bottom <= inner.bottom;
        if st.dirty_sweep_only
            && covers_only_sweep
            && st.last_paint_sig == paint_sig
            && !st.active_word_runs.is_empty()
            && inner.right > inner.left
            && inner.bottom > inner.top
        {
            st.dirty_sweep_only = false;
            unsafe {
                let saved = windows::Win32::Graphics::Gdi::SaveDC(mem_dc);
                let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(
                    mem_dc,
                    inner.left,
                    inner.top,
                    inner.right,
                    inner.bottom,
                );
                FillRect(mem_dc, &inner, br_accent_row);
                SetBkMode(mem_dc, TRANSPARENT);
                let _ = SelectObject(mem_dc, font_active.into());
                draw_active_word_runs(
                    mem_dc,
                    &st.active_word_runs,
                    st.last_active_origin.0,
                    st.last_active_origin.1,
                    sc(26),
                    font_active_h,
                    pos_ms,
                    pal.accent_txt,
                    0x008E92A0,
                );
                let _ = windows::Win32::Graphics::Gdi::RestoreDC(mem_dc, saved);
            }
            st.last_sweep_sig = current_sweep_sig(&st, pos_ms);
            return Some((mem_dc, inner));
        }
        st.dirty_sweep_only = false;

        unsafe {
            FillRect(mem_dc, &rc, br_bg);
            SetBkMode(mem_dc, TRANSPARENT);
        }

        let hdr_h = sc(HDR_LOGICAL_H);
        let hdr_rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: hdr_h,
        };
        unsafe {
            FillRect(mem_dc, &hdr_rc, br_hdr);
            let op = SelectObject(mem_dc, pen_border.into());
            let _ = windows::Win32::Graphics::Gdi::MoveToEx(mem_dc, 0, hdr_h - 1, None);
            let _ = windows::Win32::Graphics::Gdi::LineTo(mem_dc, w, hdr_h - 1);
            SelectObject(mem_dc, op);
        }

        let en = st.english;
        let mut hits = HitRects::default();

        let hdr_key = (st.data_ver, st.load_state as u8, st.source as u8, en, dpi);
        if st.hdr_cache.key != hdr_key {
            let src_label = format!("{} ▾", st.source.label(en));
            let src_w =
                (measure_text_w(mem_dc, font_small, &src_label) + sc(22)).clamp(sc(64), sc(110));
            let (title, sub) = if let Some(ref tr) = st.track {
                let s = match st.load_state {
                    LoadState::Loading => {
                        if en { "Searching...".to_string() } else { "Поиск...".to_string() }
                    }
                    LoadState::Ready => match st.data.as_ref() {
                        Some(d) => {
                            let kind = if d.has_word_timing {
                                if en { "karaoke" } else { "караоке" }
                            } else if d.synced {
                                "LRC"
                            } else if en {
                                "text"
                            } else {
                                "текст"
                            };
                            format!("{} · {} · {kind}", tr.artist, d.provider.name())
                        }
                        None => tr.artist.clone(),
                    },
                    _ => tr.artist.clone(),
                };
                (tr.title.clone(), s)
            } else {
                (
                    if en { "Lyrics" } else { "Текст песни" }.to_string(),
                    String::new(),
                )
            };
            st.hdr_cache = HeaderCache {
                key: hdr_key,
                src_label,
                src_w,
                title,
                sub,
            };
        }

        let mut rx = w - sc(10);
        if !is_popup && !close_dc.is_invalid() && close_sz > 0 {
            let close_rc = RECT {
                left: rx - close_sz,
                top: (hdr_h - close_sz) / 2,
                right: rx,
                bottom: (hdr_h + close_sz) / 2,
            };
            hits.close_btn = close_rc;
            unsafe {
                let _ = BitBlt(
                    mem_dc,
                    close_rc.left,
                    close_rc.top,
                    close_sz,
                    close_sz,
                    Some(close_dc),
                    0,
                    0,
                    SRCCOPY,
                );
            }
            rx = close_rc.left - sc(6);
        }

        let src_w = st.hdr_cache.src_w;
        let pill_h = sc(24);
        let src_rc = RECT {
            left: rx - src_w,
            top: (hdr_h - pill_h) / 2,
            right: rx,
            bottom: (hdr_h + pill_h) / 2,
        };
        hits.src_btn = src_rc;
        draw_pill_cached(mem_dc, &src_rc, br_btn, pen_border, sc(6));
        unsafe {
            let _ = SelectObject(mem_dc, font_small.into());
        }
        let mut src_trc = src_rc;
        draw_text_line(
            mem_dc,
            &st.hdr_cache.src_label,
            &mut src_trc,
            CLR_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        let title_right = (src_rc.left - sc(10)).max(sc(14));
        if st.track.is_some() {
            unsafe {
                let _ = SelectObject(mem_dc, font_bold.into());
            }
            let mut t_rc = RECT {
                left: sc(14),
                top: sc(5),
                right: title_right,
                bottom: sc(23),
            };
            draw_text_line(
                mem_dc,
                &st.hdr_cache.title,
                &mut t_rc,
                CLR_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            unsafe {
                let _ = SelectObject(mem_dc, font_small.into());
            }
            let mut a_rc = RECT {
                left: sc(14),
                top: sc(22),
                right: title_right,
                bottom: sc(39),
            };
            draw_text_line(
                mem_dc,
                &st.hdr_cache.sub,
                &mut a_rc,
                CLR_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
        } else {
            unsafe {
                let _ = SelectObject(mem_dc, font_bold.into());
            }
            let mut t_rc = RECT {
                left: sc(14),
                top: 0,
                right: title_right,
                bottom: hdr_h,
            };
            draw_text_line(
                mem_dc,
                &st.hdr_cache.title,
                &mut t_rc,
                CLR_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
        }

    // Body area
    let body_rc = RECT {
        left: 0,
        top: hdr_h,
        right: w,
        bottom: h,
    };
    hits.body_rc = body_rc;
    let body_w = w;
    let body_h = (h - hdr_h).max(1);

    match st.load_state {
        LoadState::Idle | LoadState::Loading | LoadState::Error => {
            let msg = match st.load_state {
                LoadState::Idle => {
                    if en {
                        "Play a track to see its lyrics"
                    } else {
                        "Включите трек, чтобы увидеть текст"
                    }
                }
                LoadState::Loading => {
                    if en {
                        "Searching lrc.red / LRCLIB / VK..."
                    } else {
                        "Ищем текст (lrc.red / LRCLIB / VK)..."
                    }
                }
                LoadState::Error => {
                    if st.error_msg.is_empty() {
                        if en {
                            "Lyrics not found"
                        } else {
                            "Текст не найден"
                        }
                    } else {
                        st.error_msg.as_str()
                    }
                }
                LoadState::Ready => "",
            };
            unsafe {
                let _ = SelectObject(mem_dc, font_norm.into());
            }
            let mut mrc = RECT {
                left: sc(20),
                top: hdr_h + body_h / 2 - sc(40),
                right: w - sc(20),
                bottom: hdr_h + body_h / 2 + sc(4),
            };
            draw_text_line(
                mem_dc,
                msg,
                &mut mrc,
                CLR_MUTED,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            if st.load_state == LoadState::Error && st.track.is_some() {
                let bw = sc(104);
                let bw2 = sc(126);
                let bh = sc(28);
                let gap = sc(8);
                let total_w = bw + gap + bw2;
                let bx = (w - total_w) / 2;
                let by = hdr_h + body_h / 2 + sc(14);
                let r1 = RECT {
                    left: bx,
                    top: by,
                    right: bx + bw,
                    bottom: by + bh,
                };
                let r2 = RECT {
                    left: bx + bw + gap,
                    top: by,
                    right: bx + total_w,
                    bottom: by + bh,
                };
                hits.retry_btn = r1;
                hits.edit_btn = r2;
                draw_pill(mem_dc, &r1, CLR_BTN_BG, CLR_BTN_BORDER, sc(6));
                draw_pill(mem_dc, &r2, CLR_BTN_BG, CLR_BTN_BORDER, sc(6));
                unsafe {
                    let _ = SelectObject(mem_dc, font_small.into());
                }
                let mut tr1 = r1;
                let mut tr2 = r2;
                draw_text_line(
                    mem_dc,
                    if en { "Retry" } else { "Повторить" },
                    &mut tr1,
                    CLR_TEXT,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
                draw_text_line(
                    mem_dc,
                    if en { "Edit search..." } else { "Свой запрос..." },
                    &mut tr2,
                    CLR_TEXT,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
        }
        LoadState::Ready => {
            rebuild_layouts(&mut st, mem_dc, font_norm, font_active, body_w, dpi);
            let total_content_h = st.content_h + st.active_extra_h;
            let max_scroll = (total_content_h - body_h).max(0) as f32;
            st.scroll_y = st.scroll_y.clamp(0.0, max_scroll);
            st.target_scroll_y = st.target_scroll_y.clamp(0.0, max_scroll);
            let sy = st.scroll_y.round() as i32;

            let saved = unsafe { windows::Win32::Graphics::Gdi::SaveDC(mem_dc) };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(
                    mem_dc,
                    body_rc.left,
                    body_rc.top,
                    body_rc.right,
                    body_rc.bottom,
                );
            }

            let pad_x = sc(18);
            let pad_r = sc(18);
            let synced = st.data.as_ref().is_some_and(|d| d.synced);
            let active_idx = st.active_line;
            let hover_idx = st.hover_line;
            let active_extra_h = st.active_extra_h;
            let active_h = st.active_line_h;
            let mut new_inner = RECT::default();
            let mut new_origin = (0, 0);

            for lay in &st.layouts {
                let (ly, lh) = line_top_and_h(lay, active_idx, active_extra_h, active_h);
                let top = hdr_h + ly - sy;
                let bot = top + lh;
                if bot < hdr_h - sc(8) || top > h + sc(8) {
                    continue;
                }
                let is_active = synced && active_idx == Some(lay.line_idx);
                let is_past = synced && active_idx.is_some_and(|ai| lay.line_idx < ai);
                let is_hover = synced && hover_idx == Some(lay.line_idx);

                if is_active || is_hover {
                    let prc = RECT {
                        left: sc(10),
                        top: top - sc(4),
                        right: w - sc(12),
                        bottom: bot + sc(4),
                    };
                    if is_active {
                        draw_pill_cached(mem_dc, &prc, br_accent_row, pen_accent_row, sc(8));
                        let bar = RECT {
                            left: prc.left,
                            top: prc.top + sc(5),
                            right: prc.left + sc(3),
                            bottom: prc.bottom - sc(5),
                        };
                        unsafe {
                            FillRect(mem_dc, &bar, br_accent);
                        }
                        if !st.active_word_runs.is_empty() {
                            new_inner = RECT {
                                left: (prc.left + sc(5)).max(body_rc.left),
                                top: top.max(body_rc.top),
                                right: (prc.right - sc(4)).min(body_rc.right),
                                bottom: bot.min(body_rc.bottom),
                            };
                            new_origin = (pad_x, top);
                        }
                    } else {
                        draw_pill_cached(mem_dc, &prc, br_btn, pen_border, sc(8));
                    }
                }

                let text_clr = if is_active {
                    CLR_TEXT
                } else if is_past {
                    0x0080838E
                } else if synced {
                    0x00C6C8D2
                } else {
                    CLR_TEXT
                };

                if is_active && !st.active_word_runs.is_empty() {
                    unsafe {
                        let _ = SelectObject(mem_dc, font_active.into());
                    }
                    draw_active_word_runs(
                        mem_dc,
                        &st.active_word_runs,
                        pad_x,
                        top,
                        sc(26),
                        font_active_h,
                        pos_ms,
                        pal.accent_txt,
                        0x008E92A0,
                    );
                } else if is_active && !st.active_plain_u16.is_empty() {
                    let line_h = sc(26);
                    let ty_off = (line_h - font_active_h) / 2;
                    unsafe {
                        let _ = SelectObject(mem_dc, font_active.into());
                        SetTextColor(mem_dc, COLORREF(text_clr));
                    }
                    for (ri, u16_row) in st.active_plain_u16.iter().enumerate() {
                        let lrc = RECT {
                            left: pad_x,
                            top: top + ri as i32 * line_h,
                            right: w - pad_r,
                            bottom: top + (ri as i32 + 1) * line_h,
                        };
                        unsafe {
                            let _ = ExtTextOutW(
                                mem_dc,
                                pad_x,
                                lrc.top + ty_off,
                                ETO_CLIPPED,
                                Some(&lrc),
                                PCWSTR(u16_row.as_ptr()),
                                u16_row.len() as u32,
                                None,
                            );
                        }
                    }
                } else {
                    let line_h = sc(22);
                    let ty_off = (line_h - font_norm_h) / 2;
                    unsafe {
                        let _ = SelectObject(mem_dc, font_norm.into());
                        SetTextColor(mem_dc, COLORREF(text_clr));
                    }
                    for (ri, u16_row) in lay.plain_utf16.iter().enumerate() {
                        let lrc = RECT {
                            left: pad_x,
                            top: top + ri as i32 * line_h,
                            right: w - pad_r,
                            bottom: top + (ri as i32 + 1) * line_h,
                        };
                        unsafe {
                            let _ = ExtTextOutW(
                                mem_dc,
                                pad_x,
                                lrc.top + ty_off,
                                ETO_CLIPPED,
                                Some(&lrc),
                                PCWSTR(u16_row.as_ptr()),
                                u16_row.len() as u32,
                                None,
                            );
                        }
                    }
                }

                if is_hover {
                    if let Some(ts) = st
                        .data
                        .as_ref()
                        .and_then(|d| d.lines.get(lay.line_idx))
                        .and_then(|l| l.start_ms)
                    {
                        let sec = ts / 1000;
                        let ts_s = format!("{}:{:02}", sec / 60, sec % 60);
                        let pw = sc(40);
                        let ph = sc(18);
                        let mut trc = RECT {
                            left: w - sc(14) - pw,
                            top: top + (bot - top - ph) / 2,
                            right: w - sc(14),
                            bottom: top + (bot - top + ph) / 2,
                        };
                        draw_pill_cached(mem_dc, &trc, br_btn, pen_border, sc(6));
                        unsafe {
                            let _ = SelectObject(mem_dc, font_small.into());
                        }
                        draw_text_line(
                            mem_dc,
                            &ts_s,
                            &mut trc,
                            pal.accent_txt,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                    }
                }
            }

            st.last_active_inner_rc = new_inner;
            st.last_active_origin = new_origin;

            // Custom sleek scrollbar when content overflows
            if total_content_h > body_h {
                let sb_w = sc(5);
                let sb_x = w - sc(8);
                hits.sb_track = RECT {
                    left: sb_x - sc(4),
                    top: hdr_h + sc(4),
                    right: w,
                    bottom: h - sc(4),
                };
                let track_h = (body_h - sc(8)).max(1);
                let min_th = sc(28).min(track_h) as f32;
                let th_h = ((body_h as f32 / total_content_h as f32) * track_h as f32)
                    .round()
                    .clamp(min_th, track_h as f32) as i32;
                let ratio = if max_scroll > 0.0 {
                    st.scroll_y / max_scroll
                } else {
                    0.0
                };
                let th_y = hdr_h + sc(4) + ((track_h - th_h) as f32 * ratio).round() as i32;
                hits.sb_thumb = RECT {
                    left: sb_x,
                    top: th_y,
                    right: sb_x + sb_w,
                    bottom: th_y + th_h,
                };
                draw_pill_cached(mem_dc, &hits.sb_thumb, br_sb, pen_sb, sb_w);
            }

            // Floating "↓ К текущей строке" pill when user scrolled manually on synced lyrics
            if synced && st.user_scroll_until.is_some() && st.active_line.is_some() {
                let sw = sc(144);
                let sh = sc(26);
                let snap_rc = RECT {
                    left: w - sw - sc(16),
                    top: h - sh - sc(12),
                    right: w - sc(16),
                    bottom: h - sc(12),
                };
                hits.snap_btn = snap_rc;
                draw_pill_cached(mem_dc, &snap_rc, br_btn_active, pen_accent, sc(8));
                unsafe {
                    let _ = SelectObject(mem_dc, font_small.into());
                }
                let mut strc = snap_rc;
                draw_text_line(
                    mem_dc,
                    if en { "↓ Current line" } else { "↓ К текущей строке" },
                    &mut strc,
                    CLR_TEXT,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            st.last_sweep_sig = current_sweep_sig(&st, pos_ms);

            unsafe {
                let _ = windows::Win32::Graphics::Gdi::RestoreDC(mem_dc, saved);
            }
        }
    }

    st.last_paint_sig = paint_sig;
    if is_popup {
        st.popup_hits = hits;
    } else {
        st.panel_hits = hits;
    }
    Some((mem_dc, RECT { left: 0, top: 0, right: w, bottom: h }))
    });

    if let Some((mem_dc, br)) = blt_info {
        let bw = (br.right - br.left).max(0);
        let bh = (br.bottom - br.top).max(0);
        if bw > 0 && bh > 0 {
            unsafe {
                let _ = BitBlt(hdc, br.left, br.top, bw, bh, Some(mem_dc), br.left, br.top, SRCCOPY);
            }
        }
    }
}

fn handle_common_msg(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, is_popup: bool) -> Option<LRESULT> {
    match msg {
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            paint_surface(hwnd, hdc, ps.rcPaint, is_popup);
            unsafe {
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        WM_SIZE => {
            if wparam.0 == 1 /* SIZE_MINIMIZED */ {
                sync_timer_now();
                return Some(LRESULT(0));
            }
            LYR.with(|l| {
                if let Ok(mut st) = l.try_borrow_mut() {
                    st.layout_key = (0, 0, 0);
                    st.active_runs_key = (0, 0, 0, None);
                    st.last_paint_sig = PaintSig::default();
                    st.dirty_sweep_only = false;
                }
            });
            update_monitor_hz_if_moved(hwnd);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            sync_timer_now();
            Some(LRESULT(0))
        }
        WM_APP_LYRICS_TICK => {
            if let Some(p) = PACER.get() {
                p.tick_pending.store(false, Ordering::Release);
            }
            if unsafe { IsWindow(Some(hwnd)).as_bool() && IsWindowVisible(hwnd).as_bool() } {
                on_timer_tick(hwnd);
            }
            Some(LRESULT(0))
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32;
            let step = (delta / 120.0) * dpi_scale(72, current_dpi()) as f32;
            LYR.with(|l| {
                let mut st = l.borrow_mut();
                let body_h = if is_popup {
                    st.popup_hits.body_rc.bottom - st.popup_hits.body_rc.top
                } else {
                    st.panel_hits.body_rc.bottom - st.panel_hits.body_rc.top
                };
                let max_s = (st.content_h + st.active_extra_h - body_h).max(0) as f32;
                let want = st.target_scroll_y - step;
                begin_scroll_anim(&mut st, want, max_s, Instant::now());
                if st.data.as_ref().is_some_and(|d| d.synced) {
                    st.user_scroll_until = Some(Instant::now() + Duration::from_millis(4500));
                }
            });
            sync_timer_now();
            Some(LRESULT(0))
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (is_drag, hand, dirty) = LYR.with(|l| {
                let mut st = l.borrow_mut();
                let hits = if is_popup { st.popup_hits } else { st.panel_hits };
                if st.sb_dragging {
                    let body_h = (hits.body_rc.bottom - hits.body_rc.top).max(1);
                    let th_h = (hits.sb_thumb.bottom - hits.sb_thumb.top).max(1);
                    let track_top = hits.sb_track.top;
                    let avail = (hits.sb_track.bottom - hits.sb_track.top - th_h).max(1);
                    let ratio = ((y - st.sb_drag_off_y - track_top) as f32 / avail as f32).clamp(0.0, 1.0);
                    let max_s = (st.content_h + st.active_extra_h - body_h).max(0) as f32;
                    st.scroll_y = ratio * max_s;
                    st.target_scroll_y = st.scroll_y;
                    st.scroll_anim_start = None;
                    if st.data.as_ref().is_some_and(|d| d.synced) {
                        st.user_scroll_until = Some(Instant::now() + Duration::from_millis(4500));
                    }
                    return (true, false, true);
                }

                let mut hand = pt_in(&hits.src_btn, x, y)
                    || (!is_popup && pt_in(&hits.close_btn, x, y))
                    || pt_in(&hits.retry_btn, x, y)
                    || pt_in(&hits.edit_btn, x, y)
                    || pt_in(&hits.snap_btn, x, y);

                let new_hover = if st.load_state == LoadState::Ready
                    && st.data.as_ref().is_some_and(|d| d.synced)
                    && pt_in(&hits.body_rc, x, y)
                    && !pt_in(&hits.snap_btn, x, y)
                    && !pt_in(&hits.sb_track, x, y)
                {
                    let sy = st.scroll_y.round() as i32;
                    let hdr_h = hits.body_rc.top;
                    st.layouts
                        .iter()
                        .find(|ll| {
                            let (ly, lh) = line_top_and_h(ll, st.active_line, st.active_extra_h, st.active_line_h);
                            let top = hdr_h + ly - sy - 3;
                            let bot = top + lh + 6;
                            y >= top && y <= bot
                        })
                        .map(|ll| ll.line_idx)
                } else {
                    None
                };
                if new_hover.is_some() {
                    hand = true;
                }
                let dirty = new_hover != st.hover_line;
                st.hover_line = new_hover;
                (false, hand, dirty)
            });
            unsafe {
                let cur_id = if hand { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cur_id) {
                    SetCursor(Some(cur));
                }
                if dirty || is_drag {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let hits = LYR.with(|l| {
                let st = l.borrow();
                if is_popup {
                    st.popup_hits
                } else {
                    st.panel_hits
                }
            });

            if !is_popup && pt_in(&hits.close_btn, x, y) {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.toggle_lyrics();
                        }
                    }
                });
                return Some(LRESULT(0));
            }
            if pt_in(&hits.src_btn, x, y) {
                open_source_menu(hwnd, hits.src_btn);
                return Some(LRESULT(0));
            }
            if pt_in(&hits.retry_btn, x, y) {
                ensure_loaded_for_active_track(true);
                return Some(LRESULT(0));
            }
            if pt_in(&hits.edit_btn, x, y) {
                let snap = LYR.with(|l| {
                    let st = l.borrow();
                    let t = st.track.clone()?;
                    Some((
                        st.custom_artist.clone().unwrap_or(t.artist),
                        st.custom_title.clone().unwrap_or(t.title),
                        st.english,
                    ))
                });
                if let Some((qa, qt, en)) = snap {
                    if let Some((na, nt)) = prompt_query_dialog(hwnd, &qa, &qt, en) {
                        LYR.with(|l| {
                            let mut st = l.borrow_mut();
                            st.custom_artist = Some(na);
                            st.custom_title = Some(nt);
                        });
                        ensure_loaded_for_active_track(true);
                    }
                }
                return Some(LRESULT(0));
            }
            if pt_in(&hits.snap_btn, x, y) {
                LYR.with(|l| {
                    let mut st = l.borrow_mut();
                    st.user_scroll_until = None;
                });
                on_timer_tick(hwnd);
                return Some(LRESULT(0));
            }
            if pt_in(&hits.sb_track, x, y) {
                LYR.with(|l| {
                    let mut st = l.borrow_mut();
                    st.sb_dragging = true;
                    st.sb_drag_off_y = if pt_in(&hits.sb_thumb, x, y) {
                        y - hits.sb_thumb.top
                    } else {
                        (hits.sb_thumb.bottom - hits.sb_thumb.top) / 2
                    };
                });
                unsafe {
                    let _ = SetCapture(hwnd);
                }
                return Some(LRESULT(0));
            }

            // Click on a synced lyric line -> seek playback directly!
            let seek_ms = LYR.with(|l| {
                let st = l.borrow();
                let data = st.data.as_ref()?;
                if !data.synced || !pt_in(&hits.body_rc, x, y) {
                    return None;
                }
                let sy = st.scroll_y.round() as i32;
                let hdr_h = hits.body_rc.top;
                let lay = st.layouts.iter().find(|ll| {
                    let (ly, lh) = line_top_and_h(ll, st.active_line, st.active_extra_h, st.active_line_h);
                    let top = hdr_h + ly - sy - 3;
                    let bot = top + lh + 6;
                    y >= top && y <= bot
                })?;
                data.lines.get(lay.line_idx)?.start_ms
            });
            if let Some(ms) = seek_ms {
                LYR.with(|l| {
                    if let Ok(mut st) = l.try_borrow_mut() {
                        st.user_scroll_until = None;
                        st.last_pos_ms = ms;
                        st.last_pos_at = None;
                    }
                });
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            if let Some(ref audio) = app.audio {
                                audio.seek(ms as f64 / 1000.0);
                            }
                        }
                    }
                });
                on_timer_tick(hwnd);
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let was = LYR.with(|l| {
                let mut st = l.borrow_mut();
                let d = st.sb_dragging;
                st.sb_dragging = false;
                d
            });
            if was && msg == WM_LBUTTONUP {
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            Some(LRESULT(0))
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_C && unsafe { (GetKeyState(VK_CONTROL) as u16 & 0x8000) != 0 } {
                copy_lyrics_to_clipboard(hwnd);
                return Some(LRESULT(0));
            }
            if is_popup && wparam.0 == VK_ESCAPE {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.set_lyrics_open(false);
                        }
                    }
                });
                return Some(LRESULT(0));
            }
            None
        }
        _ => None,
    }
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(r) = handle_common_msg(hwnd, msg, wparam, lparam, false) {
        return r;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(r) = handle_common_msg(hwnd, msg, wparam, lparam, true) {
        return r;
    }
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = current_dpi();
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: dpi_scale(260, dpi),
                bottom: dpi_scale(200, dpi),
            };
            let ok = AdjustWindowRectExForDpi(&mut rc, WS_OVERLAPPEDWINDOW.0, 0, 0, dpi) != 0;
            if ok {
                mmi.ptMinTrackSize.x = (rc.right - rc.left).max(dpi_scale(276, dpi));
                mmi.ptMinTrackSize.y = (rc.bottom - rc.top).max(dpi_scale(239, dpi));
            } else {
                mmi.ptMinTrackSize.x = dpi_scale(276, dpi);
                mmi.ptMinTrackSize.y = dpi_scale(239, dpi);
            }
            LRESULT(0)
        }
        WM_MOVE => {
            update_monitor_hz_if_moved(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            LYR.with(|l| {
                if let Ok(mut st) = l.try_borrow_mut() {
                    st.layout_key = (0, 0, 0);
                    st.active_runs_key = (0, 0, 0, None);
                    st.hdr_cache.key = (0, 0, 0, false, 0);
                    st.last_paint_sig = PaintSig::default();
                }
            });
            update_monitor_hz_if_moved(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DestroyWindow(hwnd);
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.lyrics_open = false;
                        let _ = InvalidateRect(Some(app.ctrl.btn_lyrics), None, false);
                    }
                }
            });
            sync_timer_now();
            LRESULT(0)
        }
        WM_DESTROY => {
            LYR.with(|l| {
                if let Ok(mut st) = l.try_borrow_mut() {
                    if st.popup_hwnd == hwnd {
                        st.popup_hwnd = HWND::default();
                        st.popup_buf.free_close_icon();
                        st.popup_buf.free_static_gdi();
                        st.popup_buf.free_backbuf();
                        if st.pacer_hwnd == hwnd {
                            st.pacer_hwnd = HWND::default();
                            st.pacer_ns = 0;
                        }
                    }
                }
            });
            pacer_set(0, 0, 0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
