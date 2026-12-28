//! Main Win32 application controller, event loop, tray, hotkeys, and F12 cookie dialog.

mod layout;
mod theme;

use crate::audio::{AudioEngine, PlayerEvent};
use crate::config::{self, AppConfig, SessionData};
use crate::queue::{PlayQueue, QueueItemKind};
use crate::vk_api::{Playlist, Track, VkClient};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use theme::{
    CLR_ACCENT_ROW, CLR_ACCENT_TXT, CLR_BG, CLR_EDIT_BG, CLR_MANUAL_Q_TXT, CLR_MUTED, CLR_PANEL,
    CLR_ROW_SEL, CLR_TEXT,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC, InvalidateRect,
    ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_LEFT, DT_NOPREFIX, DT_WORDBREAK, FF_SWISS,
    FONT_CLIP_PRECISION, FW_BOLD, FW_NORMAL, HBRUSH, HDC, HFONT, OPAQUE, OUT_DEFAULT_PRECIS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{
    K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDIS_FOCUS,
    CDIS_SELECTED, CDRF_NEWFONT, CDRF_NOTIFYITEMDRAW, DRAWITEMSTRUCT, ICC_BAR_CLASSES,
    ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LIST_VIEW_ITEM_STATE_FLAGS, LVCFMT_LEFT,
    LVCFMT_RIGHT, LVCF_FMT, LVCF_SUBITEM, LVCF_TEXT, LVCF_WIDTH, LVCOLUMNW, LVCOLUMNW_FORMAT,
    LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_ENSUREVISIBLE, LVM_GETCOUNTPERPAGE,
    LVM_GETNEXTITEM, LVM_INSERTCOLUMNW, LVM_SETBKCOLOR, LVM_SETEXTENDEDLISTVIEWSTYLE,
    LVM_SETITEMCOUNT, LVM_SETITEMSTATE, LVM_SETTEXTBKCOLOR, LVM_SETTEXTCOLOR, LVNI_SELECTED,
    LVN_GETDISPINFOW,
    LVN_ITEMACTIVATE, LVSICF_NOINVALIDATEALL, LVSICF_NOSCROLL, LVS_EX_DOUBLEBUFFER,
    LVS_EX_FULLROWSELECT, LVS_NOCOLUMNHEADER, LVS_OWNERDATA, LVS_REPORT, LVS_SHOWSELALWAYS,
    LVS_SINGLESEL, NMHDR, NMITEMACTIVATE, NMLVCUSTOMDRAW, NMLVDISPINFOW, NM_CLICK, NM_CUSTOMDRAW,
    NM_DBLCLK, NM_RCLICK, WC_LISTVIEWW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, VK_MEDIA_NEXT_TRACK,
    VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetDlgItem,
    GetMessageW, GetSystemMenu, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowPos, SetWindowTextW,
    ShowWindow, TrackPopupMenu, TranslateMessage, BS_OWNERDRAW, BS_PUSHBUTTON, CS_HREDRAW,
    CS_VREDRAW, CW_USEDEFAULT, EN_CHANGE, ES_AUTOHSCROLL, ES_MULTILINE, HICON, HMENU,
    HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZEWE, MB_ICONERROR, MB_OK, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MINMAXINFO, MSG, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_TOPALIGN, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NOTIFY, WM_RBUTTONUP, WM_SETFONT, WM_SIZE, WM_SYSCOMMAND,
    WM_TIMER, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

// Custom messages
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
const TIMER_UI_TICK: usize = 1;

// Control IDs
pub(super) const ID_BTN_SHUFFLE_ALL: usize = 101;
const ID_BTN_REFRESH: usize = 102;
const ID_EDIT_SEARCH: usize = 103;
const ID_BTN_ACCOUNT: usize = 104;
const ID_BTN_TRAY: usize = 105;
const ID_LV_PLAYLISTS: usize = 106;
const ID_SPLITTER_LEFT: usize = 107;
const ID_HDR_TRACKS: usize = 108;
const ID_LISTVIEW: usize = 109;
const ID_SPLITTER_RIGHT: usize = 110;
const ID_LV_QUEUE: usize = 111;
const ID_LBL_NOW_PLAYING: usize = 112;
const ID_LBL_RAM_STATUS: usize = 113;
const ID_SLIDER_SEEK: usize = 114;
const ID_LBL_TIME: usize = 115;
pub(super) const ID_BTN_PREV: usize = 116;
pub(super) const ID_BTN_PLAY_PAUSE: usize = 117;
pub(super) const ID_BTN_NEXT: usize = 118;
pub(super) const ID_BTN_SHUFFLE: usize = 119;
pub(super) const ID_BTN_REPEAT: usize = 120;
const ID_SLIDER_VOL: usize = 121;

// Menu IDs
const IDM_TRAY_SHOW: usize = 201;
const IDM_TRAY_PLAY_PAUSE: usize = 202;
const IDM_TRAY_NEXT: usize = 203;
const IDM_TRAY_PREV: usize = 204;
const IDM_TRAY_TOPMOST: usize = 205;
const IDM_TRAY_MINI: usize = 206;
const IDM_TRAY_RELOGIN: usize = 207;
const IDM_TRAY_LOGOUT: usize = 208;
const IDM_TRAY_EXIT: usize = 209;
const IDM_SYS_TOPMOST: usize = 0x1010;
const IDM_SYS_MINI: usize = 0x1020;

// Cookie dialog IDs
const ID_DLG_COOKIE_EDIT: usize = 301;
const ID_DLG_COOKIE_OK: usize = 302;
const ID_DLG_COOKIE_CANCEL: usize = 303;
const ID_DLG_OPEN_VK: usize = 304;

// Global media hotkey IDs
const HK_PLAY_PAUSE: i32 = 1;
const HK_NEXT: i32 = 2;
const HK_PREV: i32 = 3;
const HK_STOP: i32 = 4;

const SS_RIGHT_U32: u32 = 0x0002;
const SS_NOPREFIX_U32: u32 = 0x0080;
const SS_ENDELLIPSIS_U32: u32 = 0x4000;

#[derive(Clone, Copy, Default)]
pub(super) struct ThemeHandles {
    pub brush_bg: HBRUSH,
    pub brush_edit: HBRUSH,
    pub font_normal: HFONT,
    pub lbl_ram_status: HWND,
    pub lbl_time: HWND,
    pub lbl_pl_hdr: HWND,
    pub lbl_q_hdr: HWND,
    pub slider_seek: HWND,
    pub slider_vol: HWND,
    pub splitter_left: HWND,
    pub splitter_right: HWND,
    pub lv_tracks: HWND,
    pub lv_queue: HWND,
    pub main_hwnd: HWND,
}

#[derive(Clone, Copy, Default)]
pub(super) struct InteractiveState {
    pub seek_ratio: f64,
    pub seek_dragging: bool,
    pub vol_ratio: f64,
    pub vol_dragging: bool,
    pub split_left_dragging: bool,
    pub split_right_dragging: bool,
    pub col_widths: [i32; 4],
    pub hdr_drag_div: i32,
    pub hdr_drag_start_x: i32,
    pub hdr_drag_start_w: i32,
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
    pub hwnd: HWND,
    pub btn_shuffle_all: HWND,
    pub btn_refresh: HWND,
    pub lbl_search: HWND,
    pub edit_search: HWND,
    pub btn_account: HWND,
    pub btn_tray: HWND,
    pub lbl_pl_hdr: HWND,
    pub lv_playlists: HWND,
    pub splitter_left: HWND,
    pub hdr_tracks: HWND,
    pub listview: HWND,
    pub splitter_right: HWND,
    pub lbl_q_hdr: HWND,
    pub lv_queue: HWND,
    pub lbl_now_playing: HWND,
    pub lbl_ram_status: HWND,
    pub slider_seek: HWND,
    pub lbl_time: HWND,
    pub btn_prev: HWND,
    pub btn_play_pause: HWND,
    pub btn_next: HWND,
    pub btn_shuffle: HWND,
    pub btn_repeat: HWND,
    pub slider_vol: HWND,
}

enum UiMsg {
    PlaylistsLoaded(Result<Vec<Playlist>, String>, i64),
    TracksLoaded {
        playlist_key: (i64, i64),
        res: Result<Vec<Track>, String>,
        detected_uid: i64,
    },
    TrackProgress(usize),
    UrlResolved {
        track_idx: usize,
        url: Result<String, String>,
        cookie_header: String,
        user_agent: String,
        duration_sec: u32,
        request_id: u64,
    },
    Player(PlayerEvent),
}

pub(super) struct AppState {
    ctrl: Controls,
    font_normal: HFONT,
    font_bold: HFONT,
    brush_bg: HBRUSH,
    brush_edit: HBRUSH,
    tray_icon: HICON,
    tray_added: bool,
    pub cfg: AppConfig,
    session: Option<SessionData>,
    vk_client: Option<Arc<VkClient>>,
    pub audio: Option<AudioEngine>,
    playlists: Vec<Playlist>,
    active_playlist_idx: usize,
    /// Zero-copy `Arc<[Track]>` cache -> switching playlists uses O(1) RAM!
    playlist_cache: HashMap<(i64, i64), Arc<[Track]>>,
    all_tracks: Arc<[Track]>,
    filtered_indices: Vec<usize>,
    queue: PlayQueue,
    current_generation: u64,
    play_request_id: u64,
    prefetched_for_gen: u64,
    retried_current_track: bool,
    consecutive_errors: u32,
    is_loading_tracks: bool,
    status_override: Option<String>,
    status_clear_ticks: u8,
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
}

thread_local! {
    pub(super) static THEME: Cell<ThemeHandles> = Cell::new(ThemeHandles::default());
    pub(super) static INTERACT: Cell<InteractiveState> = Cell::new(InteractiveState {
        hdr_drag_div: -1,
        col_widths: [48, 180, 260, 54],
        ..Default::default()
    });
    static DISP_BUF: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    pub(super) static APP: RefCell<Option<Box<AppState>>> = const { RefCell::new(None) };
    static COOKIE_DLG_RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(super) fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub(super) fn set_text(hwnd: HWND, s: &str) {
    let w = to_wide(s);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

pub(super) fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

pub(super) fn relayout_now() {
    let plan = APP.with(|a| {
        a.try_borrow()
            .ok()
            .and_then(|b| b.as_ref().map(|app| layout::compute(&app.ctrl, &app.cfg)))
    });
    if let Some(p) = plan {
        layout::apply(&p);
    }
}

fn post_ui_msg(hwnd_raw: isize, queue: &Arc<Mutex<VecDeque<UiMsg>>>, msg: UiMsg) {
    if let Ok(mut q) = queue.lock() {
        q.push_back(msg);
    }
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd_raw as *mut _)),
            WM_APP_WAKE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// Matches Windows Task Manager's "Memory" column (`PrivateWorkingSetSize` on Win10/11).
fn current_ram_mb() -> f64 {
    unsafe {
        let proc = GetCurrentProcess();
        let mut ex2 = PROCESS_MEMORY_COUNTERS_EX2 {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32,
            ..Default::default()
        };
        if K32GetProcessMemoryInfo(proc, &mut ex2 as *mut _ as *mut PROCESS_MEMORY_COUNTERS, ex2.cb)
            .as_bool()
        {
            return (ex2.PrivateWorkingSetSize as f64) / (1024.0 * 1024.0);
        }
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if K32GetProcessMemoryInfo(proc, &mut pmc, pmc.cb).as_bool() {
            (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

fn open_in_default_browser(url: &str) {
    let w_url = to_wide(url);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(w_url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

pub fn run_main_player() {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let tray_icon = theme::create_app_icon();
    let brush_bg = unsafe { CreateSolidBrush(COLORREF(CLR_BG)) };
    let brush_edit = unsafe { CreateSolidBrush(COLORREF(CLR_EDIT_BG)) };

    let class_name = w!("VkMusicLiteMainWindow");
    unsafe {
        RegisterClassW(&WNDCLASSW {
            style: Default::default(),
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst,
            hIcon: tray_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: class_name,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(theme::slider_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: w!("VkMusicLiteSlider"),
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(theme::splitter_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_SIZEWE).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: w!("VkMusicLiteSplitter"),
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(theme::header_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: w!("VkMusicLiteHeader"),
            ..Default::default()
        });
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("VK Музыка Lite"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1060,
            620,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("Failed to create main window")
    };

    unsafe {
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
    }

    let font_normal = create_ui_font(-14, FW_NORMAL.0 as i32);
    let font_bold = create_ui_font(-15, FW_BOLD.0 as i32);

    let cfg = config::load_config();
    let session = config::load_session();
    let vk_client = session
        .as_ref()
        .filter(|s| s.is_valid())
        .map(|s| Arc::new(VkClient::new(s)));

    let ctrl = create_controls(hwnd, hinst, font_normal, font_bold);

    THEME.with(|t| {
        t.set(ThemeHandles {
            brush_bg,
            brush_edit,
            font_normal,
            lbl_ram_status: ctrl.lbl_ram_status,
            lbl_time: ctrl.lbl_time,
            lbl_pl_hdr: ctrl.lbl_pl_hdr,
            lbl_q_hdr: ctrl.lbl_q_hdr,
            slider_seek: ctrl.slider_seek,
            slider_vol: ctrl.slider_vol,
            splitter_left: ctrl.splitter_left,
            splitter_right: ctrl.splitter_right,
            lv_tracks: ctrl.listview,
            lv_queue: ctrl.lv_queue,
            main_hwnd: hwnd,
        });
    });

    INTERACT.with(|s| {
        s.set(InteractiveState {
            vol_ratio: cfg.volume as f64,
            col_widths: [cfg.col_num_w, cfg.col_artist_w, 240, cfg.col_time_w],
            hdr_drag_div: -1,
            ..Default::default()
        });
    });

    let ui_queue = Arc::new(Mutex::new(VecDeque::new()));
    let hwnd_raw = hwnd.0 as isize;
    let q_audio = ui_queue.clone();
    let audio = match AudioEngine::new(
        cfg.volume,
        Arc::new(move |ev| post_ui_msg(hwnd_raw, &q_audio, UiMsg::Player(ev))),
    ) {
        Ok(eng) => Some(eng),
        Err(err) => {
            show_error(hwnd, &format!("Ошибка аудиоустройства: {err}"));
            None
        }
    };

    let mut state = Box::new(AppState {
        ctrl,
        font_normal,
        font_bold,
        brush_bg,
        brush_edit,
        tray_icon,
        tray_added: false,
        cfg,
        session,
        vk_client,
        audio,
        playlists: vec![Playlist {
            id: -1,
            owner_id: 0,
            access_hash: "".into(),
            title: "Вся музыка".into(),
        }],
        active_playlist_idx: 0,
        playlist_cache: HashMap::new(),
        all_tracks: Arc::from([]),
        filtered_indices: Vec::new(),
        queue: PlayQueue::new(),
        current_generation: 0,
        play_request_id: 0,
        prefetched_for_gen: 0,
        retried_current_track: false,
        consecutive_errors: 0,
        is_loading_tracks: false,
        status_override: None,
        status_clear_ticks: 0,
        ui_queue,
    });

    state.init_system_menu();
    state.apply_always_on_top();
    state.sync_playlist_list_count();
    state.sync_queue_list_count();
    state.add_tray_icon("VK Музыка Lite");

    unsafe {
        for (id, vk) in [
            (HK_PLAY_PAUSE, VK_MEDIA_PLAY_PAUSE.0 as u32),
            (HK_NEXT, VK_MEDIA_NEXT_TRACK.0 as u32),
            (HK_PREV, VK_MEDIA_PREV_TRACK.0 as u32),
            (HK_STOP, VK_MEDIA_STOP.0 as u32),
        ] {
            let _ = RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(0), vk);
        }
        SetTimer(Some(hwnd), TIMER_UI_TICK, 250, None);
    }

    let has_session = state.session.as_ref().is_some_and(|s| s.is_valid());
    APP.with(|a| *a.borrow_mut() = Some(state));

    relayout_now();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }

    if has_session {
        APP.with(|a| {
            if let Some(app) = a.borrow_mut().as_mut() {
                app.start_load_all(false);
            }
        });
    } else {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(IDM_TRAY_RELOGIN), LPARAM(0));
        }
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    APP.with(|a| *a.borrow_mut() = None);
}

fn create_ui_font(height: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            height,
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
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            w!("Segoe UI"),
        )
    }
}

fn create_controls(
    parent: HWND,
    hinst: HINSTANCE,
    font_normal: HFONT,
    font_bold: HFONT,
) -> Controls {
    unsafe {
        let make = |class: PCWSTR, text: &str, style: u32, id: usize, bold: bool| -> HWND {
            let wt = to_wide(text);
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                PCWSTR(wt.as_ptr()),
                WINDOW_STYLE(style | WS_CHILD.0 | WS_VISIBLE.0),
                0,
                0,
                10,
                10,
                Some(parent),
                Some(HMENU(id as *mut _)),
                Some(hinst),
                None,
            )
            .unwrap_or_default();
            let f = if bold { font_bold } else { font_normal };
            SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
            h
        };

        let btn_style = BS_OWNERDRAW as u32 | WS_TABSTOP.0;
        let lv_style = LVS_REPORT
            | LVS_NOCOLUMNHEADER
            | LVS_OWNERDATA
            | LVS_SINGLESEL
            | LVS_SHOWSELALWAYS
            | WS_TABSTOP.0;

        let btn_shuffle_all = make(w!("BUTTON"), "Перемешать всё", btn_style, ID_BTN_SHUFFLE_ALL, true);
        let btn_refresh = make(w!("BUTTON"), "↻", btn_style, ID_BTN_REFRESH, true);
        let lbl_search = make(w!("STATIC"), "Поиск:", SS_NOPREFIX_U32, 0, false);
        let edit_search = make(
            w!("EDIT"),
            "",
            ES_AUTOHSCROLL as u32 | WS_TABSTOP.0,
            ID_EDIT_SEARCH,
            false,
        );
        let btn_account = make(w!("BUTTON"), "Аккаунт ▾", btn_style, ID_BTN_ACCOUNT, false);
        let btn_tray = make(w!("BUTTON"), "▼ Трей", btn_style, ID_BTN_TRAY, false);

        let lbl_pl_hdr = make(w!("STATIC"), "ПЛЕЙЛИСТЫ", SS_NOPREFIX_U32, 0, false);
        let lv_playlists = make(WC_LISTVIEWW, "", lv_style, ID_LV_PLAYLISTS, false);
        style_dark_listview(lv_playlists);
        insert_column(lv_playlists, 0, "Плейлисты", 170, LVCFMT_LEFT);

        let splitter_left = make(w!("VkMusicLiteSplitter"), "", 0, ID_SPLITTER_LEFT, false);
        let hdr_tracks = make(w!("VkMusicLiteHeader"), "", 0, ID_HDR_TRACKS, false);
        let listview = make(WC_LISTVIEWW, "", lv_style, ID_LISTVIEW, false);
        style_dark_listview(listview);
        insert_column(listview, 0, "#", 48, LVCFMT_RIGHT);
        insert_column(listview, 1, "Исполнитель", 180, LVCFMT_LEFT);
        insert_column(listview, 2, "Название", 260, LVCFMT_LEFT);
        insert_column(listview, 3, "Время", 54, LVCFMT_RIGHT);

        let splitter_right = make(w!("VkMusicLiteSplitter"), "", 0, ID_SPLITTER_RIGHT, false);
        let lbl_q_hdr = make(w!("STATIC"), "ОЧЕРЕДЬ", SS_NOPREFIX_U32, 0, false);
        let lv_queue = make(WC_LISTVIEWW, "", lv_style, ID_LV_QUEUE, false);
        style_dark_listview(lv_queue);
        insert_column(lv_queue, 0, "Очередь", 200, LVCFMT_LEFT);

        let lbl_now_playing = make(
            w!("STATIC"),
            "Ничего не играет",
            SS_ENDELLIPSIS_U32 | SS_NOPREFIX_U32,
            ID_LBL_NOW_PLAYING,
            true,
        );
        let lbl_ram_status = make(
            w!("STATIC"),
            "ОЗУ: — МБ",
            SS_RIGHT_U32 | SS_NOPREFIX_U32,
            ID_LBL_RAM_STATUS,
            false,
        );
        let slider_seek = make(w!("VkMusicLiteSlider"), "", 0, ID_SLIDER_SEEK, false);
        let lbl_time = make(
            w!("STATIC"),
            "0:00 / 0:00",
            SS_RIGHT_U32 | SS_NOPREFIX_U32,
            ID_LBL_TIME,
            false,
        );

        let btn_prev = make(w!("BUTTON"), "", btn_style, ID_BTN_PREV, false);
        let btn_play_pause = make(w!("BUTTON"), "", btn_style, ID_BTN_PLAY_PAUSE, true);
        let btn_next = make(w!("BUTTON"), "", btn_style, ID_BTN_NEXT, false);
        let btn_shuffle = make(w!("BUTTON"), "", btn_style, ID_BTN_SHUFFLE, false);
        let btn_repeat = make(w!("BUTTON"), "", btn_style, ID_BTN_REPEAT, false);
        let slider_vol = make(w!("VkMusicLiteSlider"), "", 0, ID_SLIDER_VOL, false);

        let _ = SetWindowTheme(edit_search, w!("DarkMode_Explorer"), None);

        Controls {
            hwnd: parent,
            btn_shuffle_all,
            btn_refresh,
            lbl_search,
            edit_search,
            btn_account,
            btn_tray,
            lbl_pl_hdr,
            lv_playlists,
            splitter_left,
            hdr_tracks,
            listview,
            splitter_right,
            lbl_q_hdr,
            lv_queue,
            lbl_now_playing,
            lbl_ram_status,
            slider_seek,
            lbl_time,
            btn_prev,
            btn_play_pause,
            btn_next,
            btn_shuffle,
            btn_repeat,
            slider_vol,
        }
    }
}

unsafe fn style_dark_listview(lv: HWND) {
    let ex_lv = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
    SendMessageW(
        lv,
        LVM_SETEXTENDEDLISTVIEWSTYLE,
        Some(WPARAM(ex_lv as usize)),
        Some(LPARAM(ex_lv as isize)),
    );
    SendMessageW(lv, LVM_SETBKCOLOR, Some(WPARAM(0)), Some(LPARAM(CLR_PANEL as isize)));
    SendMessageW(lv, LVM_SETTEXTBKCOLOR, Some(WPARAM(0)), Some(LPARAM(CLR_PANEL as isize)));
    SendMessageW(lv, LVM_SETTEXTCOLOR, Some(WPARAM(0)), Some(LPARAM(CLR_TEXT as isize)));
    let _ = SetWindowTheme(lv, w!("DarkMode_Explorer"), None);
}

unsafe fn insert_column(lv: HWND, idx: i32, title: &str, width: i32, fmt: LVCOLUMNW_FORMAT) {
    let mut w = to_wide(title);
    let col = LVCOLUMNW {
        mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM | LVCF_FMT,
        fmt,
        cx: width,
        pszText: windows::core::PWSTR(w.as_mut_ptr()),
        iSubItem: idx,
        ..Default::default()
    };
    SendMessageW(
        lv,
        LVM_INSERTCOLUMNW,
        Some(WPARAM(idx as usize)),
        Some(LPARAM(&col as *const _ as isize)),
    );
}

impl AppState {
    fn init_system_menu(&self) {
        unsafe {
            let sys = GetSystemMenu(self.ctrl.hwnd, false);
            if !sys.is_invalid() {
                let top_txt = to_wide("Поверх всех окон");
                let mini_txt = to_wide("Мини-режим / Полный вид");
                let _ = AppendMenuW(sys, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(sys, MF_STRING, IDM_SYS_TOPMOST, PCWSTR(top_txt.as_ptr()));
                let _ = AppendMenuW(sys, MF_STRING, IDM_SYS_MINI, PCWSTR(mini_txt.as_ptr()));
            }
        }
    }

    fn apply_always_on_top(&self) {
        let z = if self.cfg.always_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        unsafe {
            let _ = SetWindowPos(self.ctrl.hwnd, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let sys = GetSystemMenu(self.ctrl.hwnd, false);
            if !sys.is_invalid() {
                let flag = if self.cfg.always_on_top {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                };
                let _ = CheckMenuItem(sys, IDM_SYS_TOPMOST as u32, flag.0);
            }
        }
        set_text(
            self.ctrl.hwnd,
            if self.cfg.always_on_top {
                "VK Музыка Lite [Поверх]"
            } else {
                "VK Музыка Lite"
            },
        );
    }

    fn toggle_always_on_top(&mut self) {
        self.cfg.always_on_top = !self.cfg.always_on_top;
        config::save_config(&self.cfg);
        self.apply_always_on_top();
    }

    fn toggle_mini_mode(&self) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.ctrl.hwnd, &mut rc);
        }
        let (nw, nh) = if (rc.bottom - rc.top) < 220 {
            (1060, 620)
        } else {
            (320, 146)
        };
        unsafe {
            let _ = SetWindowPos(self.ctrl.hwnd, None, rc.left, rc.top, nw, nh, SWP_NOZORDER);
        }
    }

    fn sync_playlist_list_count(&self) {
        unsafe {
            SendMessageW(
                self.ctrl.lv_playlists,
                LVM_SETITEMCOUNT,
                Some(WPARAM(self.playlists.len())),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, false);
        }
    }

    fn sync_queue_list_count(&self) {
        let total = self.queue.display_len();
        set_text(
            self.ctrl.lbl_q_hdr,
            &if self.queue.manual.is_empty() {
                format!("ОЧЕРЕДЬ ({total})")
            } else {
                format!("ОЧЕРЕДЬ (+{} / {total})", self.queue.manual.len())
            },
        );
        unsafe {
            SendMessageW(
                self.ctrl.lv_queue,
                LVM_SETITEMCOUNT,
                Some(WPARAM(total)),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn add_to_manual_queue(&mut self, track_idx: usize) {
        let Some(t) = self.all_tracks.get(track_idx) else {
            return;
        };
        let label = t.display_name();
        self.queue.add_manual(track_idx);
        self.sync_queue_list_count();
        self.status_override = Some(format!("+ В очередь: {label}"));
        self.status_clear_ticks = 10;
        self.refresh_status_label();
        if self.queue.manual.len() == 1 {
            self.prefetched_for_gen = 0;
        }
    }

    fn remove_from_queue_at(&mut self, row: usize) {
        if let Some(was_next) = self.queue.remove_display_row(row) {
            if was_next {
                self.prefetched_for_gen = 0;
            }
            self.sync_queue_list_count();
        }
    }

    fn play_from_queue_row(&mut self, row: usize) {
        if let Some(track_idx) = self.queue.jump_to_display_row(row) {
            self.sync_queue_list_count();
            self.play_track_index(track_idx);
        }
    }

    fn add_tray_icon(&mut self, tip: &str) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.ctrl.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.tray_icon,
            ..Default::default()
        };
        write_wide_fixed(&mut nid.szTip, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
        self.tray_added = true;
    }

    fn update_tray_tip(&self, tip: &str) {
        if !self.tray_added {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.ctrl.hwnd,
            uID: 1,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        write_wide_fixed(&mut nid.szTip, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&mut self) {
        if !self.tray_added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.ctrl.hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.tray_added = false;
    }

    fn hide_to_tray(&self) {
        unsafe {
            let _ = ShowWindow(self.ctrl.hwnd, SW_HIDE);
        }
        trim_working_set();
    }

    fn show_from_tray(&self) {
        unsafe {
            let _ = ShowWindow(self.ctrl.hwnd, SW_RESTORE);
            let _ = ShowWindow(self.ctrl.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.ctrl.hwnd);
        }
    }

    fn start_load_all(&mut self, force_refresh: bool) {
        let Some(client) = self.vk_client.clone() else {
            self.status_override = Some("Нажмите «Аккаунт» → Войти".into());
            self.status_clear_ticks = 0;
            self.refresh_status_label();
            return;
        };
        if force_refresh {
            self.playlist_cache.clear();
        }
        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let c_pl = client.clone();
        thread::spawn(move || {
            let res = c_pl.load_playlists();
            let uid = c_pl.user_id();
            post_ui_msg(hwnd_raw, &q, UiMsg::PlaylistsLoaded(res, uid));
        });
        self.start_load_active_playlist(force_refresh);
    }

    fn select_playlist(&mut self, idx: usize) {
        if idx >= self.playlists.len() {
            return;
        }
        self.active_playlist_idx = idx;
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, false);
        }
        self.start_load_active_playlist(false);
    }

    fn start_load_active_playlist(&mut self, force_refresh: bool) {
        let Some(pl) = self.playlists.get(self.active_playlist_idx).cloned() else {
            return;
        };
        let key = (pl.owner_id, pl.id);
        if !force_refresh {
            if let Some(cached) = self.playlist_cache.get(&key).cloned() {
                self.all_tracks = cached;
                self.queue.clear_for_playlist_change();
                self.status_override = None;
                self.status_clear_ticks = 0;
                self.apply_filter();
                return;
            }
        }
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        if self.is_loading_tracks {
            return;
        }
        self.is_loading_tracks = true;
        self.status_override = Some(format!("Загрузка «{}»...", pl.title));
        self.status_clear_ticks = 0;
        self.refresh_status_label();
        unsafe {
            let _ = EnableWindow(self.ctrl.btn_refresh, false);
        }

        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        thread::spawn(move || {
            let q_prog = q.clone();
            let res = client.load_playlist_tracks(&pl, |count| {
                post_ui_msg(hwnd_raw, &q_prog, UiMsg::TrackProgress(count));
            });
            let uid = client.user_id();
            let actual_key = (if pl.owner_id != 0 { pl.owner_id } else { uid }, pl.id);
            post_ui_msg(
                hwnd_raw,
                &q,
                UiMsg::TracksLoaded {
                    playlist_key: actual_key,
                    res,
                    detected_uid: uid,
                },
            );
        });
    }

    fn apply_filter(&mut self) {
        let query = get_text(self.ctrl.edit_search).trim().to_lowercase();
        self.filtered_indices.clear();
        if query.is_empty() {
            self.filtered_indices.extend(0..self.all_tracks.len());
        } else {
            for (idx, t) in self.all_tracks.iter().enumerate() {
                if t.artist.to_lowercase().contains(&query)
                    || t.title.to_lowercase().contains(&query)
                {
                    self.filtered_indices.push(idx);
                }
            }
        }
        self.queue.retain_in_bounds(self.all_tracks.len());

        unsafe {
            SendMessageW(
                self.ctrl.listview,
                LVM_SETITEMCOUNT,
                Some(WPARAM(self.filtered_indices.len())),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
        }
        self.queue
            .rebuild_auto(&self.filtered_indices, self.cfg.shuffle, self.queue.current);
        self.sync_queue_list_count();
        self.refresh_status_label();
    }

    fn shuffle_all_and_play(&mut self) {
        if self.filtered_indices.is_empty() {
            return;
        }
        self.cfg.shuffle = true;
        config::save_config(&self.cfg);
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_shuffle), None, false);
        }
        if let Some(first) = self.queue.shuffle_all_start(&self.filtered_indices) {
            self.sync_queue_list_count();
            self.play_track_index(first);
        }
    }

    fn play_track_from_user_click(&mut self, track_idx: usize) {
        self.queue
            .select_from_list(track_idx, &self.filtered_indices, self.cfg.shuffle);
        self.sync_queue_list_count();
        self.play_track_index(track_idx);
    }

    fn play_track_index(&mut self, track_idx: usize) {
        self.retried_current_track = false;
        self.consecutive_errors = 0;
        self.play_track_index_inner(track_idx);
    }

    fn play_track_index_inner(&mut self, track_idx: usize) {
        let Some(track) = self.all_tracks.get(track_idx).cloned() else {
            return;
        };
        let Some(client) = self.vk_client.clone() else {
            return;
        };

        self.queue.current = Some(track_idx);
        self.play_request_id += 1;
        let req_id = self.play_request_id;

        INTERACT.with(|s| {
            let mut st = s.get();
            st.seek_ratio = 0.0;
            st.seek_dragging = false;
            s.set(st);
        });
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
            let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
        }

        let display = track.display_name();
        set_text(self.ctrl.lbl_now_playing, &format!("⏳ {display}"));
        self.update_tray_tip(&format!("VK Музыка: {display}"));
        self.sync_queue_list_count();
        self.scroll_queue_to_current();
        self.refresh_playing_highlight();

        if let Some(cached_url) = client.get_cached_url(track.owner_id, track.id) {
            if let Some(ref audio) = self.audio {
                set_text(self.ctrl.lbl_now_playing, &display);
                self.current_generation = audio.play(
                    cached_url,
                    client.cookie_header().to_string(),
                    client.user_agent().to_string(),
                    track.duration,
                );
                unsafe {
                    let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                }
            }
            return;
        }

        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let duration_sec = track.duration;
        thread::spawn(move || {
            let url = client.resolve_track(&track);
            post_ui_msg(
                hwnd_raw,
                &q,
                UiMsg::UrlResolved {
                    track_idx,
                    url,
                    cookie_header: client.cookie_header().to_string(),
                    user_agent: client.user_agent().to_string(),
                    duration_sec,
                    request_id: req_id,
                },
            );
        });
    }

    fn maybe_prefetch_next_track(&mut self) {
        let Some(ref audio) = self.audio else {
            return;
        };
        if self.current_generation == 0 || self.prefetched_for_gen == self.current_generation {
            return;
        }
        if !audio.state.is_playing.load(Ordering::Relaxed)
            || audio.state.position_ms.load(Ordering::Relaxed) < 1500
        {
            return;
        }
        self.prefetched_for_gen = self.current_generation;

        let Some(next_idx) = self.queue.peek_next() else {
            return;
        };
        let (Some(next_track), Some(client)) =
            (self.all_tracks.get(next_idx).cloned(), self.vk_client.clone())
        else {
            return;
        };

        if let Some(url) = client.get_cached_url(next_track.owner_id, next_track.id) {
            audio.prefetch_next(
                url,
                client.cookie_header().to_string(),
                client.user_agent().to_string(),
            );
        } else {
            thread::spawn(move || {
                let _ = client.resolve_track(&next_track);
            });
            self.prefetched_for_gen = 0;
        }
    }

    /// Dynamically scrolls ONLY the Queue panel so both the currently playing track
    /// and upcoming track(s) stay visible (keeping finished tracks visible right above).
    fn scroll_queue_to_current(&self) {
        let Some(cur_row) = self.queue.current_display_row() else {
            return;
        };
        let total = self.queue.display_len();
        if total == 0 {
            return;
        }
        unsafe {
            let page =
                (SendMessageW(self.ctrl.lv_queue, LVM_GETCOUNTPERPAGE, None, None).0 as usize)
                    .max(1);
            let desired_top = if page >= 6 {
                cur_row.saturating_sub(2)
            } else if page >= 3 {
                cur_row.saturating_sub(1)
            } else {
                cur_row
            };
            let desired_bottom = (desired_top + page - 1).min(total - 1);
            SendMessageW(
                self.ctrl.lv_queue,
                LVM_ENSUREVISIBLE,
                Some(WPARAM(desired_bottom)),
                Some(LPARAM(0)),
            );
            SendMessageW(
                self.ctrl.lv_queue,
                LVM_ENSUREVISIBLE,
                Some(WPARAM(desired_top)),
                Some(LPARAM(0)),
            );
        }
    }

    /// Repaints the playing-row indicator in Tracks & Queue WITHOUT jumping/scrolling the user's list!
    fn refresh_playing_highlight(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn toggle_play_pause(&mut self) {
        let Some(ref audio) = self.audio else {
            return;
        };
        if !audio.state.is_playing.load(Ordering::Relaxed) {
            if let Some(cur) = self.queue.current {
                self.play_track_index(cur);
            } else if let Some(&first) = self.filtered_indices.first() {
                self.play_track_from_user_click(first);
            }
            return;
        }
        let _ = audio.toggle_pause();
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn next_track(&mut self, from_auto_end: bool) {
        if let Some(idx) = self.queue.advance_next(
            &self.filtered_indices,
            self.cfg.shuffle,
            self.cfg.repeat_one,
            from_auto_end,
        ) {
            self.sync_queue_list_count();
            self.play_track_index(idx);
        }
    }

    fn prev_track(&mut self) {
        if let Some(idx) = self.queue.step_prev(&self.filtered_indices, self.cfg.shuffle) {
            self.sync_queue_list_count();
            self.play_track_index(idx);
        }
    }

    pub(super) fn seek_to_ratio(&self, ratio: f64, commit: bool) {
        let Some(ref audio) = self.audio else {
            return;
        };
        let dur_ms = audio.state.duration_ms.load(Ordering::Relaxed);
        if dur_ms == 0 {
            return;
        }
        let target_ms = (ratio.clamp(0.0, 1.0) * dur_ms as f64) as u64;
        let (ps, ds) = (target_ms / 1000, dur_ms / 1000);
        set_text(
            self.ctrl.lbl_time,
            &format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60),
        );
        if commit {
            audio.seek(target_ms as f64 / 1000.0);
        }
    }

    pub(super) fn set_volume_ratio(&mut self, ratio: f64, save: bool) {
        let vol = (ratio as f32).clamp(0.0, 1.0);
        self.cfg.volume = vol;
        if let Some(ref audio) = self.audio {
            audio.set_volume(vol);
        }
        if save {
            config::save_config(&self.cfg);
        }
    }

    fn refresh_status_label(&self) {
        let ram = current_ram_mb();
        let text = if let Some(ref ov) = self.status_override {
            format!("{ov}  •  ОЗУ: {ram:.1} МБ")
        } else if self.filtered_indices.len() != self.all_tracks.len() {
            format!(
                "Показано {}/{}  •  ОЗУ: {ram:.1} МБ",
                self.filtered_indices.len(),
                self.all_tracks.len()
            )
        } else {
            format!("Треков: {}  •  ОЗУ: {ram:.1} МБ", self.all_tracks.len())
        };
        set_text(self.ctrl.lbl_ram_status, &text);
    }

    fn on_timer_tick(&mut self) {
        if self.status_clear_ticks > 0 {
            self.status_clear_ticks -= 1;
            if self.status_clear_ticks == 0 && !self.is_loading_tracks {
                self.status_override = None;
            }
        }
        self.refresh_status_label();
        self.maybe_prefetch_next_track();

        if let Some(ref audio) = self.audio {
            if audio.state.is_playing.load(Ordering::Relaxed)
                && !INTERACT.with(|s| s.get().seek_dragging)
            {
                let pos_ms = audio.state.position_ms.load(Ordering::Relaxed);
                let dur_ms = audio.state.duration_ms.load(Ordering::Relaxed).max(1);
                let (ps, ds) = ((pos_ms / 1000).min(dur_ms / 1000), dur_ms / 1000);
                set_text(
                    self.ctrl.lbl_time,
                    &format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60),
                );
                INTERACT.with(|s| {
                    let mut st = s.get();
                    st.seek_ratio = (pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0);
                    s.set(st);
                });
                unsafe {
                    let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
                }
            }
        }
    }

    fn drain_ui_queue(&mut self) -> Option<String> {
        let msgs: Vec<UiMsg> = self.ui_queue.lock().ok()?.drain(..).collect();
        let mut pending_error = None;

        for msg in msgs {
            match msg {
                UiMsg::PlaylistsLoaded(res, uid) => {
                    self.persist_detected_uid(uid);
                    if let Ok(pls) = res {
                        if !pls.is_empty() {
                            self.playlists = pls;
                            if self.active_playlist_idx >= self.playlists.len() {
                                self.active_playlist_idx = 0;
                            }
                            self.sync_playlist_list_count();
                        }
                    }
                }
                UiMsg::TrackProgress(count) => {
                    self.status_override = Some(format!("Загружено треков: {count}..."));
                    self.status_clear_ticks = 0;
                    self.refresh_status_label();
                }
                UiMsg::TracksLoaded {
                    playlist_key,
                    res,
                    detected_uid,
                } => {
                    self.is_loading_tracks = false;
                    unsafe {
                        let _ = EnableWindow(self.ctrl.btn_refresh, true);
                        let _ = InvalidateRect(Some(self.ctrl.btn_refresh), None, false);
                    }
                    self.persist_detected_uid(detected_uid);
                    match res {
                        Ok(tracks) => {
                            let arc: Arc<[Track]> = Arc::from(tracks);
                            self.playlist_cache.insert(playlist_key, arc.clone());
                            self.all_tracks = arc;
                            self.queue.clear_for_playlist_change();
                            self.status_override = None;
                            self.status_clear_ticks = 0;
                            if self.queue.current.is_none() {
                                set_text(
                                    self.ctrl.lbl_now_playing,
                                    "Готово — двойной клик: играть • ПКМ: в очередь",
                                );
                            }
                            self.apply_filter();
                            trim_working_set();
                        }
                        Err(err) => {
                            self.status_override = Some("Ошибка загрузки".into());
                            self.status_clear_ticks = 0;
                            self.refresh_status_label();
                            pending_error = Some(err);
                        }
                    }
                }
                UiMsg::UrlResolved {
                    track_idx,
                    url,
                    cookie_header,
                    user_agent,
                    duration_sec,
                    request_id,
                } => {
                    if request_id != self.play_request_id {
                        continue;
                    }
                    match url {
                        Ok(stream_url) => {
                            if let Some(t) = self.all_tracks.get(track_idx) {
                                set_text(self.ctrl.lbl_now_playing, &t.display_name());
                            }
                            if let Some(ref audio) = self.audio {
                                self.current_generation = audio.play(
                                    stream_url,
                                    cookie_header,
                                    user_agent,
                                    duration_sec,
                                );
                                unsafe {
                                    let _ =
                                        InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                                }
                            }
                        }
                        Err(err) => self.handle_track_failure(track_idx, &err),
                    }
                }
                UiMsg::Player(ev) => match ev {
                    PlayerEvent::TrackEnded(gen) if gen == self.current_generation => {
                        self.consecutive_errors = 0;
                        self.next_track(true);
                    }
                    PlayerEvent::TrackError(gen, err) if gen == self.current_generation => {
                        if let Some(tidx) = self.queue.current {
                            self.handle_track_failure(tidx, &err);
                        }
                    }
                    _ => {}
                },
            }
        }
        pending_error
    }

    fn persist_detected_uid(&mut self, uid: i64) {
        if uid <= 0 {
            return;
        }
        if let Some(ref mut sess) = self.session {
            if sess.user_id != uid {
                sess.user_id = uid;
                let _ = config::save_session(sess);
            }
        }
        if let Some(first) = self.playlists.first_mut() {
            if first.id == -1 && first.owner_id == 0 {
                first.owner_id = uid;
            }
        }
    }

    fn handle_track_failure(&mut self, track_idx: usize, err: &str) {
        if !self.retried_current_track {
            self.retried_current_track = true;
            if let (Some(t), Some(ref client)) =
                (self.all_tracks.get(track_idx), self.vk_client.as_ref())
            {
                client.invalidate_cached_url(t.owner_id, t.id);
            }
            set_text(self.ctrl.lbl_now_playing, "Переподключение к потоку...");
            self.play_track_index_inner(track_idx);
            return;
        }

        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        if self.consecutive_errors <= 3
            && (self.filtered_indices.len() > 1 || !self.queue.manual.is_empty())
        {
            set_text(
                self.ctrl.lbl_now_playing,
                &format!("Пропуск трека ({err})..."),
            );
            self.next_track(false);
        } else {
            self.consecutive_errors = 0;
            set_text(
                self.ctrl.lbl_now_playing,
                &format!("Ошибка воспроизведения: {err}"),
            );
            unsafe {
                let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            }
        }
    }

    fn show_account_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let top_flags = if self.cfg.always_on_top {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            for (flags, id, label) in [
                (MF_STRING, IDM_TRAY_RELOGIN, "Сменить Cookie (F12)"),
                (MF_STRING, IDM_TRAY_LOGOUT, "Выйти из аккаунта"),
                (MF_SEPARATOR, 0, ""),
                (top_flags, IDM_TRAY_TOPMOST, "Поверх всех окон"),
                (MF_STRING, IDM_TRAY_MINI, "Мини-режим / Полный вид"),
            ] {
                if flags == MF_SEPARATOR {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                } else {
                    let w = to_wide(label);
                    let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
                }
            }
            let mut rc = RECT::default();
            let _ = GetWindowRect(self.ctrl.btn_account, &mut rc);
            let _ = SetForegroundWindow(self.ctrl.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_TOPALIGN,
                rc.left,
                rc.bottom + 2,
                None,
                self.ctrl.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }

    fn show_context_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let is_vis = IsWindowVisible(self.ctrl.hwnd).as_bool();
            let top_flags = if self.cfg.always_on_top {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let show_lbl = if is_vis {
                "Свернуть в трей"
            } else {
                "Показать окно"
            };

            for (flags, id, label) in [
                (top_flags, IDM_TRAY_TOPMOST, "Поверх всех окон"),
                (MF_STRING, IDM_TRAY_MINI, "Мини-режим / Полный вид"),
                (MF_STRING, IDM_TRAY_SHOW, show_lbl),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_PLAY_PAUSE, "Пауза / Играть"),
                (MF_STRING, IDM_TRAY_NEXT, "Следующий трек"),
                (MF_STRING, IDM_TRAY_PREV, "Предыдущий трек"),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_RELOGIN, "Сменить Cookie (F12)"),
                (MF_STRING, IDM_TRAY_LOGOUT, "Выйти из аккаунта"),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_EXIT, "Выход"),
            ] {
                if flags == MF_SEPARATOR {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                } else {
                    let w = to_wide(label);
                    let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
                }
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.ctrl.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                None,
                self.ctrl.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

unsafe extern "system" fn main_wnd_proc(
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
            FillRect(hdc, &rc, THEME.with(|t| t.get().brush_bg));
            LRESULT(1)
        }
        WM_SIZE => {
            relayout_now();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = 260;
            mmi.ptMinTrackSize.y = 128;
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let src = HWND(wparam.0 as *mut _);
            let theme = THEME.with(|t| t.get());
            if src == theme.lv_tracks || src == theme.lv_queue {
                return LRESULT(0);
            }
            APP.with(|a| {
                if let Ok(b) = a.try_borrow() {
                    if let Some(app) = b.as_ref() {
                        app.show_context_menu();
                    }
                }
            });
            LRESULT(0)
        }
        WM_DRAWITEM => {
            theme::draw_dark_button(&*(lparam.0 as *const DRAWITEMSTRUCT));
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let ctl = HWND(lparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetBkColor(hdc, COLORREF(CLR_BG));
            let muted = ctl == t.lbl_ram_status
                || ctl == t.lbl_time
                || ctl == t.lbl_pl_hdr
                || ctl == t.lbl_q_hdr;
            SetTextColor(hdc, COLORREF(if muted { CLR_MUTED } else { CLR_TEXT }));
            LRESULT(t.brush_bg.0 as isize)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            SetBkColor(hdc, COLORREF(CLR_EDIT_BG));
            LRESULT(t.brush_edit.0 as isize)
        }
        WM_TIMER if wparam.0 == TIMER_UI_TICK => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.on_timer_tick();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_WAKE => {
            let err = APP.with(|a| {
                a.try_borrow_mut()
                    .ok()
                    .and_then(|mut b| b.as_mut()?.drain_ui_queue())
            });
            if let Some(e) = err {
                show_error(hwnd, &e);
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            match (lparam.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => APP.with(|a| {
                    if let Ok(b) = a.try_borrow() {
                        if let Some(app) = b.as_ref() {
                            if IsWindowVisible(app.ctrl.hwnd).as_bool() {
                                app.hide_to_tray();
                            } else {
                                app.show_from_tray();
                            }
                        }
                    }
                }),
                WM_RBUTTONUP => APP.with(|a| {
                    if let Ok(b) = a.try_borrow() {
                        if let Some(app) = b.as_ref() {
                            app.show_context_menu();
                        }
                    }
                }),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SYSCOMMAND => {
            let cmd = wparam.0 & 0xFFF0;
            if cmd == IDM_SYS_TOPMOST {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.toggle_always_on_top();
                        }
                    }
                });
                return LRESULT(0);
            } else if cmd == IDM_SYS_MINI {
                APP.with(|a| {
                    if let Ok(b) = a.try_borrow() {
                        if let Some(app) = b.as_ref() {
                            app.toggle_mini_mode();
                        }
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_HOTKEY => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        match wparam.0 as i32 {
                            HK_PLAY_PAUSE => app.toggle_play_pause(),
                            HK_NEXT => app.next_track(false),
                            HK_PREV => app.prev_track(),
                            HK_STOP => {
                                if let Some(ref audio) = app.audio {
                                    audio.stop();
                                }
                                let _ = InvalidateRect(Some(app.ctrl.btn_play_pause), None, false);
                            }
                            _ => {}
                        }
                    }
                }
            });
            LRESULT(0)
        }
        WM_COMMAND => handle_command(hwnd, wparam),
        WM_NOTIFY => handle_notify(lparam),
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TIMER_UI_TICK);
            for id in [HK_PLAY_PAUSE, HK_NEXT, HK_PREV, HK_STOP] {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        if let Some(ref audio) = app.audio {
                            audio.stop();
                        }
                        app.remove_tray_icon();
                        let _ = DeleteObject(app.font_normal.into());
                        let _ = DeleteObject(app.font_bold.into());
                        let _ = DeleteObject(app.brush_bg.into());
                        let _ = DeleteObject(app.brush_edit.into());
                        let _ = DestroyIcon(app.tray_icon);
                    }
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn handle_command(hwnd: HWND, wparam: WPARAM) -> LRESULT {
    let id = wparam.0 & 0xFFFF;
    let notif = (wparam.0 >> 16) & 0xFFFF;
    match id {
        ID_BTN_ACCOUNT => APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    app.show_account_menu();
                }
            }
        }),
        IDM_TRAY_LOGOUT => {
            config::clear_session();
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        if let Some(ref audio) = app.audio {
                            audio.stop();
                        }
                        app.session = None;
                        app.vk_client = None;
                        app.playlist_cache.clear();
                        app.all_tracks = Arc::from([]);
                        app.filtered_indices.clear();
                        app.queue.clear_all();
                        app.playlists = vec![Playlist {
                            id: -1,
                            owner_id: 0,
                            access_hash: "".into(),
                            title: "Вся музыка".into(),
                        }];
                        app.active_playlist_idx = 0;
                        app.sync_playlist_list_count();
                        app.apply_filter();
                        set_text(app.ctrl.lbl_now_playing, "Вы вышли из аккаунта");
                        let _ = InvalidateRect(Some(app.ctrl.btn_play_pause), None, false);
                        app.status_override = Some("Нажмите «Аккаунт» → Войти".into());
                        app.status_clear_ticks = 0;
                        app.refresh_status_label();
                    }
                }
            });
        }
        IDM_TRAY_RELOGIN => {
            APP.with(|a| {
                if let Ok(b) = a.try_borrow() {
                    if let Some(app) = b.as_ref() {
                        app.show_from_tray();
                    }
                }
            });
            if let Some(raw) = show_cookie_input_dialog(hwnd) {
                let sess = SessionData::from_raw_cookie_input(&raw);
                if sess.is_valid() {
                    if let Err(e) = config::save_session(&sess) {
                        show_error(hwnd, &e);
                    } else {
                        APP.with(|a| {
                            if let Ok(mut b) = a.try_borrow_mut() {
                                if let Some(app) = b.as_mut() {
                                    app.vk_client = Some(Arc::new(VkClient::new(&sess)));
                                    app.session = Some(sess);
                                    app.start_load_all(true);
                                }
                            }
                        });
                    }
                } else {
                    show_error(
                        hwnd,
                        "Не найдена кука remixsid / remixnsid.\nСкопируйте Copy as cURL из F12 → Network → Doc → F5.",
                    );
                }
            }
        }
        ID_BTN_REFRESH => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.start_load_all(true);
                }
            }
        }),
        ID_BTN_SHUFFLE_ALL => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.shuffle_all_and_play();
                }
            }
        }),
        ID_EDIT_SEARCH if notif == EN_CHANGE as usize => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.apply_filter();
                }
            }
        }),
        ID_BTN_PLAY_PAUSE | IDM_TRAY_PLAY_PAUSE => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.toggle_play_pause();
                }
            }
        }),
        ID_BTN_NEXT | IDM_TRAY_NEXT => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.next_track(false);
                }
            }
        }),
        ID_BTN_PREV | IDM_TRAY_PREV => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.prev_track();
                }
            }
        }),
        ID_BTN_SHUFFLE => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.shuffle = !app.cfg.shuffle;
                    config::save_config(&app.cfg);
                    app.queue
                        .rebuild_auto(&app.filtered_indices, app.cfg.shuffle, app.queue.current);
                    app.sync_queue_list_count();
                    let _ = InvalidateRect(Some(app.ctrl.btn_shuffle), None, false);
                }
            }
        }),
        ID_BTN_REPEAT => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.repeat_one = !app.cfg.repeat_one;
                    config::save_config(&app.cfg);
                    let _ = InvalidateRect(Some(app.ctrl.btn_repeat), None, false);
                }
            }
        }),
        ID_BTN_TRAY => APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    app.hide_to_tray();
                }
            }
        }),
        IDM_TRAY_TOPMOST => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.toggle_always_on_top();
                }
            }
        }),
        IDM_TRAY_MINI => APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    app.toggle_mini_mode();
                }
            }
        }),
        IDM_TRAY_SHOW => APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    if IsWindowVisible(app.ctrl.hwnd).as_bool() {
                        app.hide_to_tray();
                    } else {
                        app.show_from_tray();
                    }
                }
            }
        }),
        IDM_TRAY_EXIT => {
            let _ = DestroyWindow(hwnd);
        }
        _ => {}
    }
    LRESULT(0)
}

unsafe fn set_disp_text(di: &mut NMLVDISPINFOW, text: &str) {
    DISP_BUF.with(|buf| {
        let mut b = buf.borrow_mut();
        *b = to_wide(text);
        di.item.pszText = windows::core::PWSTR(b.as_mut_ptr());
    });
}

unsafe fn handle_notify(lparam: LPARAM) -> LRESULT {
    let hdr = &*(lparam.0 as *const NMHDR);

    match hdr.idFrom {
        ID_LV_PLAYLISTS => match hdr.code {
            LVN_GETDISPINFOW => {
                let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
                if (di.item.mask & LVIF_TEXT).0 != 0 {
                    let row = di.item.iItem as usize;
                    let txt = APP.with(|a| {
                        a.try_borrow().ok().and_then(|b| {
                            let pl = b.as_ref()?.playlists.get(row)?;
                            Some(format!("{}{}", if pl.id == -1 { "♪ " } else { "≡ " }, pl.title))
                        })
                    });
                    if let Some(t) = txt {
                        set_disp_text(di, &t);
                    }
                }
                LRESULT(0)
            }
            NM_CLICK | NM_DBLCLK | LVN_ITEMACTIVATE => {
                let sel = SendMessageW(
                    hdr.hwndFrom,
                    LVM_GETNEXTITEM,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(LVNI_SELECTED as isize)),
                )
                .0;
                if sel >= 0 {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                app.select_playlist(sel as usize);
                            }
                        }
                    });
                }
                LRESULT(0)
            }
            NM_CUSTOMDRAW => {
                let cd = &mut *(lparam.0 as *mut NMLVCUSTOMDRAW);
                if cd.nmcd.dwDrawStage == CDDS_PREPAINT {
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let is_sel = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let is_active = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| Some(b.as_ref()?.active_playlist_idx == row))
                            .unwrap_or(false)
                    });
                    let (bk, fg) = if is_active {
                        (CLR_ACCENT_ROW, CLR_ACCENT_TXT)
                    } else if is_sel {
                        (CLR_ROW_SEL, CLR_TEXT)
                    } else {
                        (CLR_PANEL, CLR_TEXT)
                    };
                    cd.clrTextBk = COLORREF(bk);
                    cd.clrText = COLORREF(fg);
                    return LRESULT(CDRF_NEWFONT as isize);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        },

        ID_LISTVIEW => match hdr.code {
            LVN_GETDISPINFOW => {
                let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
                if (di.item.mask & LVIF_TEXT).0 != 0 {
                    let row = di.item.iItem as usize;
                    let col = di.item.iSubItem;
                    let txt = APP.with(|a| {
                        a.try_borrow().ok().and_then(|b| {
                            let app = b.as_ref()?;
                            let tidx = *app.filtered_indices.get(row)?;
                            let t = app.all_tracks.get(tidx)?;
                            let is_cur = app.queue.current == Some(tidx);
                            let is_paused = app
                                .audio
                                .as_ref()
                                .is_some_and(|e| e.state.is_paused.load(Ordering::Relaxed));
                            Some(match col {
                                0 if is_cur => if is_paused { "||" } else { "▶" }.to_string(),
                                0 => format!("{}", row + 1),
                                1 => t.artist.to_string(),
                                2 => t.title.to_string(),
                                3 => t.duration_str(),
                                _ => String::new(),
                            })
                        })
                    });
                    if let Some(t) = txt {
                        set_disp_text(di, &t);
                    }
                }
                LRESULT(0)
            }
            NM_DBLCLK | LVN_ITEMACTIVATE => {
                let sel = SendMessageW(
                    hdr.hwndFrom,
                    LVM_GETNEXTITEM,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(LVNI_SELECTED as isize)),
                )
                .0;
                if sel >= 0 {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if let Some(&tidx) = app.filtered_indices.get(sel as usize) {
                                    app.play_track_from_user_click(tidx);
                                }
                            }
                        }
                    });
                }
                LRESULT(0)
            }
            NM_RCLICK => {
                let nia = &*(lparam.0 as *const NMITEMACTIVATE);
                if nia.iItem >= 0 {
                    let row = nia.iItem as usize;
                    let clear = LVITEMW {
                        stateMask: LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0),
                        state: LIST_VIEW_ITEM_STATE_FLAGS(0),
                        ..Default::default()
                    };
                    SendMessageW(
                        hdr.hwndFrom,
                        LVM_SETITEMSTATE,
                        Some(WPARAM(row)),
                        Some(LPARAM(&clear as *const _ as isize)),
                    );
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if let Some(&tidx) = app.filtered_indices.get(row) {
                                    app.add_to_manual_queue(tidx);
                                }
                            }
                        }
                    });
                }
                LRESULT(1)
            }
            NM_CUSTOMDRAW => {
                let cd = &mut *(lparam.0 as *mut NMLVCUSTOMDRAW);
                if cd.nmcd.dwDrawStage == CDDS_PREPAINT {
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let is_sel = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let is_cur = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| {
                                let app = b.as_ref()?;
                                Some(app.queue.current == Some(*app.filtered_indices.get(row)?))
                            })
                            .unwrap_or(false)
                    });
                    let (bk, fg) = if is_cur {
                        (CLR_ACCENT_ROW, CLR_ACCENT_TXT)
                    } else if is_sel {
                        (CLR_ROW_SEL, CLR_TEXT)
                    } else {
                        (CLR_PANEL, CLR_TEXT)
                    };
                    cd.clrTextBk = COLORREF(bk);
                    cd.clrText = COLORREF(fg);
                    return LRESULT(CDRF_NEWFONT as isize);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        },

        ID_LV_QUEUE => match hdr.code {
            LVN_GETDISPINFOW => {
                let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
                if (di.item.mask & LVIF_TEXT).0 != 0 {
                    let row = di.item.iItem as usize;
                    let txt = APP.with(|a| {
                        a.try_borrow().ok().and_then(|b| {
                            let app = b.as_ref()?;
                            let (tidx, kind) = app.queue.display_item_at(row)?;
                            let t = app.all_tracks.get(tidx)?;
                            Some(match kind {
                                QueueItemKind::Current => {
                                    let is_paused = app
                                        .audio
                                        .as_ref()
                                        .is_some_and(|e| e.state.is_paused.load(Ordering::Relaxed));
                                    let sym = if is_paused { "||" } else { "▶" };
                                    format!("{}. {sym} {} — {}", row + 1, t.artist, t.title)
                                }
                                QueueItemKind::Manual => {
                                    format!("{}. + {} — {}", row + 1, t.artist, t.title)
                                }
                                QueueItemKind::Played | QueueItemKind::Auto => {
                                    format!("{}. {} — {}", row + 1, t.artist, t.title)
                                }
                            })
                        })
                    });
                    if let Some(t) = txt {
                        set_disp_text(di, &t);
                    }
                }
                LRESULT(0)
            }
            NM_DBLCLK | LVN_ITEMACTIVATE => {
                let sel = SendMessageW(
                    hdr.hwndFrom,
                    LVM_GETNEXTITEM,
                    Some(WPARAM(usize::MAX)),
                    Some(LPARAM(LVNI_SELECTED as isize)),
                )
                .0;
                if sel >= 0 {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                app.play_from_queue_row(sel as usize);
                            }
                        }
                    });
                }
                LRESULT(0)
            }
            NM_RCLICK => {
                let nia = &*(lparam.0 as *const NMITEMACTIVATE);
                if nia.iItem >= 0 {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                app.remove_from_queue_at(nia.iItem as usize);
                            }
                        }
                    });
                }
                LRESULT(1)
            }
            NM_CUSTOMDRAW => {
                let cd = &mut *(lparam.0 as *mut NMLVCUSTOMDRAW);
                if cd.nmcd.dwDrawStage == CDDS_PREPAINT {
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let is_sel = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let kind = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| Some(b.as_ref()?.queue.display_item_at(row)?.1))
                    });
                    let base_bk = if is_sel { CLR_ROW_SEL } else { CLR_PANEL };
                    let (bk, fg) = match kind {
                        Some(QueueItemKind::Current) => (CLR_ACCENT_ROW, CLR_ACCENT_TXT),
                        Some(QueueItemKind::Played) => (base_bk, CLR_MUTED),
                        Some(QueueItemKind::Manual) => (base_bk, CLR_MANUAL_Q_TXT),
                        Some(QueueItemKind::Auto) | None => (base_bk, CLR_TEXT),
                    };
                    cd.clrTextBk = COLORREF(bk);
                    cd.clrText = COLORREF(fg);
                    return LRESULT(CDRF_NEWFONT as isize);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        },

        _ => LRESULT(0),
    }
}

fn write_wide_fixed(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let max_chars = dst.len().saturating_sub(1);
    for (i, ch) in OsStr::new(text).encode_wide().take(max_chars).enumerate() {
        dst[i] = ch;
    }
}

fn show_error(hwnd: HWND, text: &str) {
    let wt = to_wide(text);
    let cap = to_wide("VK Музыка Lite");
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR(wt.as_ptr()),
            PCWSTR(cap.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn show_cookie_input_dialog(owner: HWND) -> Option<String> {
    COOKIE_DLG_RESULT.with(|r| *r.borrow_mut() = None);
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let cls = w!("VkMusicCookieF12DlgClass");
    let theme = THEME.with(|t| t.get());

    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(cookie_dlg_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: theme.brush_bg,
            lpszClassName: cls,
            ..Default::default()
        });

        let dlg = CreateWindowExW(
            Default::default(),
            cls,
            w!("Вход в VK через F12"),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            600,
            310,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );

        let mut cli = RECT::default();
        let _ = GetClientRect(dlg, &mut cli);
        let cw = (cli.right - cli.left).max(520);
        let ch = (cli.bottom - cli.top).max(240);
        let pad = 14;
        let inner_w = cw - pad * 2;

        let font = create_ui_font(-14, FW_NORMAL.0 as i32);
        let mut help_txt = to_wide(
            "1. Откройте vk.ru в браузере и нажмите F12 → вкладка Network (Сеть).\n\
             2. Нажмите сверху фильтр «Doc» и обновите страницу (F5) — останется 1 строка.\n\
             3. ПКМ по этой строке → Copy → Copy as cURL (bash или cmd).\n\
             4. Вставьте сюда (Ctrl+V) и нажмите «Войти»:",
        );

        // Measure actual wrapped text height so lines 3 & 4 are NEVER clipped at any DPI!
        let mut text_rc = RECT {
            left: 0,
            top: 0,
            right: inner_w,
            bottom: 0,
        };
        let hdc = GetDC(Some(dlg));
        if !hdc.is_invalid() {
            let old_f = SelectObject(hdc, font.into());
            let len = help_txt.len().saturating_sub(1);
            DrawTextW(
                hdc,
                &mut help_txt[..len],
                &mut text_rc,
                DT_CALCRECT | DT_WORDBREAK | DT_LEFT | DT_NOPREFIX,
            );
            SelectObject(hdc, old_f);
            ReleaseDC(Some(dlg), hdc);
        }
        let lbl_h = (text_rc.bottom - text_rc.top + 6).max(80);
        let btn_h = 30;
        let btn_y = ch - pad - btn_h;
        let edit_y = 12 + lbl_h + 10;
        let edit_h = (btn_y - 12 - edit_y).max(76);

        let lbl = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(help_txt.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            12,
            inner_w,
            lbl_h,
            Some(dlg),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let edit = CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_TABSTOP
                | WS_VSCROLL
                | WINDOW_STYLE(ES_MULTILINE as u32),
            pad,
            edit_y,
            inner_w,
            edit_h,
            Some(dlg),
            Some(HMENU(ID_DLG_COOKIE_EDIT as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_open = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Открыть vk.ru"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad,
            btn_y,
            120,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_OPEN_VK as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_cancel_x = cw - pad - 92;
        let btn_ok_x = btn_cancel_x - 8 - 92;

        let btn_ok = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Войти"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_ok_x,
            btn_y,
            92,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_COOKIE_OK as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_cancel = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            w!("Отмена"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_cancel_x,
            btn_y,
            92,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_COOKIE_CANCEL as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        for h in [lbl, edit, btn_open, btn_ok, btn_cancel] {
            SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        SendMessageW(edit, 0x00C5, Some(WPARAM(262_144)), Some(LPARAM(0)));
        for h in [edit, btn_open, btn_ok, btn_cancel] {
            let _ = SetWindowTheme(h, w!("DarkMode_Explorer"), None);
        }

        let _ = EnableWindow(owner, false);
        let mut msg = MSG::default();
        while IsWindow(Some(dlg)).as_bool() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
        let _ = DeleteObject(font.into());
    }

    COOKIE_DLG_RESULT.with(|r| r.borrow_mut().take())
}

unsafe extern "system" fn cookie_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetBkColor(hdc, COLORREF(CLR_BG));
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            LRESULT(t.brush_bg.0 as isize)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            SetBkColor(hdc, COLORREF(CLR_EDIT_BG));
            LRESULT(t.brush_edit.0 as isize)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            if id == ID_DLG_OPEN_VK {
                open_in_default_browser("https://vk.ru/audio");
            } else if id == ID_DLG_COOKIE_OK {
                if let Ok(edit) = GetDlgItem(Some(hwnd), ID_DLG_COOKIE_EDIT as i32) {
                    COOKIE_DLG_RESULT.with(|r| *r.borrow_mut() = Some(get_text(edit)));
                }
                let _ = DestroyWindow(hwnd);
            } else if id == ID_DLG_COOKIE_CANCEL {
                let _ = DestroyWindow(hwnd);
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
