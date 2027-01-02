//! Modeless dark Win32 custom-painted Equalizer & Audio Effects window.
//! - Always opens to the right of the player (clamped/flipped neatly inside the monitor work area).
//! - Single clickable profile selector (`Общий профиль` / per-device overrides / custom named profiles).
//! - AutoEQ headphone correction collapsed into one compact dropdown pill next to Presets.
//! - Double-buffered GDI canvas with PerMonitorV2 DPI scaling and live `|H(e^{jω})|` curve.

use super::{current_dpi, dpi_scale, get_text, set_text, to_wide, APP, THEME};
use crate::audio;
use crate::config;
use crate::eq::{
    self, CompMode, CrossfeedMode, EqProfile, ProfileTarget, BAND_COUNT, BAND_LABELS,
    BUILTIN_PRESETS, EQ_MAX_DB, EQ_MIN_DB, PREAMP_MAX_DB, PREAMP_MIN_DB,
};
use std::cell::{Cell, RefCell};
use std::fs;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, Ellipse, EndPaint, FillRect,
    GetMonitorInfoW, InvalidateRect, LineTo, MonitorFromWindow, MoveToEx, RoundRect, SelectObject,
    SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH,
    DRAW_TEXT_FORMAT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE,
    DT_VCENTER, FF_SWISS, FONT_CLIP_PRECISION, FW_BOLD, FW_NORMAL, HBITMAP, HDC, HFONT,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, ReleaseCapture, SetCapture, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetWindowRect, IsDialogMessageW,
    IsWindow, KillTimer, LoadCursorW, LoadIconW, MessageBoxW, PostQuitMessage, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu,
    TranslateMessage, UnregisterClassW, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOHSCROLL, HMENU, IDC_ARROW, MB_ICONWARNING, MB_OK, MF_CHECKED, MF_GRAYED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_TOPALIGN, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
    WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_QUIT, WM_SETFONT, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const EQ_CLASS_NAME: PCWSTR = w!("VkMusicLiteEqWnd");
const NAME_CLASS_NAME: PCWSTR = w!("VkMusicLiteEqNameDlg");
const WM_DPICHANGED: u32 = 0x02E0;
const WM_CAPTURECHANGED: u32 = 0x0215;
const VK_ESCAPE: usize = 0x1B;
const TIMER_EQ_SAVE: usize = 1;
const LOGICAL_W: i32 = 564;
const LOGICAL_H: i32 = 542;

const CLR_AUTO_EQ_CURVE: u32 = 0x00D8C858; // Soft cyan-teal overlay for AutoEQ response

const ID_NAME_EDIT: usize = 601;
const ID_NAME_OK: usize = 602;
const ID_NAME_CANCEL: usize = 603;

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
    fn GetClipboardData(u_format: u32) -> isize;
}

#[link(name = "kernel32")]
extern "system" {
    fn GlobalLock(hmem: isize) -> *const u16;
    fn GlobalUnlock(hmem: isize) -> i32;
}

const CF_UNICODETEXT: u32 = 13;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragTarget {
    Band(usize),
    Preamp,
    AutoPreamp,
    Bass,
    Treble,
}

#[derive(Default)]
struct DlgBuffers {
    mem_dc: HDC,
    mem_bmp: HBITMAP,
    buf_w: i32,
    buf_h: i32,
    dpi: u32,
    font_norm: HFONT,
    font_small: HFONT,
    font_bold: HFONT,
}

impl DlgBuffers {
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
        self.font_norm = make(12, FW_NORMAL.0 as i32);
        self.font_small = make(11, FW_NORMAL.0 as i32);
        self.font_bold = make(12, FW_BOLD.0 as i32);
        self.dpi = dpi;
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
            for f in [&mut self.font_norm, &mut self.font_small, &mut self.font_bold] {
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

    fn destroy(&mut self) {
        self.free_backbuf();
        self.free_fonts();
        self.dpi = 0;
    }
}

struct EqDlgState {
    hwnd: HWND,
    dpi: u32,
    drag: Option<DragTarget>,
    dirty_save: bool,
    status_msg: Option<String>,
    last_menu_dismiss: Option<(u8, std::time::Instant)>,
    cached_dev_label: Option<(String, String)>,
    bufs: DlgBuffers,
}

impl Default for EqDlgState {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            dpi: 96,
            drag: None,
            dirty_save: false,
            status_msg: None,
            last_menu_dismiss: None,
            cached_dev_label: None,
            bufs: DlgBuffers::default(),
        }
    }
}

const MENU_PROFILE: u8 = 1;
const MENU_PRESET: u8 = 2;
const MENU_AUTOEQ: u8 = 3;

fn should_suppress_menu(kind: u8) -> bool {
    EQ_STATE.with(|s| {
        let mut st = s.borrow_mut();
        if let Some((prev_k, at)) = st.last_menu_dismiss {
            if prev_k == kind && at.elapsed() < std::time::Duration::from_millis(250) {
                st.last_menu_dismiss = None;
                return true;
            }
        }
        st.last_menu_dismiss = None;
        false
    })
}

fn record_menu_dismissed(kind: u8, picked: isize) {
    if picked == 0 {
        EQ_STATE.with(|s| {
            s.borrow_mut().last_menu_dismiss = Some((kind, std::time::Instant::now()));
        });
    } else {
        EQ_STATE.with(|s| {
            s.borrow_mut().last_menu_dismiss = None;
        });
    }
}

thread_local! {
    static EQ_HWND: Cell<isize> = const { Cell::new(0) };
    static EQ_CLASS_OK: Cell<bool> = const { Cell::new(false) };
    static EQ_STATE: RefCell<EqDlgState> = RefCell::new(EqDlgState::default());
    static NAME_DLG_RES: RefCell<Option<String>> = const { RefCell::new(None) };
    static NAME_CLASS_OK: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Copy)]
struct EqLayout {
    dpi: u32,
    btn_power: RECT,
    btn_profile: RECT,
    btn_reset: RECT,
    btn_preset: RECT,
    btn_autoeq: RECT,
    lbl_preamp_info: RECT,
    graph_rc: RECT,
    band_tracks: [RECT; BAND_COUNT],
    band_hits: [RECT; BAND_COUNT],
    band_val_rcs: [RECT; BAND_COUNT],
    band_lbl_rcs: [RECT; BAND_COUNT],
    sl_preamp: RECT,
    sl_auto_preamp: RECT,
    sl_bass: RECT,
    sl_treble: RECT,
    lbl_comp: RECT,
    btn_comp: [RECT; 4],
    lbl_xf: RECT,
    btn_xf: [RECT; 4],
    btn_limiter: RECT,
}

fn mk(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn pt_in(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn compute_layout(w: i32, _h: i32, dpi: u32) -> EqLayout {
    let sc = |v: i32| dpi_scale(v, dpi);
    let pad = sc(14);
    let inner_w = (w - pad * 2).max(sc(200));

    // Row 1: Power | Profile dropdown (Global / Devices / Named) | Reset
    let y1 = sc(12);
    let h1 = sc(28);
    let btn_power = mk(pad, y1, sc(72), h1);
    let btn_reset = mk(w - pad - sc(66), y1, sc(66), h1);
    let btn_profile = mk(
        btn_power.right + sc(8),
        y1,
        (btn_reset.left - btn_power.right - sc(16)).max(sc(120)),
        h1,
    );

    // Row 2: Preset | AutoEQ pill (collapsed) | Effective preamp readout
    let y2 = y1 + h1 + sc(8);
    let h2 = sc(26);
    let btn_preset = mk(pad, y2, sc(196), h2);
    let btn_autoeq = mk(btn_preset.right + sc(8), y2, sc(172), h2);
    let lbl_preamp_info = mk(
        btn_autoeq.right + sc(10),
        y2,
        (w - pad - btn_autoeq.right - sc(10)).max(sc(40)),
        h2,
    );

    // Row 3: Live frequency response curve
    let y3 = y2 + h2 + sc(10);
    let graph_h = sc(92);
    let graph_rc = mk(pad, y3, inner_w, graph_h);

    // Row 4: 10 vertical ISO faders
    let y4 = y3 + graph_h + sc(8);
    let val_h = sc(16);
    let track_h = sc(136);
    let lbl_h = sc(18);
    let col_w = inner_w as f64 / BAND_COUNT as f64;
    let mut band_tracks = [RECT::default(); BAND_COUNT];
    let mut band_hits = [RECT::default(); BAND_COUNT];
    let mut band_val_rcs = [RECT::default(); BAND_COUNT];
    let mut band_lbl_rcs = [RECT::default(); BAND_COUNT];
    for i in 0..BAND_COUNT {
        let x0 = pad + (i as f64 * col_w).round() as i32;
        let x1 = pad + ((i + 1) as f64 * col_w).round() as i32;
        let cx = (x0 + x1) / 2;
        let tw = sc(4).max(4);
        band_val_rcs[i] = mk(x0, y4, x1 - x0, val_h);
        band_tracks[i] = mk(cx - tw / 2, y4 + val_h + sc(3), tw, track_h);
        band_hits[i] = mk(x0, y4 + val_h, x1 - x0, track_h + sc(6));
        band_lbl_rcs[i] = mk(x0, y4 + val_h + track_h + sc(5), x1 - x0, lbl_h);
    }

    // Row 5: 2x2 Tone & Headroom horizontal sliders
    let y5 = y4 + val_h + track_h + sc(5) + lbl_h + sc(10);
    let sl_gap = sc(20);
    let sl_w = (inner_w - sl_gap) / 2;
    let sl_h = sc(38);
    let sl_preamp = mk(pad, y5, sl_w, sl_h);
    let sl_auto_preamp = mk(pad + sl_w + sl_gap, y5, sl_w, sl_h);
    let sl_bass = mk(pad, y5 + sl_h + sc(4), sl_w, sl_h);
    let sl_treble = mk(pad + sl_w + sl_gap, y5 + sl_h + sc(4), sl_w, sl_h);

    // Row 6: Compression (Off + 3 modes)
    let y6 = y5 + sl_h * 2 + sc(16);
    let h6 = sc(26);
    let lbl_comp = mk(pad, y6, sc(94), h6);
    let mut bx = lbl_comp.right + sc(6);
    let pill_ws = [sc(62), sc(68), sc(68), sc(68)];
    let mut btn_comp = [RECT::default(); 4];
    for i in 0..4 {
        btn_comp[i] = mk(bx, y6, pill_ws[i], h6);
        bx += pill_ws[i] + sc(5);
    }

    // Row 7: Crossfeed + Limiter toggle
    let y7 = y6 + h6 + sc(8);
    let lbl_xf = mk(pad, y7, sc(94), h6);
    let mut bx = lbl_xf.right + sc(6);
    let mut btn_xf = [RECT::default(); 4];
    for i in 0..4 {
        btn_xf[i] = mk(bx, y7, pill_ws[i], h6);
        bx += pill_ws[i] + sc(5);
    }
    let btn_limiter = mk(w - pad - sc(118), y7, sc(118), h6);

    EqLayout {
        dpi,
        btn_power,
        btn_profile,
        btn_reset,
        btn_preset,
        btn_autoeq,
        lbl_preamp_info,
        graph_rc,
        band_tracks,
        band_hits,
        band_val_rcs,
        band_lbl_rcs,
        sl_preamp,
        sl_auto_preamp,
        sl_bass,
        sl_treble,
        lbl_comp,
        btn_comp,
        lbl_xf,
        btn_xf,
        btn_limiter,
    }
}

pub fn is_open() -> bool {
    let raw = EQ_HWND.with(|c| c.get());
    if raw == 0 {
        return false;
    }
    unsafe { IsWindow(Some(HWND(raw as *mut _))).as_bool() }
}

pub fn notify_changed() {
    let raw = EQ_HWND.with(|c| c.get());
    if raw != 0 {
        unsafe {
            let _ = InvalidateRect(Some(HWND(raw as *mut _)), None, false);
        }
    }
}

pub fn destroy() {
    let raw = EQ_HWND.with(|c| c.get());
    if raw != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(raw as *mut _));
        }
    }
}

pub fn unregister_class(hinst: HINSTANCE) {
    if EQ_CLASS_OK.with(|c| c.get()) {
        unsafe {
            let _ = UnregisterClassW(EQ_CLASS_NAME, Some(hinst));
        }
        EQ_CLASS_OK.with(|c| c.set(false));
    }
    if NAME_CLASS_OK.with(|c| c.get()) {
        unsafe {
            let _ = UnregisterClassW(NAME_CLASS_NAME, Some(hinst));
        }
        NAME_CLASS_OK.with(|c| c.set(false));
    }
}

/// Computes window position directly to the RIGHT of the player, flipping left / clamping
/// into the monitor work area only if there isn't enough room on the right.
unsafe fn position_right_of_owner(owner: HWND, ww: i32, wh: i32, dpi: u32) -> (i32, i32) {
    let mut owner_rc = RECT::default();
    let _ = GetWindowRect(owner, &mut owner_rc);
    let gap = dpi_scale(8, dpi);
    let mut x = owner_rc.right + gap;
    let mut y = owner_rc.top;

    let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(hmon, &mut mi).as_bool() {
        let wa = mi.rcWork;
        if x + ww > wa.right {
            if owner_rc.left - gap - ww >= wa.left {
                x = owner_rc.left - gap - ww;
            } else {
                x = (wa.right - ww).max(wa.left);
            }
        }
        y = y.clamp(wa.top, (wa.bottom - wh).max(wa.top));
    }
    (x, y)
}

pub fn open(owner: HWND) {
    let dpi = current_dpi();
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: dpi_scale(LOGICAL_W, dpi),
        bottom: dpi_scale(LOGICAL_H, dpi),
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rc, style.0, 0, 0, dpi);
    }
    let ww = rc.right - rc.left;
    let wh = rc.bottom - rc.top;
    let (x, y) = unsafe { position_right_of_owner(owner, ww, wh, dpi) };

    if is_open() {
        let hwnd = HWND(EQ_HWND.with(|c| c.get()) as *mut _);
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        return;
    }

    let en = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|app| app.cfg.english))
            .unwrap_or(false)
    });

    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        if !EQ_CLASS_OK.with(|c| c.get()) {
            let icon = LoadIconW(Some(hinst), PCWSTR(1 as *const u16)).unwrap_or_default();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(eq_wnd_proc),
                hInstance: hinst,
                hIcon: icon,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: EQ_CLASS_NAME,
                ..Default::default()
            };
            if RegisterClassW(&wc) != 0 {
                EQ_CLASS_OK.with(|c| c.set(true));
            }
        }

        let title = to_wide(if en {
            "VK Tiny — Equalizer"
        } else {
            "VK Tiny — Эквалайзер"
        });
        EQ_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.dpi = dpi;
            st.drag = None;
            st.dirty_save = false;
            st.status_msg = None;
        });

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            EQ_CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(style.0),
            x,
            y,
            ww,
            wh,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        if hwnd.is_invalid() {
            return;
        }
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
        EQ_HWND.with(|c| c.set(hwnd.0 as isize));
        EQ_STATE.with(|s| s.borrow_mut().hwnd = hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

struct Snapshot {
    profile: EqProfile,
    profile_label: String,
    profile_is_custom: bool,
    english: bool,
    sample_rate: f64,
    accent: u32,
    btn_active: u32,
}

fn target_display_name(
    target: &ProfileTarget,
    active_dev_id: &str,
    active_dev_name: &str,
    has_override: bool,
    en: bool,
) -> (String, bool) {
    match target {
        ProfileTarget::Global => (
            if en {
                "Global profile".into()
            } else {
                "Общий профиль".into()
            },
            false,
        ),
        ProfileTarget::Device(id) => {
            let name = if id == active_dev_id && !active_dev_name.is_empty() {
                active_dev_name.to_string()
            } else {
                // Cache friendly name for off-line/non-active endpoints so WM_PAINT never hits HKLM at 60 FPS.
                EQ_STATE.with(|s| {
                    let mut st = s.borrow_mut();
                    if let Some((ref cid, ref cname)) = st.cached_dev_label {
                        if cid == id {
                            return cname.clone();
                        }
                    }
                    let looked = audio::list_output_devices()
                        .into_iter()
                        .find(|(did, _)| did == id)
                        .map(|(_, n)| n)
                        .unwrap_or_else(|| id.clone());
                    st.cached_dev_label = Some((id.clone(), looked.clone()));
                    looked
                })
            };
            if has_override {
                (name, true)
            } else {
                let sfx = if en { " (= Global)" } else { " (= общий)" };
                (format!("{name}{sfx}"), false)
            }
        }
        ProfileTarget::Named(name) => (name.clone(), true),
    }
}

fn read_snapshot() -> Snapshot {
    let pal = THEME.with(|t| t.get().palette);
    APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| {
                let app = b.as_ref()?;
                let sr = app.audio.as_ref().map_or(48_000.0, |e| {
                    e.state
                        .device_sr
                        .load(std::sync::atomic::Ordering::Relaxed)
                        .max(8_000) as f64
                });
                let has_ov = matches!(
                    &app.cfg.eq.selected,
                    ProfileTarget::Device(id) if app.cfg.eq.device_profiles.contains_key(id)
                );
                let (label, is_custom) = target_display_name(
                    &app.cfg.eq.selected,
                    &app.active_audio_device_id,
                    &app.active_audio_device_name,
                    has_ov,
                    app.cfg.english,
                );
                Some(Snapshot {
                    profile: app.cfg.eq.active_profile(),
                    profile_label: label,
                    profile_is_custom: is_custom,
                    english: app.cfg.english,
                    sample_rate: sr,
                    accent: pal.accent,
                    btn_active: pal.btn_active,
                })
            })
            .unwrap_or(Snapshot {
                profile: EqProfile::default(),
                profile_label: "Общий профиль".into(),
                profile_is_custom: false,
                english: false,
                sample_rate: 48_000.0,
                accent: pal.accent,
                btn_active: pal.btn_active,
            })
    })
}

fn mutate_profile(hwnd: HWND, f: impl FnOnce(&mut EqProfile)) {
    mutate_with_settings(hwnd, |p, _| f(p));
}

fn mutate_with_settings(
    hwnd: HWND,
    f: impl FnOnce(&mut EqProfile, &[eq::CustomEqPreset]),
) {
    let mut changed = false;
    APP.with(|a| {
        if let Ok(mut b) = a.try_borrow_mut() {
            if let Some(app) = b.as_mut() {
                let prev = app.cfg.eq.active_profile();
                let mut p = prev.clone();
                f(&mut p, &app.cfg.eq.custom_presets);
                p.clamp();
                if p == prev {
                    return;
                }
                changed = true;
                app.cfg.eq.save_active_profile(p.clone());
                if let Some(ref audio) = app.audio {
                    audio.set_eq_profile(&p);
                }
                unsafe {
                    let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                }
            }
        }
    });
    if !changed {
        return;
    }
    EQ_STATE.with(|s| {
        s.borrow_mut().dirty_save = true;
    });
    unsafe {
        let _ = SetTimer(Some(hwnd), TIMER_EQ_SAVE, 300, None);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn flush_save(hwnd: HWND) {
    let dirty = EQ_STATE.with(|s| {
        let mut st = s.borrow_mut();
        let d = st.dirty_save;
        st.dirty_save = false;
        d
    });
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_EQ_SAVE);
    }
    if dirty {
        APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    config::save_config(&app.cfg);
                }
            }
        });
    }
}

fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let out = if h != 0 {
            let ptr = GlobalLock(h);
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < 65_536 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                let _ = GlobalUnlock(h);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        let _ = CloseClipboard();
        out
    }
}

fn pick_autoeq_file(hwnd: HWND, en: bool) -> Option<(String, String)> {
    let mut file_buf = [0u16; 1024];
    let filter: Vec<u16> = "AutoEQ / Text (*.txt)\0*.txt\0All files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = to_wide(if en {
        "Open AutoEQ / Equalizer APO file"
    } else {
        "Открыть файл AutoEQ / Equalizer APO"
    });
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    if !unsafe { GetOpenFileNameW(&mut ofn).as_bool() } {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path_str = String::from_utf16_lossy(&file_buf[..len]);
    let path = std::path::Path::new(&path_str);
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "AutoEQ".into());
    let content = fs::read_to_string(path).ok()?;
    Some((name, content))
}

fn apply_autoeq_import(hwnd: HWND, text: &str, fallback_name: &str, en: bool) {
    match eq::parse_autoeq_text(text, fallback_name) {
        Ok(prof) => {
            let msg = format!("✓ {} ({})", prof.name, prof.filters.len());
            mutate_profile(hwnd, |p| {
                p.enabled = true;
                p.auto_eq_enabled = true;
                p.auto_eq = Some(prof);
            });
            EQ_STATE.with(|s| s.borrow_mut().status_msg = Some(msg));
        }
        Err(_) => {
            let cap = to_wide("AutoEQ");
            let body = to_wide(if en {
                "Could not find Equalizer APO ParametricEQ or GraphicEQ filters in the text.\n\nSupported:\n• Preamp: -5.4 dB / Filter 1: ON PK Fc 100 Hz Gain 3 dB Q 1.0\n• GraphicEQ: 25 -2.0; 100 3.0; ..."
            } else {
                "Не найдены фильтры Equalizer APO (ParametricEQ или GraphicEQ).\n\nПоддерживаются:\n• Preamp: -5.4 dB / Filter 1: ON PK Fc 100 Hz Gain 3 dB Q 1.0\n• GraphicEQ: 25 -2.0; 100 3.0; ..."
            });
            unsafe {
                let _ = MessageBoxW(
                    Some(hwnd),
                    PCWSTR(body.as_ptr()),
                    PCWSTR(cap.as_ptr()),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }
}

fn client_anchor_to_screen(hwnd: HWND, anchor: &RECT) -> POINT {
    unsafe {
        let mut wrc = RECT::default();
        let _ = GetWindowRect(hwnd, &mut wrc);
        let mut crc = RECT::default();
        let _ = GetClientRect(hwnd, &mut crc);
        let border_x = ((wrc.right - wrc.left) - (crc.right - crc.left)) / 2;
        let top_h = (wrc.bottom - wrc.top) - (crc.bottom - crc.top) - border_x;
        POINT {
            x: anchor.left + wrc.left + border_x,
            y: anchor.bottom + wrc.top + top_h,
        }
    }
}

unsafe extern "system" fn name_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let hdc = HDC(wparam.0 as *mut _);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let br = THEME.with(|t| t.get().brush_bg);
            FillRect(hdc, &rc, br);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(super::theme::CLR_TEXT));
            SetBkMode(hdc, TRANSPARENT);
            LRESULT(THEME.with(|t| t.get().brush_bg.0 as isize))
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            SetTextColor(hdc, COLORREF(super::theme::CLR_TEXT));
            SetBkColor(hdc, COLORREF(super::theme::CLR_EDIT_BG));
            LRESULT(THEME.with(|t| t.get().brush_edit.0 as isize))
        }
        WM_CTLCOLORBTN => {
            LRESULT(THEME.with(|t| t.get().brush_hdr.0 as isize))
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id == ID_NAME_OK || id == 1 /* IDOK */ {
                if let Ok(ed) = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(
                    Some(hwnd),
                    ID_NAME_EDIT as i32,
                ) {
                    let txt = get_text(ed).trim().to_string();
                    if !txt.is_empty() {
                        NAME_DLG_RES.with(|r| *r.borrow_mut() = Some(txt));
                    }
                }
                let _ = DestroyWindow(hwnd);
            } else if id == ID_NAME_CANCEL || id == 2 /* IDCANCEL */ {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn prompt_name_dialog(
    owner: HWND,
    title: &str,
    prompt: &str,
    ok_label: &str,
    en: bool,
) -> Option<String> {
    NAME_DLG_RES.with(|r| *r.borrow_mut() = None);
    let dpi = EQ_STATE.with(|s| s.borrow().dpi.max(96));
    let sc = |v: i32| dpi_scale(v, dpi);
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        if !NAME_CLASS_OK.with(|c| c.get()) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(name_dlg_proc),
                hInstance: hinst,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: NAME_CLASS_NAME,
                ..Default::default()
            };
            if RegisterClassW(&wc) != 0 {
                NAME_CLASS_OK.with(|c| c.set(true));
            }
        }
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: sc(320),
            bottom: sc(116),
        };
        let _ = AdjustWindowRectExForDpi(&mut rc, style.0, 0, 0, dpi);
        let ww = rc.right - rc.left;
        let wh = rc.bottom - rc.top;
        let mut orc = RECT::default();
        let _ = GetWindowRect(owner, &mut orc);
        let x = orc.left + ((orc.right - orc.left) - ww) / 2;
        let y = orc.top + ((orc.bottom - orc.top) - wh) / 2;

        let cap = to_wide(title);
        let dlg = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            NAME_CLASS_NAME,
            PCWSTR(cap.as_ptr()),
            WINDOW_STYLE(style.0),
            x,
            y,
            ww,
            wh,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if dlg.is_invalid() {
            return None;
        }
        let _ = EnableWindow(owner, false);
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
        let font = EQ_STATE.with(|s| s.borrow().bufs.font_norm);
        let lbl = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR(to_wide(prompt).as_ptr()),
            WS_CHILD | WS_VISIBLE,
            sc(14),
            sc(12),
            sc(292),
            sc(20),
            Some(dlg),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let ed = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            sc(14),
            sc(36),
            sc(292),
            sc(26),
            Some(dlg),
            Some(HMENU(ID_NAME_EDIT as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let ok = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(to_wide(ok_label).as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            sc(138),
            sc(74),
            sc(80),
            sc(28),
            Some(dlg),
            Some(HMENU(ID_NAME_OK as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let cancel = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("BUTTON"),
            PCWSTR(to_wide(if en { "Cancel" } else { "Отмена" }).as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            sc(226),
            sc(74),
            sc(80),
            sc(28),
            Some(dlg),
            Some(HMENU(ID_NAME_CANCEL as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        for ctl in [lbl, ed, ok, cancel] {
            SendMessageW(ctl, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(0)));
        }
        let _ = SetWindowTheme(ed, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(ok, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(cancel, w!("DarkMode_Explorer"), None);
        set_text(ed, "");
        let _ = SetFocus(Some(ed));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_QUIT {
                break;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
    }
    NAME_DLG_RES.with(|r| r.borrow_mut().take())
}

fn show_profile_menu(hwnd: HWND, anchor: &RECT) {
    let (selected, active_dev_id, overrides, named_list, en) = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| {
                let app = b.as_ref()?;
                let ov: Vec<String> = app.cfg.eq.device_profiles.keys().cloned().collect();
                let named: Vec<String> = app
                    .cfg
                    .eq
                    .named_profiles
                    .iter()
                    .map(|n| n.name.clone())
                    .collect();
                Some((
                    app.cfg.eq.selected.clone(),
                    app.active_audio_device_id.clone(),
                    ov,
                    named,
                    app.cfg.english,
                ))
            })
            .unwrap_or((ProfileTarget::Global, String::new(), Vec::new(), Vec::new(), false))
    });

    let devices = audio::list_output_devices();
    #[derive(Clone)]
    enum Act {
        Select(ProfileTarget),
        ResetDevice(String),
        DeleteNamed(String),
        CreateNamed,
    }
    let mut actions: Vec<Act> = Vec::new();

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        // Global profile
        actions.push(Act::Select(ProfileTarget::Global));
        let g_lbl = to_wide(if en { "Global profile" } else { "Общий профиль" });
        let g_flags = MF_STRING
            | if selected == ProfileTarget::Global {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
        let _ = AppendMenuW(menu, g_flags, actions.len(), PCWSTR(g_lbl.as_ptr()));

        // Active audio output devices
        if !devices.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for (did, dname) in &devices {
                let is_cur = *did == active_dev_id;
                let has_ov = overrides.iter().any(|k| k == did);
                let dot = if is_cur { "• " } else { "" };
                let sfx = if has_ov {
                    if en { "  [custom]" } else { "  [свой]" }
                } else if en {
                    "  [= global]"
                } else {
                    "  [= общий]"
                };
                let label = to_wide(&format!("{dot}{dname}{sfx}"));
                let flags = MF_STRING
                    | if selected == ProfileTarget::Device(did.clone()) {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                actions.push(Act::Select(ProfileTarget::Device(did.clone())));
                let _ = AppendMenuW(menu, flags, actions.len(), PCWSTR(label.as_ptr()));
            }
            if let ProfileTarget::Device(ref cur_sel_id) = selected {
                if overrides.iter().any(|k| k == cur_sel_id) {
                    actions.push(Act::ResetDevice(cur_sel_id.clone()));
                    let rl = to_wide(if en {
                        "Revert device to Global"
                    } else {
                        "Сбросить устройство к общему"
                    });
                    let _ = AppendMenuW(menu, MF_STRING, actions.len(), PCWSTR(rl.as_ptr()));
                }
            }
        }

        // Custom named profiles
        if !named_list.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for name in &named_list {
                let label = to_wide(name);
                let flags = MF_STRING
                    | if selected == ProfileTarget::Named(name.clone()) {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                actions.push(Act::Select(ProfileTarget::Named(name.clone())));
                let _ = AppendMenuW(menu, flags, actions.len(), PCWSTR(label.as_ptr()));
            }
            if let ProfileTarget::Named(ref cur_name) = selected {
                actions.push(Act::DeleteNamed(cur_name.clone()));
                let dl = to_wide(&if en {
                    format!("Delete profile \"{cur_name}\"")
                } else {
                    format!("Удалить профиль «{cur_name}»")
                });
                let _ = AppendMenuW(menu, MF_STRING, actions.len(), PCWSTR(dl.as_ptr()));
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        actions.push(Act::CreateNamed);
        let cl = to_wide(if en {
            "+ Create profile..."
        } else {
            "+ Создать профиль..."
        });
        let _ = AppendMenuW(menu, MF_STRING, actions.len(), PCWSTR(cl.as_ptr()));

        let pt = client_anchor_to_screen(hwnd, anchor);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        record_menu_dismissed(MENU_PROFILE, picked.0 as isize);

        let idx = picked.0 as usize;
        if idx == 0 || idx > actions.len() {
            return;
        }
        match &actions[idx - 1] {
            Act::Select(target) => {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.cfg.eq.selected = target.clone();
                            let p = app.cfg.eq.active_profile();
                            if let Some(ref audio) = app.audio {
                                audio.set_eq_profile(&p);
                            }
                            config::save_config(&app.cfg);
                            let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                        }
                    }
                });
                EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            Act::ResetDevice(did) => {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.cfg.eq.remove_device_override(did);
                            let p = app.cfg.eq.active_profile();
                            if let Some(ref audio) = app.audio {
                                audio.set_eq_profile(&p);
                            }
                            config::save_config(&app.cfg);
                            let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                        }
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            Act::DeleteNamed(name) => {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.cfg.eq.delete_named_profile(name);
                            let p = app.cfg.eq.active_profile();
                            if let Some(ref audio) = app.audio {
                                audio.set_eq_profile(&p);
                            }
                            config::save_config(&app.cfg);
                            let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                        }
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            Act::CreateNamed => {
                let (title, prompt, ok_lbl) = if en {
                    ("New profile", "Profile name (copies Global):", "Create")
                } else {
                    ("Новый профиль", "Название профиля (копия Общего):", "Создать")
                };
                if let Some(new_name) = prompt_name_dialog(hwnd, title, prompt, ok_lbl, en) {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if app.cfg.eq.create_named_profile(&new_name).is_some() {
                                    let p = app.cfg.eq.active_profile();
                                    if let Some(ref audio) = app.audio {
                                        audio.set_eq_profile(&p);
                                    }
                                    config::save_config(&app.cfg);
                                    let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                                }
                            }
                        }
                    });
                    EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
    }
}

fn show_autoeq_menu(hwnd: HWND, anchor: &RECT) {
    let snap = read_snapshot();
    let en = snap.english;
    let has_prof = snap.profile.auto_eq.is_some();
    let aeq_on = snap.profile.auto_eq_enabled && has_prof;
    let aeq_name = snap
        .profile
        .auto_eq
        .as_ref()
        .map(|a| format!("{} ({})", a.name, a.filters.len()))
        .unwrap_or_default();

    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let tgl_lbl = to_wide(if en {
            "Enable correction"
        } else {
            "Включить коррекцию"
        });
        let mut tgl_flags = MF_STRING | if aeq_on { MF_CHECKED } else { MF_UNCHECKED };
        if !has_prof {
            tgl_flags |= MF_GRAYED;
        }
        let _ = AppendMenuW(menu, tgl_flags, 1, PCWSTR(tgl_lbl.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let paste_lbl = to_wide(if en {
            "Paste from clipboard (AutoEQ / GraphicEQ)"
        } else {
            "Вставить из буфера (AutoEQ / GraphicEQ)"
        });
        let _ = AppendMenuW(menu, MF_STRING, 2, PCWSTR(paste_lbl.as_ptr()));
        let file_lbl = to_wide(if en {
            "Load from file (.txt)..."
        } else {
            "Загрузить из файла (.txt)..."
        });
        let _ = AppendMenuW(menu, MF_STRING, 3, PCWSTR(file_lbl.as_ptr()));
        if has_prof {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let del_lbl = to_wide(&if en {
                format!("Remove \"{aeq_name}\"")
            } else {
                format!("Удалить «{aeq_name}»")
            });
            let _ = AppendMenuW(menu, MF_STRING, 4, PCWSTR(del_lbl.as_ptr()));
        }

        let pt = client_anchor_to_screen(hwnd, anchor);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        record_menu_dismissed(MENU_AUTOEQ, picked.0 as isize);
        match picked.0 {
            1 if has_prof => {
                mutate_profile(hwnd, |p| {
                    p.auto_eq_enabled = !p.auto_eq_enabled;
                    if p.auto_eq_enabled {
                        p.enabled = true;
                    }
                });
            }
            2 => {
                if let Some(txt) = read_clipboard_text(hwnd) {
                    apply_autoeq_import(hwnd, &txt, "AutoEQ", en);
                }
            }
            3 => {
                if let Some((name, txt)) = pick_autoeq_file(hwnd, en) {
                    apply_autoeq_import(hwnd, &txt, &name, en);
                }
            }
            4 => {
                mutate_profile(hwnd, |p| {
                    p.auto_eq_enabled = false;
                    p.auto_eq = None;
                });
                EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
            }
            _ => {}
        }
    }
}

fn show_preset_menu(hwnd: HWND, anchor: &RECT, cur_preset: &str, en: bool) {
    let custom: Vec<eq::CustomEqPreset> = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|app| app.cfg.eq.custom_presets.clone()))
            .unwrap_or_default()
    });
    enum PAct {
        Builtin(usize),
        Custom(usize),
        DeleteCustom(String),
        SaveCustom,
    }
    let mut acts: Vec<PAct> = Vec::new();
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        for (idx, p) in BUILTIN_PRESETS.iter().enumerate() {
            let lbl = to_wide(if en { p.label_en } else { p.label_ru });
            let flags = MF_STRING | if cur_preset == p.id { MF_CHECKED } else { MF_UNCHECKED };
            acts.push(PAct::Builtin(idx));
            let _ = AppendMenuW(menu, flags, acts.len(), PCWSTR(lbl.as_ptr()));
        }
        if !custom.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            for (idx, cp) in custom.iter().enumerate() {
                let lbl = to_wide(&cp.name);
                let flags = MF_STRING
                    | if cur_preset == cp.name {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                acts.push(PAct::Custom(idx));
                let _ = AppendMenuW(menu, flags, acts.len(), PCWSTR(lbl.as_ptr()));
            }
            if custom.iter().any(|cp| cp.name == cur_preset) {
                acts.push(PAct::DeleteCustom(cur_preset.to_string()));
                let dl = to_wide(&if en {
                    format!("Delete preset \"{cur_preset}\"")
                } else {
                    format!("Удалить пресет «{cur_preset}»")
                });
                let _ = AppendMenuW(menu, MF_STRING, acts.len(), PCWSTR(dl.as_ptr()));
            }
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        acts.push(PAct::SaveCustom);
        let sl = to_wide(if en {
            "+ Save preset..."
        } else {
            "+ Сохранить пресет..."
        });
        let _ = AppendMenuW(menu, MF_STRING, acts.len(), PCWSTR(sl.as_ptr()));

        let pt = client_anchor_to_screen(hwnd, anchor);
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        record_menu_dismissed(MENU_PRESET, picked.0 as isize);
        let idx = picked.0 as usize;
        if idx == 0 || idx > acts.len() {
            return;
        }
        match &acts[idx - 1] {
            PAct::Builtin(bi) => {
                let preset = &BUILTIN_PRESETS[*bi];
                mutate_profile(hwnd, |p| {
                    p.bands_db = preset.bands_db;
                    p.preset = preset.id.to_string();
                    p.enabled = true;
                });
                EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
            }
            PAct::Custom(ci) => {
                let cp = &custom[*ci];
                let bands = cp.bands_db;
                let cname = cp.name.clone();
                mutate_profile(hwnd, |p| {
                    p.bands_db = bands;
                    p.preset = cname;
                    p.enabled = true;
                });
                EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
            }
            PAct::DeleteCustom(name) => {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.cfg.eq.delete_custom_preset(name);
                            let mut p = app.cfg.eq.active_profile();
                            p.sync_preset_name(&app.cfg.eq.custom_presets);
                            app.cfg.eq.save_active_profile(p);
                            config::save_config(&app.cfg);
                        }
                    }
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            PAct::SaveCustom => {
                let (title, prompt, ok_lbl) = if en {
                    ("Save preset", "Preset name (current 10 bands):", "Save")
                } else {
                    ("Сохранить пресет", "Название пресета (текущие 10 полос):", "Сохранить")
                };
                if let Some(new_name) = prompt_name_dialog(hwnd, title, prompt, ok_lbl, en) {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                let mut p = app.cfg.eq.active_profile();
                                if let Some(saved) = app.cfg.eq.save_custom_preset(&new_name, p.bands_db) {
                                    p.preset = saved;
                                    app.cfg.eq.save_active_profile(p);
                                    config::save_config(&app.cfg);
                                }
                            }
                        }
                    });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
        }
    }
}

fn horizontal_slider_track_rect(box_rc: &RECT, dpi: u32) -> RECT {
    let sc = |v: i32| dpi_scale(v, dpi);
    let th = sc(4).max(4);
    RECT {
        left: box_rc.left + sc(6),
        top: box_rc.bottom - sc(12),
        right: box_rc.right - sc(6),
        bottom: box_rc.bottom - sc(12) + th,
    }
}

fn apply_drag(hwnd: HWND, target: DragTarget, x: i32, y: i32, lay: &EqLayout) {
    match target {
        DragTarget::Band(i) => {
            let tr = &lay.band_tracks[i];
            let frac = 1.0 - ((y - tr.top) as f32 / (tr.bottom - tr.top).max(1) as f32).clamp(0.0, 1.0);
            let snapped = ((EQ_MIN_DB + frac * (EQ_MAX_DB - EQ_MIN_DB)) * 2.0).round() / 2.0;
            mutate_with_settings(hwnd, |p, custom| {
                p.bands_db[i] = snapped.clamp(EQ_MIN_DB, EQ_MAX_DB);
                p.sync_preset_name(custom);
                p.enabled = true;
            });
        }
        DragTarget::Preamp => {
            let tr = horizontal_slider_track_rect(&lay.sl_preamp, lay.dpi);
            let frac = ((x - tr.left) as f32 / (tr.right - tr.left).max(1) as f32).clamp(0.0, 1.0);
            let snapped =
                ((PREAMP_MIN_DB + frac * (PREAMP_MAX_DB - PREAMP_MIN_DB)) * 2.0).round() / 2.0;
            mutate_profile(hwnd, |p| {
                p.preamp_db = snapped.clamp(PREAMP_MIN_DB, PREAMP_MAX_DB);
                p.enabled = true;
            });
        }
        DragTarget::AutoPreamp => {
            let tr = horizontal_slider_track_rect(&lay.sl_auto_preamp, lay.dpi);
            let frac = ((x - tr.left) as f32 / (tr.right - tr.left).max(1) as f32).clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u8;
            mutate_profile(hwnd, |p| p.auto_preamp_pct = pct.min(100));
        }
        DragTarget::Bass => {
            let tr = horizontal_slider_track_rect(&lay.sl_bass, lay.dpi);
            let frac = ((x - tr.left) as f32 / (tr.right - tr.left).max(1) as f32).clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u8;
            mutate_profile(hwnd, |p| {
                p.bass_pct = pct.min(100);
                p.enabled = true;
            });
        }
        DragTarget::Treble => {
            let tr = horizontal_slider_track_rect(&lay.sl_treble, lay.dpi);
            let frac = ((x - tr.left) as f32 / (tr.right - tr.left).max(1) as f32).clamp(0.0, 1.0);
            let pct = (frac * 100.0).round() as u8;
            mutate_profile(hwnd, |p| {
                p.treble_pct = pct.min(100);
                p.enabled = true;
            });
        }
    }
}

fn draw_pill(
    hdc: HDC,
    rc: &RECT,
    text: &str,
    active: bool,
    font: HFONT,
    accent: u32,
    btn_active: u32,
    dpi: u32,
) {
    unsafe {
        let br = CreateSolidBrush(COLORREF(if active {
            btn_active
        } else {
            super::theme::CLR_BTN_BG
        }));
        let pen = CreatePen(
            PS_SOLID,
            1,
            COLORREF(if active {
                accent
            } else {
                super::theme::CLR_BTN_BORDER
            }),
        );
        let old_p = SelectObject(hdc, pen.into());
        let old_b = SelectObject(hdc, br.into());
        let r = dpi_scale(8, dpi);
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, r, r);
        SelectObject(hdc, old_p);
        SelectObject(hdc, old_b);
        let _ = DeleteObject(pen.into());
        let _ = DeleteObject(br.into());

        let old_f = SelectObject(hdc, font.into());
        SetTextColor(hdc, COLORREF(super::theme::CLR_TEXT));
        let mut tr = RECT {
            left: rc.left + dpi_scale(6, dpi),
            top: rc.top,
            right: rc.right - dpi_scale(6, dpi),
            bottom: rc.bottom,
        };
        let mut w = to_wide(text);
        let _ = DrawTextW(
            hdc,
            &mut w,
            &mut tr,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
    }
}

fn draw_text_rc(hdc: HDC, rc: &RECT, text: &str, clr: u32, font: HFONT, flags: u32) {
    unsafe {
        let old_f = SelectObject(hdc, font.into());
        SetTextColor(hdc, COLORREF(clr));
        let mut tr = *rc;
        let mut w = to_wide(text);
        let _ = DrawTextW(
            hdc,
            &mut w,
            &mut tr,
            DRAW_TEXT_FORMAT(flags) | DT_NOPREFIX | DT_SINGLELINE,
        );
        SelectObject(hdc, old_f);
    }
}

fn draw_hslider(
    hdc: HDC,
    box_rc: &RECT,
    label: &str,
    val_text: &str,
    frac: f32,
    bipolar: bool,
    accent: u32,
    enabled: bool,
    font_norm: HFONT,
    font_small: HFONT,
    dpi: u32,
) {
    let lbl_rc = RECT {
        left: box_rc.left,
        top: box_rc.top,
        right: box_rc.right - dpi_scale(84, dpi),
        bottom: box_rc.top + dpi_scale(18, dpi),
    };
    let val_rc = RECT {
        left: lbl_rc.right,
        top: box_rc.top,
        right: box_rc.right,
        bottom: box_rc.top + dpi_scale(18, dpi),
    };
    draw_text_rc(
        hdc,
        &lbl_rc,
        label,
        if enabled {
            super::theme::CLR_TEXT
        } else {
            super::theme::CLR_MUTED
        },
        font_norm,
        (DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS).0,
    );
    draw_text_rc(
        hdc,
        &val_rc,
        val_text,
        super::theme::CLR_MUTED,
        font_small,
        (DT_RIGHT | DT_VCENTER).0,
    );

    let tr = horizontal_slider_track_rect(box_rc, dpi);
    let tw = (tr.right - tr.left).max(1);
    let fill_clr = if enabled {
        accent
    } else {
        super::theme::CLR_MUTED
    };
    unsafe {
        let br_tr = CreateSolidBrush(COLORREF(super::theme::CLR_TRACK_BG));
        let _ = FillRect(hdc, &tr, br_tr);
        let _ = DeleteObject(br_tr.into());

        let fx = tr.left + (frac.clamp(0.0, 1.0) * tw as f32).round() as i32;
        let start_x = if bipolar {
            tr.left
                + (((0.0 - PREAMP_MIN_DB) / (PREAMP_MAX_DB - PREAMP_MIN_DB)) * tw as f32).round()
                    as i32
        } else {
            tr.left
        };
        if bipolar {
            let tick = RECT {
                left: start_x,
                top: tr.top - dpi_scale(3, dpi),
                right: start_x + 1,
                bottom: tr.bottom + dpi_scale(3, dpi),
            };
            let br_tk = CreateSolidBrush(COLORREF(super::theme::CLR_BTN_BORDER));
            let _ = FillRect(hdc, &tick, br_tk);
            let _ = DeleteObject(br_tk.into());
        }
        let fill_rc = RECT {
            left: start_x.min(fx),
            top: tr.top,
            right: start_x.max(fx),
            bottom: tr.bottom,
        };
        let br_fill = CreateSolidBrush(COLORREF(fill_clr));
        let _ = FillRect(hdc, &fill_rc, br_fill);

        let r = dpi_scale(5, dpi);
        let cy = (tr.top + tr.bottom) / 2;
        let pen_th = CreatePen(PS_SOLID, 1, COLORREF(super::theme::CLR_BG));
        let op = SelectObject(hdc, pen_th.into());
        let ob = SelectObject(hdc, br_fill.into());
        let _ = Ellipse(hdc, fx - r, cy - r, fx + r + 1, cy + r + 1);
        SelectObject(hdc, op);
        SelectObject(hdc, ob);
        let _ = DeleteObject(pen_th.into());
        let _ = DeleteObject(br_fill.into());
    }
}

fn paint_eq(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut crc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut crc);
    }
    let w = (crc.right - crc.left).max(1);
    let h = (crc.bottom - crc.top).max(1);
    let snap = read_snapshot();

    EQ_STATE.with(|s| {
        let mut st = s.borrow_mut();
        let dpi = st.dpi.max(96);
        let lay = compute_layout(w, h, dpi);
        st.bufs.ensure_fonts(dpi);
        st.bufs.ensure_backbuf(hdc, w, h);
        let mem = st.bufs.mem_dc;
        let f_norm = st.bufs.font_norm;
        let f_small = st.bufs.font_small;
        let f_bold = st.bufs.font_bold;
        let status_opt = st.status_msg.clone();
        let en = snap.english;
        let p = &snap.profile;
        let sc = |v: i32| dpi_scale(v, dpi);

        unsafe {
            let br_bg = CreateSolidBrush(COLORREF(super::theme::CLR_BG));
            let _ = FillRect(mem, &crc, br_bg);
            let _ = DeleteObject(br_bg.into());
            SetBkMode(mem, TRANSPARENT);
        }

        // Row 1: Power | Profile selector (Global / Devices / Named) | Reset
        let pwr_lbl = if p.enabled {
            if en { "ON" } else { "ВКЛ" }
        } else if en {
            "OFF"
        } else {
            "ВЫКЛ"
        };
        draw_pill(
            mem,
            &lay.btn_power,
            pwr_lbl,
            p.enabled,
            f_bold,
            snap.accent,
            snap.btn_active,
            dpi,
        );
        draw_pill(
            mem,
            &lay.btn_profile,
            &format!("{} ▾", snap.profile_label),
            snap.profile_is_custom,
            f_norm,
            snap.accent,
            snap.btn_active,
            dpi,
        );
        draw_pill(
            mem,
            &lay.btn_reset,
            if en { "Reset" } else { "Сброс" },
            false,
            f_small,
            snap.accent,
            snap.btn_active,
            dpi,
        );

        // Row 2: Preset | Collapsed AutoEQ pill | Effective preamp
        let preset_disp = BUILTIN_PRESETS
            .iter()
            .find(|bp| bp.id == p.preset)
            .map(|bp| if en { bp.label_en } else { bp.label_ru })
            .unwrap_or_else(|| {
                if p.preset == "Custom" {
                    if en { "Custom" } else { "Пользовательский" }
                } else {
                    p.preset.as_str()
                }
            });
        let preset_txt = if en {
            format!("Preset: {preset_disp} ▾")
        } else {
            format!("Пресет: {preset_disp} ▾")
        };
        draw_pill(
            mem,
            &lay.btn_preset,
            &preset_txt,
            false,
            f_norm,
            snap.accent,
            snap.btn_active,
            dpi,
        );

        let aeq_active = p.auto_eq_enabled && p.auto_eq.is_some();
        let aeq_txt = match (&p.auto_eq, aeq_active) {
            (Some(a), true) => format!("{} ▾", a.name),
            (Some(_), false) => {
                if en { "Headphones: Off ▾".into() } else { "Наушники: Выкл ▾".into() }
            }
            (None, _) => {
                if en { "Headphones ▾".into() } else { "Наушники ▾".into() }
            }
        };
        draw_pill(
            mem,
            &lay.btn_autoeq,
            &aeq_txt,
            p.enabled && aeq_active,
            f_small,
            snap.accent,
            snap.btn_active,
            dpi,
        );

        let info_txt = status_opt.unwrap_or_else(|| {
            let eff = p.effective_preamp_db(snap.sample_rate);
            if en {
                format!("Preamp: {eff:+.1} dB")
            } else {
                format!("Итого: {eff:+.1} дБ")
            }
        });
        draw_text_rc(
            mem,
            &lay.lbl_preamp_info,
            &info_txt,
            super::theme::CLR_MUTED,
            f_small,
            (DT_RIGHT | DT_VCENTER | DT_END_ELLIPSIS).0,
        );

        // Row 3: Live frequency response curve
        let gr = &lay.graph_rc;
        unsafe {
            let br_gr = CreateSolidBrush(COLORREF(super::theme::CLR_HDR_BG));
            let pen_bdr = CreatePen(PS_SOLID, 1, COLORREF(super::theme::CLR_BTN_BORDER));
            let op = SelectObject(mem, pen_bdr.into());
            let ob = SelectObject(mem, br_gr.into());
            let rr = sc(8);
            let _ = RoundRect(mem, gr.left, gr.top, gr.right, gr.bottom, rr, rr);
            SelectObject(mem, op);
            SelectObject(mem, ob);
            let _ = DeleteObject(pen_bdr.into());
            let _ = DeleteObject(br_gr.into());

            let pen_grid = CreatePen(PS_SOLID, 1, COLORREF(super::theme::CLR_DIVIDER));
            let op = SelectObject(mem, pen_grid.into());
            let pad_y = sc(8);
            let plot_h = (gr.bottom - gr.top - pad_y * 2).max(1);
            let plot_w = (gr.right - gr.left - sc(12)).max(1);
            let plot_x = gr.left + sc(6);
            let plot_y = gr.top + pad_y;
            for db_line in [-12.0f64, 0.0, 12.0] {
                let y = plot_y + ((12.0 - db_line) / 24.0 * plot_h as f64).round() as i32;
                let _ = MoveToEx(mem, plot_x, y, None);
                let _ = LineTo(mem, plot_x + plot_w, y);
            }
            let log_lo = 20.0f64.ln();
            let log_hi = 20_000.0f64.ln();
            for f in [62.5f64, 250.0, 1000.0, 4000.0, 16_000.0] {
                let t = (f.ln() - log_lo) / (log_hi - log_lo);
                let x = plot_x + (t * plot_w as f64).round() as i32;
                let _ = MoveToEx(mem, x, plot_y, None);
                let _ = LineTo(mem, x, plot_y + plot_h);
            }
            SelectObject(mem, op);
            let _ = DeleteObject(pen_grid.into());

            if p.auto_eq_enabled && p.auto_eq.as_ref().is_some_and(|a| !a.filters.is_empty()) {
                let pen_aeq = CreatePen(PS_SOLID, 1, COLORREF(CLR_AUTO_EQ_CURVE));
                let op = SelectObject(mem, pen_aeq.into());
                let steps = (plot_w / 2).max(32) as usize;
                for s_i in 0..=steps {
                    let t = s_i as f64 / steps as f64;
                    let freq = (log_lo + (log_hi - log_lo) * t).exp();
                    let db = p.auto_eq_response_db_at(freq, snap.sample_rate).clamp(-12.0, 12.0);
                    let x = plot_x + (t * plot_w as f64).round() as i32;
                    let y = plot_y + ((12.0 - db) / 24.0 * plot_h as f64).round() as i32;
                    if s_i == 0 {
                        let _ = MoveToEx(mem, x, y, None);
                    } else {
                        let _ = LineTo(mem, x, y);
                    }
                }
                SelectObject(mem, op);
                let _ = DeleteObject(pen_aeq.into());
            }

            let curve_clr = if p.enabled {
                snap.accent
            } else {
                super::theme::CLR_MUTED
            };
            let pen_c = CreatePen(PS_SOLID, 2, COLORREF(curve_clr));
            let op = SelectObject(mem, pen_c.into());
            let steps = (plot_w / 2).max(40) as usize;
            for s_i in 0..=steps {
                let t = s_i as f64 / steps as f64;
                let freq = (log_lo + (log_hi - log_lo) * t).exp();
                let db = p.response_db_at(freq, snap.sample_rate, true).clamp(-12.0, 12.0);
                let x = plot_x + (t * plot_w as f64).round() as i32;
                let y = plot_y + ((12.0 - db) / 24.0 * plot_h as f64).round() as i32;
                if s_i == 0 {
                    let _ = MoveToEx(mem, x, y, None);
                } else {
                    let _ = LineTo(mem, x, y);
                }
            }
            SelectObject(mem, op);
            let _ = DeleteObject(pen_c.into());
        }
        let d_top = mk(gr.left + sc(8), gr.top + sc(2), sc(32), sc(14));
        let d_bot = mk(gr.left + sc(8), gr.bottom - sc(16), sc(32), sc(14));
        draw_text_rc(mem, &d_top, "+12", super::theme::CLR_MUTED, f_small, DT_LEFT.0);
        draw_text_rc(mem, &d_bot, "-12", super::theme::CLR_MUTED, f_small, DT_LEFT.0);

        // Row 4: 10 vertical ISO faders
        let fill_clr = if p.enabled {
            snap.accent
        } else {
            super::theme::CLR_MUTED
        };
        for i in 0..BAND_COUNT {
            let db = p.bands_db[i];
            let v_txt = if db.abs() < 0.05 {
                "0".to_string()
            } else {
                format!("{db:+.1}")
            };
            draw_text_rc(
                mem,
                &lay.band_val_rcs[i],
                &v_txt,
                if db.abs() >= 0.05 && p.enabled {
                    super::theme::CLR_TEXT
                } else {
                    super::theme::CLR_MUTED
                },
                f_small,
                (DT_CENTER | DT_VCENTER).0,
            );
            draw_text_rc(
                mem,
                &lay.band_lbl_rcs[i],
                BAND_LABELS[i],
                super::theme::CLR_MUTED,
                f_small,
                (DT_CENTER | DT_VCENTER).0,
            );

            let tr = &lay.band_tracks[i];
            let th = (tr.bottom - tr.top).max(1);
            let mid_y = tr.top + th / 2;
            let frac = 1.0 - (db - EQ_MIN_DB) / (EQ_MAX_DB - EQ_MIN_DB);
            let knob_y = tr.top + (frac.clamp(0.0, 1.0) * th as f32).round() as i32;
            let cx = (tr.left + tr.right) / 2;
            unsafe {
                let br_tr = CreateSolidBrush(COLORREF(super::theme::CLR_TRACK_BG));
                let _ = FillRect(mem, tr, br_tr);
                let _ = DeleteObject(br_tr.into());

                let tick = RECT {
                    left: cx - sc(6),
                    top: mid_y,
                    right: cx + sc(6),
                    bottom: mid_y + 1,
                };
                let br_tk = CreateSolidBrush(COLORREF(super::theme::CLR_BTN_BORDER));
                let _ = FillRect(mem, &tick, br_tk);
                let _ = DeleteObject(br_tk.into());

                let br_f = CreateSolidBrush(COLORREF(fill_clr));
                let fill_rc = RECT {
                    left: tr.left,
                    top: knob_y.min(mid_y),
                    right: tr.right,
                    bottom: knob_y.max(mid_y),
                };
                let _ = FillRect(mem, &fill_rc, br_f);
                let r = sc(6);
                let pen_k = CreatePen(PS_SOLID, 1, COLORREF(super::theme::CLR_BG));
                let op = SelectObject(mem, pen_k.into());
                let ob = SelectObject(mem, br_f.into());
                let _ = Ellipse(mem, cx - r, knob_y - r, cx + r + 1, knob_y + r + 1);
                SelectObject(mem, op);
                SelectObject(mem, ob);
                let _ = DeleteObject(pen_k.into());
                let _ = DeleteObject(br_f.into());
            }
        }

        // Row 5: Preamp | Auto-Preamp | Bass | Treble
        let head = p.auto_headroom_db(snap.sample_rate);
        let auto_cut = head * (p.auto_preamp_pct as f64 / 100.0);
        draw_hslider(
            mem,
            &lay.sl_preamp,
            if en { "Preamp" } else { "Предусилитель" },
            &format!("{:+.1} dB", p.preamp_db),
            (p.preamp_db - PREAMP_MIN_DB) / (PREAMP_MAX_DB - PREAMP_MIN_DB),
            true,
            snap.accent,
            p.enabled,
            f_norm,
            f_small,
            dpi,
        );
        draw_hslider(
            mem,
            &lay.sl_auto_preamp,
            if en { "Auto-headroom" } else { "Автопонижение" },
            &format!("{}% (-{auto_cut:.1})", p.auto_preamp_pct),
            p.auto_preamp_pct as f32 / 100.0,
            false,
            snap.accent,
            p.enabled,
            f_norm,
            f_small,
            dpi,
        );
        draw_hslider(
            mem,
            &lay.sl_bass,
            if en { "Bass boost" } else { "Усиление баса" },
            &format!("{}%", p.bass_pct),
            p.bass_pct as f32 / 100.0,
            false,
            snap.accent,
            p.enabled,
            f_norm,
            f_small,
            dpi,
        );
        draw_hslider(
            mem,
            &lay.sl_treble,
            if en { "Treble boost" } else { "Усиление ВЧ" },
            &format!("{}%", p.treble_pct),
            p.treble_pct as f32 / 100.0,
            false,
            snap.accent,
            p.enabled,
            f_norm,
            f_small,
            dpi,
        );

        // Row 6: Compression (Off + 3 modes)
        draw_text_rc(
            mem,
            &lay.lbl_comp,
            if en { "Compressor:" } else { "Компрессия:" },
            super::theme::CLR_MUTED,
            f_norm,
            (DT_LEFT | DT_VCENTER).0,
        );
        let comp_labels = if en {
            ["Off", "Speech", "Night", "Loud"]
        } else {
            ["Выкл", "Речь", "Ночь", "Шумно"]
        };
        for i in 0..4 {
            draw_pill(
                mem,
                &lay.btn_comp[i],
                comp_labels[i],
                p.comp_mode == CompMode::ALL[i],
                f_small,
                snap.accent,
                snap.btn_active,
                dpi,
            );
        }

        // Row 7: Crossfeed + Limiter toggle
        draw_text_rc(
            mem,
            &lay.lbl_xf,
            if en { "Crossfeed:" } else { "Кроссфид:" },
            super::theme::CLR_MUTED,
            f_norm,
            (DT_LEFT | DT_VCENTER).0,
        );
        let xf_labels = if en {
            ["Off", "Low", "Med", "High"]
        } else {
            ["Выкл", "Легко", "Средне", "Сильно"]
        };
        for i in 0..4 {
            draw_pill(
                mem,
                &lay.btn_xf[i],
                xf_labels[i],
                p.crossfeed == CrossfeedMode::ALL[i],
                f_small,
                snap.accent,
                snap.btn_active,
                dpi,
            );
        }
        draw_pill(
            mem,
            &lay.btn_limiter,
            if p.limiter {
                if en { "Limiter: ON" } else { "Лимитер: ВКЛ" }
            } else if en {
                "Limiter: OFF"
            } else {
                "Лимитер: ВЫКЛ"
            },
            p.limiter,
            f_small,
            snap.accent,
            snap.btn_active,
            dpi,
        );

        unsafe {
            let _ = BitBlt(hdc, 0, 0, w, h, Some(mem), 0, 0, SRCCOPY);
        }
    });
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

fn current_layout(hwnd: HWND) -> EqLayout {
    let mut crc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut crc);
    }
    let dpi = EQ_STATE.with(|s| s.borrow().dpi.max(96));
    compute_layout((crc.right - crc.left).max(1), (crc.bottom - crc.top).max(1), dpi)
}

unsafe extern "system" fn eq_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_eq(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_EQ_SAVE => {
            flush_save(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            EQ_STATE.with(|s| s.borrow_mut().dpi = new_dpi.max(96));
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let lay = current_layout(hwnd);

            if pt_in(&lay.btn_power, x, y) {
                mutate_profile(hwnd, |p| p.enabled = !p.enabled);
                return LRESULT(0);
            }
            if pt_in(&lay.btn_profile, x, y) {
                if !should_suppress_menu(MENU_PROFILE) {
                    show_profile_menu(hwnd, &lay.btn_profile);
                }
                return LRESULT(0);
            }
            if pt_in(&lay.btn_reset, x, y) {
                let reverted_device = APP.with(|a| {
                    let Ok(mut b) = a.try_borrow_mut() else {
                        return false;
                    };
                    let Some(app) = b.as_mut() else {
                        return false;
                    };
                    if let ProfileTarget::Device(did) = app.cfg.eq.selected.clone() {
                        // Revert device back to Global (mirrors Global instead of staying [custom]).
                        app.cfg.eq.device_profiles.remove(&did);
                        let p = app.cfg.eq.active_profile();
                        if let Some(ref audio) = app.audio {
                            audio.set_eq_profile(&p);
                        }
                        config::save_config(&app.cfg);
                        let _ = InvalidateRect(Some(app.ctrl.btn_eq), None, false);
                        true
                    } else {
                        false
                    }
                });
                if !reverted_device {
                    mutate_profile(hwnd, |p| {
                        let was_on = p.enabled;
                        let aeq = p.auto_eq.clone();
                        *p = EqProfile::default();
                        p.enabled = was_on;
                        p.auto_eq = aeq;
                    });
                }
                EQ_STATE.with(|s| s.borrow_mut().status_msg = None);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            if pt_in(&lay.btn_preset, x, y) {
                if !should_suppress_menu(MENU_PRESET) {
                    let snap = read_snapshot();
                    show_preset_menu(hwnd, &lay.btn_preset, &snap.profile.preset, snap.english);
                }
                return LRESULT(0);
            }
            if pt_in(&lay.btn_autoeq, x, y) {
                if !should_suppress_menu(MENU_AUTOEQ) {
                    show_autoeq_menu(hwnd, &lay.btn_autoeq);
                }
                return LRESULT(0);
            }
            for i in 0..4 {
                if pt_in(&lay.btn_comp[i], x, y) {
                    mutate_profile(hwnd, |p| {
                        p.comp_mode = CompMode::ALL[i];
                        if p.comp_mode != CompMode::Off {
                            p.enabled = true;
                        }
                    });
                    return LRESULT(0);
                }
            }
            for i in 0..4 {
                if pt_in(&lay.btn_xf[i], x, y) {
                    mutate_profile(hwnd, |p| {
                        p.crossfeed = CrossfeedMode::ALL[i];
                        if p.crossfeed != CrossfeedMode::Off {
                            p.enabled = true;
                        }
                    });
                    return LRESULT(0);
                }
            }
            if pt_in(&lay.btn_limiter, x, y) {
                mutate_profile(hwnd, |p| p.limiter = !p.limiter);
                return LRESULT(0);
            }

            let drag_hit = (0..BAND_COUNT)
                .find(|&i| pt_in(&lay.band_hits[i], x, y))
                .map(DragTarget::Band)
                .or_else(|| pt_in(&lay.sl_preamp, x, y).then_some(DragTarget::Preamp))
                .or_else(|| pt_in(&lay.sl_auto_preamp, x, y).then_some(DragTarget::AutoPreamp))
                .or_else(|| pt_in(&lay.sl_bass, x, y).then_some(DragTarget::Bass))
                .or_else(|| pt_in(&lay.sl_treble, x, y).then_some(DragTarget::Treble));
            if let Some(t) = drag_hit {
                EQ_STATE.with(|s| s.borrow_mut().drag = Some(t));
                let _ = SetCapture(hwnd);
                apply_drag(hwnd, t, x, y, &lay);
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let lay = current_layout(hwnd);
            if let Some(i) = (0..BAND_COUNT).find(|&i| pt_in(&lay.band_hits[i], x, y)) {
                mutate_with_settings(hwnd, |p, custom| {
                    p.bands_db[i] = 0.0;
                    p.sync_preset_name(custom);
                });
            } else if pt_in(&lay.sl_preamp, x, y) {
                mutate_profile(hwnd, |p| p.preamp_db = 0.0);
            } else if pt_in(&lay.sl_auto_preamp, x, y) {
                mutate_profile(hwnd, |p| p.auto_preamp_pct = 0);
            } else if pt_in(&lay.sl_bass, x, y) {
                mutate_profile(hwnd, |p| p.bass_pct = 0);
            } else if pt_in(&lay.sl_treble, x, y) {
                mutate_profile(hwnd, |p| p.treble_pct = 0);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let target = EQ_STATE.with(|s| s.borrow().drag);
            if let Some(t) = target {
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let lay = current_layout(hwnd);
                apply_drag(hwnd, t, x, y, &lay);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let had = EQ_STATE.with(|s| s.borrow_mut().drag.take().is_some());
            if had && msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            let step = if delta > 0 { 1.0f32 } else { -1.0f32 };
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut wrc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wrc);
            let mut crc = RECT::default();
            let _ = GetClientRect(hwnd, &mut crc);
            let bx = ((wrc.right - wrc.left) - (crc.right - crc.left)) / 2;
            let th = (wrc.bottom - wrc.top) - (crc.bottom - crc.top) - bx;
            let x = pt.x - (wrc.left + bx);
            let y = pt.y - (wrc.top + th);
            let lay = current_layout(hwnd);
            if let Some(i) = (0..BAND_COUNT).find(|&i| pt_in(&lay.band_hits[i], x, y)) {
                mutate_with_settings(hwnd, |p, custom| {
                    p.bands_db[i] = (p.bands_db[i] + step * 0.5).clamp(EQ_MIN_DB, EQ_MAX_DB);
                    p.sync_preset_name(custom);
                    p.enabled = true;
                });
            } else if pt_in(&lay.sl_preamp, x, y) {
                mutate_profile(hwnd, |p| {
                    p.preamp_db = (p.preamp_db + step * 0.5).clamp(PREAMP_MIN_DB, PREAMP_MAX_DB);
                    p.enabled = true;
                });
            } else if pt_in(&lay.sl_auto_preamp, x, y) {
                mutate_profile(hwnd, |p| {
                    p.auto_preamp_pct =
                        (p.auto_preamp_pct as i32 + (step as i32) * 5).clamp(0, 100) as u8;
                });
            } else if pt_in(&lay.sl_bass, x, y) {
                mutate_profile(hwnd, |p| {
                    p.bass_pct = (p.bass_pct as i32 + (step as i32) * 5).clamp(0, 100) as u8;
                    p.enabled = true;
                });
            } else if pt_in(&lay.sl_treble, x, y) {
                mutate_profile(hwnd, |p| {
                    p.treble_pct = (p.treble_pct as i32 + (step as i32) * 5).clamp(0, 100) as u8;
                    p.enabled = true;
                });
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            flush_save(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            flush_save(hwnd);
            EQ_HWND.with(|c| c.set(0));
            EQ_STATE.with(|s| {
                let mut st = s.borrow_mut();
                st.hwnd = HWND::default();
                st.drag = None;
                st.bufs.destroy();
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
