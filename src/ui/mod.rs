//! Main Win32 application controller, event loop, tray, hotkeys, and F12 cookie dialog.

mod i18n;
mod layout;
mod taskbar;
mod theme;

use crate::audio::{AudioEngine, PlayerEvent};
use crate::cache;
use crate::config::{self, AppConfig, SessionData};
use crate::cover;
use crate::discord_rpc::DiscordRpc;
use crate::queue::{PlayQueue, QueueItemKind};
use crate::vk_api::{self, Playlist, SyncResult, Track, VkClient};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use theme::{
    AccentPalette, CLR_BG, CLR_DIVIDER, CLR_EDIT_BG, CLR_MANUAL_Q_TXT, CLR_MUTED, CLR_PANEL,
    CLR_TEXT,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC,
    InvalidateRect, RedrawWindow, ReleaseDC, RoundRect, SelectObject, SetBkColor, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_LEFT,
    DT_NOPREFIX, DT_WORDBREAK, FF_SWISS, FONT_CLIP_PRECISION, FW_BOLD, FW_NORMAL, HBITMAP, HBRUSH,
    HDC, HFONT, OPAQUE, OUT_DEFAULT_PRECIS, PS_SOLID, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
    RDW_UPDATENOW,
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
    LVIF_TEXT, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVHITTESTINFO, LVM_ENSUREVISIBLE,
    LVM_GETCOUNTPERPAGE, LVM_GETNEXTITEM, LVM_HITTEST, LVM_INSERTCOLUMNW, LVM_SETBKCOLOR,
    LVM_SETEXTENDEDLISTVIEWSTYLE, LVM_SETITEMCOUNT, LVM_SETITEMSTATE, LVM_SETTEXTBKCOLOR,
    LVM_SETTEXTCOLOR, LVNI_SELECTED, LVN_GETDISPINFOW, LVN_ITEMACTIVATE, LVSICF_NOINVALIDATEALL,
    LVSICF_NOSCROLL, LVS_EX_DOUBLEBUFFER, LVS_EX_FULLROWSELECT, LVS_NOCOLUMNHEADER, LVS_OWNERDATA,
    LVS_REPORT, LVS_SHOWSELALWAYS, LVS_SINGLESEL, NMHDR, NMITEMACTIVATE, NMLVCUSTOMDRAW,
    NMLVDISPINFOW, NM_CLICK, NM_CUSTOMDRAW, NM_RCLICK, WC_LISTVIEWW,
};
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, RegisterHotKey, ReleaseCapture, SetCapture, SetFocus, UnregisterHotKey,
    HOT_KEY_MODIFIERS, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallWindowProcW, CheckMenuItem, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetDlgItem, GetMessageW, GetSystemMenu, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, MessageBoxW,
    PostMessageW, PostQuitMessage,
    RegisterClassW, RegisterWindowMessageW, SendMessageW, SetCursor, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW,
    SetWindowPos, SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, BS_OWNERDRAW,
    BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, EN_CHANGE, ES_AUTOHSCROLL, ES_MULTILINE,
    GWLP_WNDPROC, HICON, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZENS,
    IDC_SIZEWE, IDYES, MB_ICONERROR, MB_ICONQUESTION, MB_OK, MB_YESNO, MF_CHECKED, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, MINMAXINFO,
    MSG, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_TOPALIGN, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NOTIFY, WM_RBUTTONUP, WM_SETFONT, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WNDCLASSW,
    WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;

// Custom messages
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
const TIMER_UI_TICK: usize = 1;

// Control IDs
pub(super) const ID_BTN_SHUFFLE_ALL: usize = 101;
const ID_BTN_REFRESH: usize = 102;
const ID_EDIT_SEARCH: usize = 103;
pub(super) const ID_BTN_ACCOUNT: usize = 104;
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
pub(super) const ID_BTN_LIB_ACTION: usize = 121;
const ID_SLIDER_VOL: usize = 122;
const ID_COVER: usize = 123;
const ID_LV_VK_SEARCH: usize = 124;
const ID_EDIT_QUEUE_SEARCH: usize = 125;
pub(super) const ID_BTN_CLEAR_SEARCH: usize = 126;
pub(super) const ID_BTN_CLEAR_QUEUE_SEARCH: usize = 127;
const EM_SETCUEBANNER: u32 = 0x1501;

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
const IDM_SET_DISCORD: usize = 211;
const IDM_SET_WIN_ACCENT: usize = 212;
const IDM_ACT_SAVE_MP3: usize = 213;
const IDM_SET_LANG: usize = 214;
const IDM_CHECK_UPDATE: usize = 215;
const IDM_SYS_TOPMOST: usize = 0x1010;
const LVM_SETCOLUMNW_MSG: u32 = 0x101A;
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
    pub lbl_vk_hdr: HWND,
    pub slider_seek: HWND,
    pub slider_vol: HWND,
    pub splitter_left: HWND,
    pub splitter_right: HWND,
    pub lv_tracks: HWND,
    pub lv_queue: HWND,
    pub cover_bmp: isize,
    pub palette: AccentPalette,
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
    pub q_press_row: i32,
    pub q_press_y: i32,
    pub q_drag_row: i32,
    pub q_drag_next_changed: bool,
    pub search_box_rc: RECT,
    pub q_search_box_rc: RECT,
    pub last_seek_ratio: f64,
}

#[derive(Clone, Copy)]
pub(super) struct Controls {
    pub hwnd: HWND,
    pub btn_shuffle_all: HWND,
    pub btn_refresh: HWND,
    pub lbl_search: HWND,
    pub edit_search: HWND,
    pub btn_clear_search: HWND,
    pub btn_account: HWND,
    pub btn_tray: HWND,
    pub lbl_pl_hdr: HWND,
    pub lv_playlists: HWND,
    pub splitter_left: HWND,
    pub hdr_tracks: HWND,
    pub listview: HWND,
    pub lbl_vk_hdr: HWND,
    pub lv_vk_search: HWND,
    pub splitter_right: HWND,
    pub lbl_q_hdr: HWND,
    pub edit_queue_search: HWND,
    pub btn_clear_queue_search: HWND,
    pub lv_queue: HWND,
    pub cover_ctrl: HWND,
    pub lbl_now_playing: HWND,
    pub lbl_ram_status: HWND,
    pub slider_seek: HWND,
    pub lbl_time: HWND,
    pub btn_prev: HWND,
    pub btn_play_pause: HWND,
    pub btn_next: HWND,
    pub btn_shuffle: HWND,
    pub btn_repeat: HWND,
    pub btn_lib_action: HWND,
    pub slider_vol: HWND,
}

enum UiMsg {
    PlaylistsLoaded(Result<Vec<Playlist>, String>, i64),
    TracksLoaded {
        playlist_key: (i64, i64),
        res: Result<Vec<Track>, String>,
        detected_uid: i64,
    },
    TracksSynced {
        playlist_key: (i64, i64),
        res: Result<SyncResult, String>,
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
    CoverLoaded {
        request_id: u64,
        hbmp: isize,
    },
    VkSearchDone {
        gen: u64,
        res: Result<Vec<Track>, String>,
    },
    LibraryActionDone {
        added: bool,
        orig_key: (i64, i64),
        new_key: Option<(i64, i64)>,
        res: Result<(), String>,
    },
    ExportDone {
        title: String,
        res: Result<(), String>,
    },
    UpdateChecked(Result<Option<(String, String)>, String>),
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
    /// Tracks currently in user's "Моя музыка" (`(owner_id, id)` -> ~50 KB for 3,200 tracks).
    user_library_ids: HashSet<(i64, i64)>,
    all_tracks: Arc<[Track]>,
    filtered_indices: Vec<usize>,
    vk_search_tracks: Vec<Track>,
    vk_search_gen: u64,
    vk_search_debounce_ticks: u8,
    vk_search_pending_query: String,
    current_external_track: Option<Track>,
    queue: PlayQueue,
    queue_filter_rows: Option<Vec<usize>>,
    current_generation: u64,
    play_request_id: u64,
    active_req_atomic: Arc<AtomicU64>,
    prefetched_for_gen: u64,
    retried_current_track: bool,
    consecutive_errors: u32,
    is_loading_tracks: bool,
    status_override: Option<String>,
    status_clear_ticks: u8,
    last_time_text: String,
    last_status_text: String,
    ram_tick_counter: u8,
    taskbar: taskbar::TaskbarControls,
    taskbar_msg: u32,
    discord: DiscordRpc,
    session_restored: bool,
    last_discord_key: (i64, i64, bool),
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
}

thread_local! {
    pub(super) static THEME: Cell<ThemeHandles> = Cell::new(ThemeHandles::default());
    pub(super) static INTERACT: Cell<InteractiveState> = Cell::new(InteractiveState {
        hdr_drag_div: -1,
        q_press_row: -1,
        q_drag_row: -1,
        col_widths: [48, 180, 260, 54],
        ..Default::default()
    });
    static QUEUE_ORIG_PROC: Cell<WNDPROC> = const { Cell::new(None) };
    static EDIT_ORIG_PROC: Cell<WNDPROC> = const { Cell::new(None) };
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
        a.try_borrow().ok().and_then(|b| {
            let app = b.as_ref()?;
            let search_active = !get_text(app.ctrl.edit_search).trim().is_empty();
            Some(layout::compute(&app.ctrl, &app.cfg, search_active))
        })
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
    let tray_icon = unsafe { LoadIconW(Some(hinst), PCWSTR(1 as *const u16)) }
        .unwrap_or_else(|_| theme::create_app_icon());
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
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(theme::cover_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: w!("VkMusicLiteCover"),
            ..Default::default()
        });
    }

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("VK Tiny"),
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
            lbl_vk_hdr: ctrl.lbl_vk_hdr,
            slider_seek: ctrl.slider_seek,
            slider_vol: ctrl.slider_vol,
            splitter_left: ctrl.splitter_left,
            splitter_right: ctrl.splitter_right,
            lv_tracks: ctrl.listview,
            lv_queue: ctrl.lv_queue,
            cover_bmp: 0,
            palette: theme::accent_from_color(if cfg.use_windows_accent {
                theme::windows_accent_color()
            } else {
                None
            }),
            main_hwnd: hwnd,
        });
    });

    INTERACT.with(|s| {
        s.set(InteractiveState {
            vol_ratio: cfg.volume as f64,
            col_widths: [cfg.col_num_w, cfg.col_artist_w, 240, cfg.col_time_w],
            hdr_drag_div: -1,
            q_press_row: -1,
            q_drag_row: -1,
            ..Default::default()
        });
    });

    // Subclass Queue ListView for single-click playback + smooth drag-and-drop reordering.
    unsafe {
        let prev = SetWindowLongPtrW(ctrl.lv_queue, GWLP_WNDPROC, queue_lv_proc as *const () as isize);
        let prev_proc: WNDPROC = if prev != 0 {
            Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(prev))
        } else {
            None
        };
        QUEUE_ORIG_PROC.with(|p| p.set(prev_proc));

        // Subclass both search EDIT controls so pressing Enter never triggers the Windows beep!
        let prev_ed = SetWindowLongPtrW(
            ctrl.edit_search,
            GWLP_WNDPROC,
            search_edit_proc as *const () as isize,
        );
        SetWindowLongPtrW(
            ctrl.edit_queue_search,
            GWLP_WNDPROC,
            search_edit_proc as *const () as isize,
        );
        let prev_ed_proc: WNDPROC = if prev_ed != 0 {
            Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(prev_ed))
        } else {
            None
        };
        EDIT_ORIG_PROC.with(|p| p.set(prev_ed_proc));
    }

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

    // Load cached playlists instantly on startup (0 HTTP delay!)
    let has_session = session.as_ref().is_some_and(|s| s.is_valid());
    let initial_playlists = has_session
        .then(cache::load_playlists)
        .flatten()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            vec![Playlist {
                id: -1,
                owner_id: session.as_ref().map(|s| s.user_id).unwrap_or(0),
                access_hash: "".into(),
                title: "Вся музыка".into(),
                is_mix: false,
            }]
        });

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
        playlists: initial_playlists,
        active_playlist_idx: 0,
        playlist_cache: HashMap::new(),
        user_library_ids: HashSet::new(),
        all_tracks: Arc::from([]),
        filtered_indices: Vec::new(),
        vk_search_tracks: Vec::new(),
        vk_search_gen: 0,
        vk_search_debounce_ticks: 0,
        vk_search_pending_query: String::new(),
        current_external_track: None,
        queue: PlayQueue::new(),
        queue_filter_rows: None,
        current_generation: 0,
        play_request_id: 0,
        active_req_atomic: Arc::new(AtomicU64::new(0)),
        prefetched_for_gen: 0,
        retried_current_track: false,
        consecutive_errors: 0,
        is_loading_tracks: false,
        status_override: None,
        status_clear_ticks: 0,
        last_time_text: String::new(),
        last_status_text: String::new(),
        ram_tick_counter: 0,
        taskbar: taskbar::TaskbarControls::new(),
        taskbar_msg: unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) },
        discord: DiscordRpc::new(),
        session_restored: false,
        last_discord_key: (0, 0, false),
        ui_queue,
    });

    state.init_system_menu();
    state.apply_always_on_top();
    state.apply_language();
    state.sync_playlist_list_count();
    state.sync_queue_list_count();
    state.add_tray_icon("VK Tiny");
    state.taskbar.install(hwnd, false);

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
        let btn_clear_search = make(w!("BUTTON"), "", btn_style, ID_BTN_CLEAR_SEARCH, false);
        let btn_account = make(w!("BUTTON"), "", btn_style, ID_BTN_ACCOUNT, false);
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

        let lbl_vk_hdr = make(w!("STATIC"), "ИЗ ВСЕГО ВК", SS_NOPREFIX_U32, 0, false);
        let lv_vk_search = make(WC_LISTVIEWW, "", lv_style, ID_LV_VK_SEARCH, false);
        style_dark_listview(lv_vk_search);
        insert_column(lv_vk_search, 0, "#", 48, LVCFMT_RIGHT);
        insert_column(lv_vk_search, 1, "Исполнитель", 180, LVCFMT_LEFT);
        insert_column(lv_vk_search, 2, "Название", 260, LVCFMT_LEFT);
        insert_column(lv_vk_search, 3, "Время", 54, LVCFMT_RIGHT);

        let splitter_right = make(w!("VkMusicLiteSplitter"), "", 0, ID_SPLITTER_RIGHT, false);
        let lbl_q_hdr = make(w!("STATIC"), "ОЧЕРЕДЬ", SS_NOPREFIX_U32, 0, false);
        let edit_queue_search = make(
            w!("EDIT"),
            "",
            ES_AUTOHSCROLL as u32 | WS_TABSTOP.0,
            ID_EDIT_QUEUE_SEARCH,
            false,
        );
        let cue = to_wide("поиск...");
        SendMessageW(
            edit_queue_search,
            EM_SETCUEBANNER,
            Some(WPARAM(1)),
            Some(LPARAM(cue.as_ptr() as isize)),
        );
        let btn_clear_queue_search =
            make(w!("BUTTON"), "", btn_style, ID_BTN_CLEAR_QUEUE_SEARCH, false);
        let lv_queue = make(WC_LISTVIEWW, "", lv_style, ID_LV_QUEUE, false);
        style_dark_listview(lv_queue);
        insert_column(lv_queue, 0, "Очередь", 200, LVCFMT_LEFT);

        let cover_ctrl = make(w!("VkMusicLiteCover"), "", 0, ID_COVER, false);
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
        let btn_lib_action = make(w!("BUTTON"), "", btn_style, ID_BTN_LIB_ACTION, false);
        let slider_vol = make(w!("VkMusicLiteSlider"), "", 0, ID_SLIDER_VOL, false);

        let _ = SetWindowTheme(edit_search, w!("DarkMode_Explorer"), None);
        let _ = SetWindowTheme(edit_queue_search, w!("DarkMode_Explorer"), None);

        Controls {
            hwnd: parent,
            btn_shuffle_all,
            btn_refresh,
            lbl_search,
            edit_search,
            btn_clear_search,
            btn_account,
            btn_tray,
            lbl_pl_hdr,
            lv_playlists,
            splitter_left,
            hdr_tracks,
            listview,
            lbl_vk_hdr,
            lv_vk_search,
            splitter_right,
            lbl_q_hdr,
            edit_queue_search,
            btn_clear_queue_search,
            lv_queue,
            cover_ctrl,
            lbl_now_playing,
            lbl_ram_status,
            slider_seek,
            lbl_time,
            btn_prev,
            btn_play_pause,
            btn_next,
            btn_shuffle,
            btn_repeat,
            btn_lib_action,
            slider_vol,
        }
    }
}

unsafe fn style_dark_listview(lv: HWND) {
    let _ = SetWindowTheme(lv, w!("DarkMode_Explorer"), None);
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
                "VK Tiny [Поверх]"
            } else {
                "VK Tiny"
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

    fn active_track(&self) -> Option<&Track> {
        if let Some(ref ext) = self.current_external_track {
            return Some(ext);
        }
        self.all_tracks.get(self.queue.current()?)
    }

    pub(super) fn is_current_in_library(&self) -> bool {
        let Some(t) = self.active_track() else {
            return false;
        };
        self.user_library_ids.contains(&(t.owner_id, t.id))
    }

    fn apply_accent_color(&self, accent: Option<u32>) {
        let pal = theme::accent_from_color(accent);
        THEME.with(|th| {
            let mut t = th.get();
            t.palette = pal;
            th.set(t);
        });
        unsafe {
            for h in [
                self.ctrl.slider_seek,
                self.ctrl.slider_vol,
                self.ctrl.btn_shuffle_all,
                self.ctrl.btn_play_pause,
                self.ctrl.btn_shuffle,
                self.ctrl.btn_repeat,
                self.ctrl.lv_playlists,
                self.ctrl.listview,
                self.ctrl.lv_vk_search,
                self.ctrl.lv_queue,
            ] {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
    }

    fn set_cover_bitmap(&self, new_hbmp: isize) {
        let old = THEME.with(|th| {
            let mut t = th.get();
            let prev = t.cover_bmp;
            t.cover_bmp = new_hbmp;
            th.set(t);
            prev
        });
        if old != 0 && old != new_hbmp {
            unsafe {
                let _ = DeleteObject(HBITMAP(old as *mut _).into());
            }
        }
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.cover_ctrl), None, false);
        }
    }

    /// Prepares a library add/delete request so `MessageBoxW` runs AFTER `APP` borrow is dropped
    /// (prevents RefCell re-entrancy that flipped the trash icon to '+' on Cancel!).
    fn prepare_library_action(&self) -> Option<(HWND, Arc<VkClient>, Track, bool, Arc<Mutex<VecDeque<UiMsg>>>)> {
        let track = self.active_track()?.clone();
        let client = self.vk_client.clone()?;
        let in_lib = self.is_current_in_library();
        Some((self.ctrl.hwnd, client, track, in_lib, self.ui_queue.clone()))
    }

    fn sync_user_library_ids_if_all(&mut self, playlist_id: i64, tracks: &[Track]) {
        if playlist_id == -1 {
            self.user_library_ids.clear();
            self.user_library_ids.reserve(tracks.len());
            for t in tracks {
                self.user_library_ids.insert((t.owner_id, t.id));
            }
        }
    }

    fn first_mix_index(&self) -> Option<usize> {
        self.playlists.iter().position(|p| p.is_mix)
    }

    fn sidebar_len(&self) -> usize {
        if self.first_mix_index().is_some() {
            self.playlists.len() + 1
        } else {
            self.playlists.len()
        }
    }

    /// Maps a visual row in `lv_playlists` to either a playlist/mix index or the non-clickable "ДЛЯ ВАС" header.
    fn sidebar_playlist_at(&self, row: usize) -> Option<usize> {
        match self.first_mix_index() {
            Some(mix_pos) => {
                if row < mix_pos {
                    Some(row)
                } else if row == mix_pos {
                    None
                } else {
                    let pidx = row - 1;
                    (pidx < self.playlists.len()).then_some(pidx)
                }
            }
            None => (row < self.playlists.len()).then_some(row),
        }
    }

    fn is_mix_header_row(&self, row: usize) -> bool {
        self.first_mix_index() == Some(row)
    }

    fn sync_playlist_list_count(&self) {
        unsafe {
            SendMessageW(
                self.ctrl.lv_playlists,
                LVM_SETITEMCOUNT,
                Some(WPARAM(self.sidebar_len())),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, false);
        }
    }

    fn queue_real_row(&self, display_row: usize) -> Option<usize> {
        match self.queue_filter_rows {
            Some(ref rows) => rows.get(display_row).copied(),
            None => (display_row < self.queue.display_len()).then_some(display_row),
        }
    }

    fn apply_queue_filter(&mut self) {
        let q = get_text(self.ctrl.edit_queue_search).trim().to_lowercase();
        if q.is_empty() {
            self.queue_filter_rows = None;
        } else {
            let mut rows = Vec::new();
            for r in 0..self.queue.display_len() {
                if let Some((tidx, _)) = self.queue.display_item_at(r) {
                    if let Some(t) = self.all_tracks.get(tidx) {
                        if t.artist.to_lowercase().contains(&q)
                            || t.title.to_lowercase().contains(&q)
                        {
                            rows.push(r);
                        }
                    }
                }
            }
            self.queue_filter_rows = Some(rows);
        }
        self.sync_queue_list_count_only();
    }

    fn sync_queue_list_count_only(&self) {
        let total = self.queue.display_len();
        let shown = self
            .queue_filter_rows
            .as_ref()
            .map_or(total, Vec::len);
        let manual = self.queue.manual_count();
        let qh = i18n::tr(self.cfg.english).queue_hdr;
        let header = if manual == 0 {
            if shown == total {
                format!("{qh} ({total})")
            } else {
                format!("{qh} ({shown}/{total})")
            }
        } else if shown == total {
            format!("{qh} (+{manual} / {total})")
        } else {
            format!("{qh} ({shown}/{total})")
        };
        set_text(self.ctrl.lbl_q_hdr, &header);
        unsafe {
            SendMessageW(
                self.ctrl.lv_queue,
                LVM_SETITEMCOUNT,
                Some(WPARAM(shown)),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn sync_queue_list_count(&mut self) {
        if self.queue_filter_rows.is_some() {
            self.apply_queue_filter();
        } else {
            self.sync_queue_list_count_only();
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
        if self.queue.manual_count() == 1 {
            self.prefetched_for_gen = 0;
        }
    }

    fn remove_from_queue_at(&mut self, display_row: usize) {
        let Some(row) = self.queue_real_row(display_row) else {
            return;
        };
        if let Some(was_next) = self.queue.remove_display_row(row) {
            if was_next {
                self.prefetched_for_gen = 0;
            }
            self.sync_queue_list_count();
        }
    }

    fn play_from_queue_row(&mut self, display_row: usize) {
        let Some(row) = self.queue_real_row(display_row) else {
            return;
        };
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
            self.status_override = Some(if self.cfg.english {
                "Gear → Change Cookie".into()
            } else {
                "Шестерёнка → Сменить Cookie".into()
            });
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
        let uid_hint = self
            .session
            .as_ref()
            .map(|s| s.user_id)
            .unwrap_or(0);
        let owner_hint = if pl.owner_id != 0 { pl.owner_id } else { uid_hint };
        let key = (owner_hint, pl.id);

        let is_mix = pl.is_mix || pl.id == -2;
        if !force_refresh && !is_mix {
            // 1) Instant in-memory zero-copy hit
            if let Some(cached) = self.playlist_cache.get(&key).cloned() {
                self.all_tracks = cached;
                self.queue.clear_for_playlist_change();
                self.status_override = None;
                self.status_clear_ticks = 0;
                self.apply_filter();
                self.queue
                    .rebuild_auto(&self.filtered_indices, self.cfg.shuffle, None);
                self.sync_queue_list_count();
                return;
            }
            // 2) Instant compact binary disk cache hit -> show immediately, then incremental sync in background!
            if owner_hint > 0 {
                if let Some(disk_tracks) = cache::load_tracks(owner_hint, pl.id) {
                    if !disk_tracks.is_empty() {
                        self.sync_user_library_ids_if_all(pl.id, &disk_tracks);
                        let arc: Arc<[Track]> = Arc::from(disk_tracks);
                        self.playlist_cache.insert(key, arc.clone());
                        self.all_tracks = arc.clone();
                        self.queue.clear_for_playlist_change();
                        self.status_override = Some(if self.cfg.english {
                            "Checking...".into()
                        } else {
                            "Проверка новых треков...".into()
                        });
                        // Failsafe auto-clear (~10s) so sync status can NEVER stay stuck on screen
                        self.status_clear_ticks = 40;
                        set_text(
                            self.ctrl.lbl_now_playing,
                            i18n::tr(self.cfg.english).ready_hint,
                        );
                        self.apply_filter();
                        self.queue
                            .rebuild_auto(&self.filtered_indices, self.cfg.shuffle, None);
                        self.sync_queue_list_count();
                        self.try_restore_session();

                        if let Some(client) = self.vk_client.clone() {
                            let hwnd_raw = self.ctrl.hwnd.0 as isize;
                            let q = self.ui_queue.clone();
                            thread::spawn(move || {
                                let res = client.sync_playlist_incremental(&pl, &arc);
                                let uid = client.user_id();
                                let actual_key =
                                    (if pl.owner_id != 0 { pl.owner_id } else { uid }, pl.id);
                                post_ui_msg(
                                    hwnd_raw,
                                    &q,
                                    UiMsg::TracksSynced {
                                        playlist_key: actual_key,
                                        res,
                                        detected_uid: uid,
                                    },
                                );
                            });
                        }
                        return;
                    }
                }
            }
        }

        let Some(client) = self.vk_client.clone() else {
            return;
        };
        if self.is_loading_tracks {
            return;
        }
        self.is_loading_tracks = true;
        self.status_override = Some(if self.cfg.english {
            format!("Loading «{}»...", pl.title)
        } else {
            format!("Загрузка «{}»...", pl.title)
        });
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

    fn sync_vk_search_list_count(&self) {
        let count = self.vk_search_tracks.len();
        set_text(
            self.ctrl.lbl_vk_hdr,
            &if self.vk_search_debounce_ticks > 0 {
                "ИЗ ВСЕГО ВК — поиск...".to_string()
            } else {
                format!("ИЗ ВСЕГО ВК ({count})")
            },
        );
        unsafe {
            SendMessageW(
                self.ctrl.lv_vk_search,
                LVM_SETITEMCOUNT,
                Some(WPARAM(count)),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_vk_search), None, false);
        }
    }

    fn play_external_track(&mut self, track: Track) {
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        self.current_external_track = Some(track.clone());
        self.play_request_id += 1;
        let req_id = self.play_request_id;
        self.active_req_atomic.store(req_id, Ordering::Relaxed);

        INTERACT.with(|s| {
            let mut st = s.get();
            st.seek_ratio = 0.0;
            st.seek_dragging = false;
            s.set(st);
        });
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
            let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_vk_search), None, false);
        }

        let display = track.display_name();
        set_text(self.ctrl.lbl_now_playing, &display);
        self.update_tray_tip(&format!("VK Tiny: {display}"));
        self.set_cover_bitmap(0);
        self.refresh_playing_highlight();

        if let Some(ref cover_url) = track.cover_url {
            let cover_url = cover_url.to_string();
            let ua = client.user_agent().to_string();
            let hwnd_raw = self.ctrl.hwnd.0 as isize;
            let q = self.ui_queue.clone();
            let active_req = self.active_req_atomic.clone();
            thread::spawn(move || {
                if active_req.load(Ordering::Relaxed) != req_id {
                    return;
                }
                if let Some(hbmp) = cover::fetch_and_decode_cover(&cover_url, &ua) {
                    if active_req.load(Ordering::Relaxed) == req_id {
                        post_ui_msg(hwnd_raw, &q, UiMsg::CoverLoaded { request_id: req_id, hbmp });
                    } else {
                        unsafe {
                            let _ = DeleteObject(HBITMAP(hbmp as *mut _).into());
                        }
                    }
                }
            });
        }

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
                    track_idx: usize::MAX,
                    url,
                    cookie_header: client.cookie_header().to_string(),
                    user_agent: client.user_agent().to_string(),
                    duration_sec,
                    request_id: req_id,
                },
            );
        });
    }

    fn apply_filter(&mut self) {
        let query = get_text(self.ctrl.edit_search).trim().to_string();
        let low = query.to_lowercase();
        self.filtered_indices.clear();
        if low.is_empty() {
            self.filtered_indices.extend(0..self.all_tracks.len());
            self.vk_search_tracks.clear();
            self.vk_search_pending_query.clear();
            self.vk_search_debounce_ticks = 0;
            self.vk_search_gen = self.vk_search_gen.wrapping_add(1);
        } else {
            for (idx, t) in self.all_tracks.iter().enumerate() {
                if t.artist.to_lowercase().contains(&low) || t.title.to_lowercase().contains(&low)
                {
                    self.filtered_indices.push(idx);
                }
            }
            self.vk_search_pending_query = query;
            self.vk_search_debounce_ticks = 2; // ~500ms debounce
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
        self.sync_vk_search_list_count();
        // NOTE: Global search MUST NOT modify or filter the playback Queue!
        self.refresh_status_label();
    }

    fn rebuild_filtered_only(&mut self) {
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
        unsafe {
            SendMessageW(
                self.ctrl.listview,
                LVM_SETITEMCOUNT,
                Some(WPARAM(self.filtered_indices.len())),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
        }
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

        self.current_external_track = None;
        self.play_request_id += 1;
        let req_id = self.play_request_id;
        self.active_req_atomic.store(req_id, Ordering::Relaxed);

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
        set_text(self.ctrl.lbl_now_playing, &display);
        self.update_tray_tip(&format!("VK Tiny: {display}"));
        self.set_cover_bitmap(0);
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
        }
        self.sync_queue_list_count();
        self.scroll_queue_to_current();
        self.refresh_playing_highlight();

        // Start fetching the tiny 48x48 cover asynchronously AFTER kicking off playback
        if let Some(ref cover_url) = track.cover_url {
            let cover_url = cover_url.to_string();
            let ua = client.user_agent().to_string();
            let hwnd_raw = self.ctrl.hwnd.0 as isize;
            let q = self.ui_queue.clone();
            let active_req = self.active_req_atomic.clone();
            thread::spawn(move || {
                if active_req.load(Ordering::Relaxed) != req_id {
                    return;
                }
                if let Some(hbmp) = cover::fetch_and_decode_cover(&cover_url, &ua) {
                    if active_req.load(Ordering::Relaxed) == req_id {
                        post_ui_msg(hwnd_raw, &q, UiMsg::CoverLoaded { request_id: req_id, hbmp });
                    } else {
                        unsafe {
                            let _ = DeleteObject(HBITMAP(hbmp as *mut _).into());
                        }
                    }
                }
            });
        }

        // Fast-skip unavailable VK tracks (no action/url hash) in 0 ms!
        if !track.is_playable() {
            self.retried_current_track = true;
            self.handle_track_failure(track_idx, "Трек недоступен в VK");
            return;
        }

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
            // Keep `prefetched_for_gen` marked for this generation so a failing/unplayable
            // next track NEVER causes a 250ms retry/thread storm!
            thread::spawn(move || {
                let _ = client.resolve_track(&next_track);
            });
        }
    }

    /// Dynamically scrolls ONLY the Queue panel so both the currently playing track
    /// and upcoming track(s) stay visible (keeping finished tracks visible right above).
    fn scroll_queue_to_current(&self) {
        if self.queue_filter_rows.is_some() {
            return;
        }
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
            if let Some(cur) = self.queue.current() {
                self.play_track_index(cur);
            } else if let Some(&first) = self.filtered_indices.first() {
                self.play_track_from_user_click(first);
            }
            return;
        }
        let _ = audio.toggle_pause();
        let now_playing = audio.state.is_playing.load(Ordering::Relaxed)
            && !audio.state.is_paused.load(Ordering::Relaxed);
        self.taskbar.update_playing(self.ctrl.hwnd, now_playing);
        self.sync_integrations(now_playing);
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

    fn refresh_status_label(&mut self) {
        let s = i18n::tr(self.cfg.english);
        let ram = current_ram_mb();
        let text = if let Some(ref ov) = self.status_override {
            format!("{ov}  •  {}: {ram:.1} {}", s.ram_word, s.mb_word)
        } else if self.filtered_indices.len() != self.all_tracks.len() {
            format!(
                "{} {}/{}  •  {}: {ram:.1} {}",
                s.shown_word,
                self.filtered_indices.len(),
                self.all_tracks.len(),
                s.ram_word,
                s.mb_word
            )
        } else {
            format!("{}: {ram:.1} {}", s.ram_word, s.mb_word)
        };
        if self.last_status_text != text {
            set_text(self.ctrl.lbl_ram_status, &text);
            self.last_status_text = text;
        }
    }

    fn on_timer_tick(&mut self) {
        if self.vk_search_debounce_ticks > 0 {
            self.vk_search_debounce_ticks -= 1;
            if self.vk_search_debounce_ticks == 0 && !self.vk_search_pending_query.is_empty() {
                let query = self.vk_search_pending_query.clone();
                if let Some(client) = self.vk_client.clone() {
                    self.vk_search_gen = self.vk_search_gen.wrapping_add(1);
                    let gen = self.vk_search_gen;
                    let hwnd_raw = self.ctrl.hwnd.0 as isize;
                    let q = self.ui_queue.clone();
                    set_text(self.ctrl.lbl_vk_hdr, i18n::tr(self.cfg.english).vk_search_busy);
                    thread::spawn(move || {
                        let res = client.search_vk(&query);
                        post_ui_msg(hwnd_raw, &q, UiMsg::VkSearchDone { gen, res });
                    });
                }
            }
        }
        if self.status_clear_ticks > 0 {
            self.status_clear_ticks -= 1;
            if self.status_clear_ticks == 0 && !self.is_loading_tracks {
                self.status_override = None;
                self.refresh_status_label();
            }
        }
        let visible = unsafe {
            IsWindowVisible(self.ctrl.hwnd).as_bool() && !IsIconic(self.ctrl.hwnd).as_bool()
        };
        if visible {
            self.ram_tick_counter = self.ram_tick_counter.wrapping_add(1);
            if self.ram_tick_counter >= 8 {
                self.ram_tick_counter = 0;
                self.refresh_status_label();
            }
        }
        let play_pos = self.audio.as_ref().and_then(|audio| {
            (audio.state.is_playing.load(Ordering::Relaxed)
                && !audio.state.is_paused.load(Ordering::Relaxed))
            .then(|| {
                (
                    audio.state.position_ms.load(Ordering::Relaxed),
                    audio.state.duration_ms.load(Ordering::Relaxed).max(1),
                )
            })
        });
        if let Some((pos_ms, dur_ms)) = play_pos {
            self.maybe_prefetch_next_track();
            if visible && !INTERACT.with(|s| s.get().seek_dragging) {
                let (ps, ds) = ((pos_ms / 1000).min(dur_ms / 1000), dur_ms / 1000);
                let time_txt = format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60);
                if self.last_time_text != time_txt {
                    set_text(self.ctrl.lbl_time, &time_txt);
                    self.last_time_text = time_txt;
                }
                let ratio = (pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0);
                let moved = INTERACT.with(|s| {
                    let mut st = s.get();
                    st.seek_ratio = ratio;
                    let diff = (ratio - st.last_seek_ratio).abs();
                    if diff >= 0.001 {
                        st.last_seek_ratio = ratio;
                        s.set(st);
                        true
                    } else {
                        s.set(st);
                        false
                    }
                });
                if moved {
                    unsafe {
                        let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
                    }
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
                            cache::save_playlists(&pls);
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
                UiMsg::TracksSynced {
                    playlist_key,
                    res,
                    detected_uid,
                } => {
                    self.persist_detected_uid(detected_uid);
                    match res {
                        Ok(sync) => {
                            if sync.changed {
                                cache::save_tracks(playlist_key.0, playlist_key.1, &sync.tracks);
                                let arc: Arc<[Track]> = Arc::from(sync.tracks);
                                self.playlist_cache.insert(playlist_key, arc.clone());

                                let active_key = self.playlists.get(self.active_playlist_idx).map(|p| {
                                    let oid = if p.owner_id != 0 { p.owner_id } else { detected_uid };
                                    (oid, p.id)
                                });
                                if active_key == Some(playlist_key) {
                                    self.sync_user_library_ids_if_all(playlist_key.1, &arc);
                                    let added = sync.added_count;
                                    self.all_tracks = arc;
                                    if added > 0 {
                                        self.queue.shift_indices(added);
                                        self.rebuild_filtered_only();
                                        // Prepend new track indices to upcoming auto queue if not searching
                                        if get_text(self.ctrl.edit_search).trim().is_empty() {
                                            self.queue.prepend_new_auto(added);
                                        }
                                        self.sync_queue_list_count();
                                        self.status_override = Some(if self.cfg.english {
                                            format!("+{added} new tracks")
                                        } else {
                                            format!("+{added} новых треков")
                                        });
                                        self.status_clear_ticks = 12;
                                    } else {
                                        self.status_override = None;
                                        self.status_clear_ticks = 0;
                                    }
                                    self.refresh_status_label();
                                } else {
                                    self.status_override = None;
                                    self.status_clear_ticks = 0;
                                    self.refresh_status_label();
                                }
                            } else {
                                self.status_override = None;
                                self.status_clear_ticks = 0;
                                self.refresh_status_label();
                            }
                        }
                        Err(_) => {
                            // Keep cached tracks silently usable if offline or rate-limited
                            self.status_override = None;
                            self.status_clear_ticks = 0;
                            self.refresh_status_label();
                        }
                    }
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
                            let is_mix = self
                                .playlists
                                .iter()
                                .any(|p| p.owner_id == playlist_key.0 && p.id == playlist_key.1 && (p.is_mix || p.id == -2))
                                || playlist_key.1 == -2;
                            if !is_mix {
                                cache::save_tracks(playlist_key.0, playlist_key.1, &tracks);
                            }
                            self.sync_user_library_ids_if_all(playlist_key.1, &tracks);
                            let arc: Arc<[Track]> = Arc::from(tracks);
                            self.playlist_cache.insert(playlist_key, arc.clone());
                            self.all_tracks = arc;
                            self.queue.clear_for_playlist_change();
                            self.status_override = None;
                            self.status_clear_ticks = 0;
                            if self.queue.current().is_none() {
                                set_text(
                                    self.ctrl.lbl_now_playing,
                                    i18n::tr(self.cfg.english).ready_hint,
                                );
                            }
                            self.apply_filter();
                            self.queue
                                .rebuild_auto(&self.filtered_indices, self.cfg.shuffle, None);
                            self.sync_queue_list_count();
                            self.try_restore_session();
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
                UiMsg::VkSearchDone { gen, res } => {
                    if gen == self.vk_search_gen {
                        if let Ok(list) = res {
                            self.vk_search_tracks = list;
                        } else {
                            self.vk_search_tracks.clear();
                        }
                        self.sync_vk_search_list_count();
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
                            if track_idx == usize::MAX {
                                if let Some(ref t) = self.current_external_track {
                                    set_text(self.ctrl.lbl_now_playing, &t.display_name());
                                }
                            } else if let Some(t) = self.all_tracks.get(track_idx) {
                                set_text(self.ctrl.lbl_now_playing, &t.display_name());
                            }
                            if let Some(ref audio) = self.audio {
                                self.current_generation = audio.play(
                                    stream_url,
                                    cookie_header,
                                    user_agent,
                                    duration_sec,
                                );
                                self.taskbar.update_playing(self.ctrl.hwnd, true);
                                self.sync_integrations(true);
                                unsafe {
                                    let _ =
                                        InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                                }
                            }
                        }
                        Err(err) => {
                            if track_idx == usize::MAX {
                                set_text(
                                    self.ctrl.lbl_now_playing,
                                    &format!("Ошибка воспроизведения: {err}"),
                                );
                            } else {
                                self.handle_track_failure(track_idx, &err);
                            }
                        }
                    }
                }
                UiMsg::CoverLoaded { request_id, hbmp } => {
                    if request_id == self.play_request_id {
                        self.set_cover_bitmap(hbmp);
                    } else if hbmp != 0 {
                        unsafe {
                            let _ = DeleteObject(HBITMAP(hbmp as *mut _).into());
                        }
                    }
                }
                UiMsg::LibraryActionDone {
                    added,
                    orig_key,
                    new_key,
                    res,
                } => match res {
                    Ok(()) => {
                        if added {
                            self.user_library_ids.insert(orig_key);
                            if let Some(nk) = new_key {
                                self.user_library_ids.insert(nk);
                            }
                            self.status_override = Some("✓ Добавлено в Мою музыку".into());
                        } else {
                            self.user_library_ids.remove(&orig_key);
                            self.status_override = Some("✓ Удалено из Моей музыки".into());
                        }
                        self.status_clear_ticks = 12;
                        self.refresh_status_label();
                        unsafe {
                            let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
                        }
                    }
                    Err(e) => {
                        pending_error = Some(e);
                    }
                },
                UiMsg::ExportDone { title, res } => match res {
                    Ok(()) => {
                        self.status_override = Some(if self.cfg.english {
                            format!("Saved: {title}")
                        } else {
                            format!("Сохранено: {title}")
                        });
                        self.status_clear_ticks = 12;
                        self.refresh_status_label();
                    }
                    Err(e) => {
                        self.status_override = None;
                        self.refresh_status_label();
                        show_error(self.ctrl.hwnd, &e);
                    }
                },
                UiMsg::UpdateChecked(res) => match res {
                    Ok(Some((tag, url))) => {
                        let msg = if self.cfg.english {
                            format!("New version available: {tag} (current: v{}).\n\nOpen Releases page?", env!("CARGO_PKG_VERSION"))
                        } else {
                            format!("Доступна новая версия: {tag} (текущая: v{}).\n\nОткрыть страницу релизов?", env!("CARGO_PKG_VERSION"))
                        };
                        let wm = to_wide(&msg);
                        let cap = to_wide("VK Tiny");
                        let ans = unsafe {
                            MessageBoxW(
                                Some(self.ctrl.hwnd),
                                PCWSTR(wm.as_ptr()),
                                PCWSTR(cap.as_ptr()),
                                MB_YESNO | MB_ICONQUESTION,
                            )
                        };
                        if ans == IDYES {
                            let wu = to_wide(&url);
                            unsafe {
                                let _ = ShellExecuteW(
                                    Some(self.ctrl.hwnd),
                                    w!("open"),
                                    PCWSTR(wu.as_ptr()),
                                    None,
                                    None,
                                    SW_SHOW,
                                );
                            }
                        }
                    }
                    Ok(None) => {
                        let msg = if self.cfg.english {
                            format!("You have the latest version (v{}).", env!("CARGO_PKG_VERSION"))
                        } else {
                            format!("Установлена последняя версия (v{}).", env!("CARGO_PKG_VERSION"))
                        };
                        let wm = to_wide(&msg);
                        let cap = to_wide("VK Tiny");
                        unsafe {
                            let _ = MessageBoxW(
                                Some(self.ctrl.hwnd),
                                PCWSTR(wm.as_ptr()),
                                PCWSTR(cap.as_ptr()),
                                MB_OK,
                            );
                        }
                    }
                    Err(e) => show_error(self.ctrl.hwnd, &e),
                },
                UiMsg::Player(ev) => match ev {
                    PlayerEvent::TrackEnded(gen) if gen == self.current_generation => {
                        self.consecutive_errors = 0;
                        self.next_track(true);
                    }
                    PlayerEvent::TrackError(gen, err) if gen == self.current_generation => {
                        if let Some(tidx) = self.queue.current() {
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
            && (self.filtered_indices.len() > 1 || self.queue.has_manual())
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

    fn save_session_position(&mut self) {
        if let Some((oid, tid)) = self.active_track().map(|t| (t.owner_id, t.id)) {
            self.cfg.last_track_owner_id = oid;
            self.cfg.last_track_id = tid;
            self.cfg.last_position_ms = self
                .audio
                .as_ref()
                .map(|a| a.state.position_ms.load(Ordering::Relaxed))
                .unwrap_or(0);
            config::save_config(&self.cfg);
        }
    }

    fn try_restore_session(&mut self) {
        if self.session_restored || self.queue.current().is_some() {
            return;
        }
        let (oid, tid) = (self.cfg.last_track_owner_id, self.cfg.last_track_id);
        if tid == 0 {
            self.session_restored = true;
            return;
        }
        if let Some(idx) = self
            .all_tracks
            .iter()
            .position(|t| t.owner_id == oid && t.id == tid)
        {
            self.session_restored = true;
            self.queue.select_from_list(idx, &self.filtered_indices, self.cfg.shuffle);
            self.sync_queue_list_count();
            self.scroll_queue_to_current();
            if let Some(t) = self.all_tracks.get(idx) {
                set_text(self.ctrl.lbl_now_playing, &t.display_name());
                let dur_ms = (t.duration as u64 * 1000).max(1);
                let pos_ms = self.cfg.last_position_ms.min(dur_ms);
                let (ps, ds) = (pos_ms / 1000, dur_ms / 1000);
                let time_txt = format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60);
                set_text(self.ctrl.lbl_time, &time_txt);
                self.last_time_text = time_txt;
                INTERACT.with(|s| {
                    let mut st = s.get();
                    st.seek_ratio = (pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0);
                    st.last_seek_ratio = st.seek_ratio;
                    s.set(st);
                });
                unsafe {
                    let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
                    let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
                }
            }
        }
    }

    fn sync_integrations(&mut self, playing: bool) {
        let track_opt = self.active_track().cloned();
        let pos_ms = self
            .audio
            .as_ref()
            .map(|a| a.state.position_ms.load(Ordering::Relaxed))
            .unwrap_or(0);

        if self.cfg.discord_rpc && !self.cfg.discord_client_id.trim().is_empty() {
            if let Some(ref t) = track_opt {
                let key = (t.owner_id, t.id, playing);
                if key != self.last_discord_key {
                    self.last_discord_key = key;
                    self.discord.set_track(
                        &self.cfg.discord_client_id,
                        &t.artist,
                        &t.title,
                        t.duration,
                        pos_ms,
                        playing,
                    );
                }
            } else {
                self.last_discord_key = (0, 0, false);
                self.discord.disconnect();
            }
        } else if self.last_discord_key.2 {
            self.last_discord_key = (0, 0, false);
            self.discord.disconnect();
        }
    }

    fn apply_language(&mut self) {
        let s = i18n::tr(self.cfg.english);
        if self.active_track().is_none() {
            set_text(self.ctrl.lbl_now_playing, s.nothing_playing);
        }
        set_text(self.ctrl.lbl_search, s.search_label);
        set_text(self.ctrl.btn_tray, s.tray);
        set_text(self.ctrl.lbl_pl_hdr, s.playlists);
        set_text(self.ctrl.lbl_vk_hdr, s.vk_search_hdr);
        let cue = to_wide(s.queue_cue);
        unsafe {
            SendMessageW(
                self.ctrl.edit_queue_search,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
            for (lv, col, text) in [
                (self.ctrl.listview, 1, s.col_artist),
                (self.ctrl.listview, 2, s.col_title),
                (self.ctrl.listview, 3, s.col_time),
                (self.ctrl.lv_vk_search, 1, s.col_artist),
                (self.ctrl.lv_vk_search, 2, s.col_title),
                (self.ctrl.lv_vk_search, 3, s.col_time),
            ] {
                let mut wt = to_wide(text);
                let col_info = LVCOLUMNW {
                    mask: LVCF_TEXT,
                    pszText: windows::core::PWSTR(wt.as_mut_ptr()),
                    ..Default::default()
                };
                SendMessageW(
                    lv,
                    LVM_SETCOLUMNW_MSG,
                    Some(WPARAM(col)),
                    Some(LPARAM(&col_info as *const _ as isize)),
                );
            }
        }
        self.sync_queue_list_count_only();
        self.refresh_status_label();
    }

    fn show_account_menu(&self) {
        let s = i18n::tr(self.cfg.english);
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let dc_flags = if self.cfg.discord_rpc {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let wa_flags = if self.cfg.use_windows_accent {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let en_flags = if self.cfg.english {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            for (flags, id, label) in [
                (dc_flags, IDM_SET_DISCORD, s.menu_discord),
                (wa_flags, IDM_SET_WIN_ACCENT, s.menu_win_accent),
                (en_flags, IDM_SET_LANG, s.menu_lang),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_RELOGIN, s.menu_relogin),
                (MF_STRING, IDM_TRAY_LOGOUT, s.menu_logout),
                (MF_STRING, IDM_CHECK_UPDATE, s.menu_check_update),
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

    /// Compact right-click menu inside the player window (zero tray clutter).
    fn show_player_context_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let top_flags = if self.cfg.always_on_top {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING | MF_UNCHECKED
            };
            let s = i18n::tr(self.cfg.english);
            let mut items: Vec<(windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS, usize, &str)> = Vec::new();
            if self.active_track().is_some() {
                items.push((MF_STRING, IDM_ACT_SAVE_MP3, s.menu_save_mp3));
                items.push((MF_SEPARATOR, 0, ""));
            }
            items.extend([
                (top_flags, IDM_TRAY_TOPMOST, s.menu_topmost),
                (MF_STRING, IDM_TRAY_MINI, s.menu_mini),
            ]);
            for (flags, id, label) in items {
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

    /// Compact tray icon right-click menu.
    fn show_tray_menu(&self) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let s = i18n::tr(self.cfg.english);
            for (flags, id, label) in [
                (MF_STRING, IDM_TRAY_SHOW, s.menu_show),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_PLAY_PAUSE, s.menu_play_pause),
                (MF_STRING, IDM_TRAY_NEXT, s.menu_next),
                (MF_STRING, IDM_TRAY_PREV, s.menu_prev),
                (MF_SEPARATOR, 0, ""),
                (MF_STRING, IDM_TRAY_EXIT, s.menu_exit),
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

            // Paint sleek dark rounded frames around the vertically centered search EDIT controls
            let (s_rc, q_rc) = INTERACT.with(|s| {
                let st = s.get();
                (st.search_box_rc, st.q_search_box_rc)
            });
            let pen = CreatePen(PS_SOLID, 1, COLORREF(CLR_DIVIDER));
            let brush = THEME.with(|t| t.get().brush_edit);
            let op = SelectObject(hdc, pen.into());
            let ob = SelectObject(hdc, brush.into());
            for box_rc in [s_rc, q_rc] {
                if box_rc.right > box_rc.left && box_rc.bottom > box_rc.top {
                    let _ = RoundRect(
                        hdc,
                        box_rc.left,
                        box_rc.top,
                        box_rc.right,
                        box_rc.bottom,
                        6,
                        6,
                    );
                }
            }
            SelectObject(hdc, op);
            SelectObject(hdc, ob);
            let _ = DeleteObject(pen.into());
            LRESULT(1)
        }
        WM_SIZE => {
            relayout_now();
            LRESULT(0)
        }
        WM_DWMCOLORIZATIONCOLORCHANGED => {
            APP.with(|a| {
                if let Ok(b) = a.try_borrow() {
                    if let Some(app) = b.as_ref() {
                        if app.cfg.use_windows_accent {
                            app.apply_accent_color(theme::windows_accent_color());
                        }
                    }
                }
            });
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
                        app.show_player_context_menu();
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
                || ctl == t.lbl_q_hdr
                || ctl == t.lbl_vk_hdr;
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
                            app.show_tray_menu();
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
                        app.save_session_position();
                        app.discord.disconnect();
                        if let Some(ref audio) = app.audio {
                            audio.stop();
                        }
                        app.remove_tray_icon();
                        app.set_cover_bitmap(0);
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
        _ => {
            let is_tb = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .is_some_and(|b| b.as_ref().is_some_and(|app| msg != 0 && msg == app.taskbar_msg))
            });
            if is_tb {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            let playing = app.audio.as_ref().is_some_and(|e| {
                                e.state.is_playing.load(Ordering::Relaxed)
                                    && !e.state.is_paused.load(Ordering::Relaxed)
                            });
                            app.taskbar.install(hwnd, playing);
                        }
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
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
        x if x == taskbar::THUMB_PREV_ID as usize => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.prev_track();
                }
            }
        }),
        x if x == taskbar::THUMB_PLAY_PAUSE_ID as usize => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.toggle_play_pause();
                }
            }
        }),
        x if x == taskbar::THUMB_NEXT_ID as usize => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.next_track(false);
                }
            }
        }),
        IDM_SET_WIN_ACCENT => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.use_windows_accent = !app.cfg.use_windows_accent;
                    config::save_config(&app.cfg);
                    let acc = if app.cfg.use_windows_accent {
                        theme::windows_accent_color()
                    } else {
                        None
                    };
                    app.apply_accent_color(acc);
                }
            }
        }),
        IDM_SET_DISCORD => {
            let need_hint = APP.with(|a| {
                a.try_borrow_mut().ok().and_then(|mut b| {
                    let app = b.as_mut()?;
                    app.cfg.discord_rpc = !app.cfg.discord_rpc;
                    config::save_config(&app.cfg);
                    if !app.cfg.discord_rpc {
                        app.discord.disconnect();
                        app.last_discord_key = (0, 0, false);
                        return Some(None);
                    }
                    if app.cfg.discord_client_id.trim().is_empty() {
                        return Some(Some(app.cfg.english));
                    }
                    let playing = app.audio.as_ref().is_some_and(|e| {
                        e.state.is_playing.load(Ordering::Relaxed)
                            && !e.state.is_paused.load(Ordering::Relaxed)
                    });
                    app.sync_integrations(playing);
                    Some(None)
                })
            });
            if let Some(Some(en)) = need_hint {
                let msg = if en {
                    "Create an app at discord.com/developers/applications and put its Application ID into \"discord_client_id\" in %LOCALAPPDATA%\\VkMusicLite\\config.json"
                } else {
                    "Создайте приложение на discord.com/developers/applications и укажите его Application ID в поле \"discord_client_id\" в %LOCALAPPDATA%\\VkMusicLite\\config.json"
                };
                show_error(hwnd, msg);
            }
        }
        IDM_ACT_SAVE_MP3 => {
            let prep = APP.with(|a| {
                a.try_borrow().ok().and_then(|b| {
                    let app = b.as_ref()?;
                    Some((
                        app.active_track()?.clone(),
                        app.vk_client.clone()?,
                        app.ui_queue.clone(),
                        app.cfg.english,
                    ))
                })
            });
            if let Some((track, client, q, en)) = prep {
                if let Some(dest) = prompt_save_mp3_dialog(hwnd, &track.display_name()) {
                    let title = track.display_name();
                    let hwnd_raw = hwnd.0 as isize;
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                app.status_override = Some(if en {
                                    "Saving MP3...".into()
                                } else {
                                    "Сохранение MP3...".into()
                                });
                                app.status_clear_ticks = 0;
                                app.refresh_status_label();
                            }
                        }
                    });
                    thread::spawn(move || {
                        let res = client.download_track_to_file(&track, &dest);
                        post_ui_msg(hwnd_raw, &q, UiMsg::ExportDone { title, res });
                    });
                }
            }
        }
        IDM_SET_LANG => {
            // Update state and DROP the `APP` mutable borrow BEFORE `relayout_now()` / `RedrawWindow`,
            // otherwise synchronous WM_PAINT / LVN_GETDISPINFOW hits RefCell re-entrancy and paints blank lists!
            let main_hwnd = APP.with(|a| {
                a.try_borrow_mut().ok().and_then(|mut b| {
                    let app = b.as_mut()?;
                    app.cfg.english = !app.cfg.english;
                    config::save_config(&app.cfg);
                    app.apply_language();
                    Some(app.ctrl.hwnd)
                })
            });
            relayout_now();
            if let Some(h) = main_hwnd {
                let _ = RedrawWindow(
                    Some(h),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        IDM_CHECK_UPDATE => APP.with(|a| {
            if let Ok(b) = a.try_borrow() {
                if let Some(app) = b.as_ref() {
                    let hwnd_raw = app.ctrl.hwnd.0 as isize;
                    let q = app.ui_queue.clone();
                    thread::spawn(move || {
                        let res = vk_api::check_github_update(env!("CARGO_PKG_VERSION"));
                        post_ui_msg(hwnd_raw, &q, UiMsg::UpdateChecked(res));
                    });
                }
            }
        }),
        IDM_TRAY_LOGOUT => {
            config::clear_session();
            cache::clear_all();
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        if let Some(ref audio) = app.audio {
                            audio.stop();
                        }
                        app.session = None;
                        app.vk_client = None;
                        app.playlist_cache.clear();
                        app.user_library_ids.clear();
                        app.set_cover_bitmap(0);
                        app.all_tracks = Arc::from([]);
                        app.filtered_indices.clear();
                        app.queue.clear_all();
                        app.playlists = vec![Playlist {
                            id: -1,
                            owner_id: 0,
                            access_hash: "".into(),
                            title: "Вся музыка".into(),
                            is_mix: false,
                        }];
                        app.active_playlist_idx = 0;
                        app.sync_playlist_list_count();
                        app.apply_filter();
                        set_text(
                            app.ctrl.lbl_now_playing,
                            if app.cfg.english {
                                "Logged out"
                            } else {
                                "Вы вышли из аккаунта"
                            },
                        );
                        let _ = InvalidateRect(Some(app.ctrl.btn_play_pause), None, false);
                        app.status_override = Some(if app.cfg.english {
                            "Gear → Change Cookie".into()
                        } else {
                            "Шестерёнка → Сменить Cookie".into()
                        });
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
        ID_EDIT_SEARCH if notif == EN_CHANGE as usize => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.apply_filter();
                    }
                }
            });
            relayout_now();
        }
        ID_EDIT_QUEUE_SEARCH if notif == EN_CHANGE as usize => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.apply_queue_filter();
                    }
                }
            });
            relayout_now();
        }
        ID_BTN_CLEAR_SEARCH => {
            let edit = APP.with(|a| {
                a.try_borrow().ok().and_then(|b| Some(b.as_ref()?.ctrl.edit_search))
            });
            if let Some(ed) = edit {
                set_text(ed, "");
                let _ = SetFocus(Some(ed));
            }
        }
        ID_BTN_CLEAR_QUEUE_SEARCH => {
            let edit = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| Some(b.as_ref()?.ctrl.edit_queue_search))
            });
            if let Some(ed) = edit {
                set_text(ed, "");
                let _ = SetFocus(Some(ed));
            }
        }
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
                        .rebuild_auto(&app.filtered_indices, app.cfg.shuffle, app.queue.current());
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
        ID_BTN_LIB_ACTION => {
            // Prepare data and DROP `APP` borrow BEFORE calling `MessageBoxW` so `draw_dark_button`
            // never hits a RefCell borrow failure (which flipped the trash icon to '+' on Cancel!).
            let prepared = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref()?.prepare_library_action())
            });
            if let Some((owner_hwnd, client, track, in_lib, q)) = prepared {
                if in_lib {
                    let msg = to_wide(&format!(
                        "Удалить из «Моей музыки»?\n\n{}",
                        track.display_name()
                    ));
                    let cap = to_wide("VK Tiny");
                    let ans = MessageBoxW(
                        Some(owner_hwnd),
                        PCWSTR(msg.as_ptr()),
                        PCWSTR(cap.as_ptr()),
                        MB_YESNO | MB_ICONQUESTION,
                    );
                    if ans == IDYES {
                        let hwnd_raw = owner_hwnd.0 as isize;
                        let orig_key = (track.owner_id, track.id);
                        thread::spawn(move || {
                            let res = client.delete_track(&track);
                            post_ui_msg(
                                hwnd_raw,
                                &q,
                                UiMsg::LibraryActionDone {
                                    added: false,
                                    orig_key,
                                    new_key: None,
                                    res,
                                },
                            );
                        });
                    }
                    let _ = InvalidateRect(
                        Some(GetDlgItem(Some(owner_hwnd), ID_BTN_LIB_ACTION as i32).unwrap_or_default()),
                        None,
                        false,
                    );
                } else {
                    let hwnd_raw = owner_hwnd.0 as isize;
                    let orig_key = (track.owner_id, track.id);
                    thread::spawn(move || {
                        let res = client.add_track(&track);
                        let (new_key, unit_res) = match res {
                            Ok(k) => (Some(k), Ok(())),
                            Err(e) => (None, Err(e)),
                        };
                        post_ui_msg(
                            hwnd_raw,
                            &q,
                            UiMsg::LibraryActionDone {
                                added: true,
                                orig_key,
                                new_key,
                                res: unit_res,
                            },
                        );
                    });
                }
            }
        }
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

/// Subclassed Queue ListView procedure:
/// - Single-click (press & release without moving > 5px) -> plays clicked row immediately
/// - Press & drag up/down -> lifts and reorders upcoming queue tracks live (with edge auto-scroll)
/// - Right-click passes straight through to default proc -> `NM_RCLICK` removes row instantly
/// Silences the Windows ding beep when pressing Enter inside single-line search boxes
/// and fires any pending VK global search immediately.
unsafe extern "system" fn search_edit_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const WM_CHAR: u32 = 0x0102;
    if msg == WM_CHAR && (wparam.0 == 0x0D || wparam.0 == 0x0A) {
        APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    if hwnd == app.ctrl.edit_search && app.vk_search_debounce_ticks > 0 {
                        app.vk_search_debounce_ticks = 1;
                    }
                }
            }
        });
        return LRESULT(0);
    }
    let orig = EDIT_ORIG_PROC.with(|p| p.get());
    CallWindowProcW(orig, hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn queue_lv_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let call_orig = || -> LRESULT {
        let orig = QUEUE_ORIG_PROC.with(|p| p.get());
        CallWindowProcW(orig, hwnd, msg, wparam, lparam)
    };

    let hit_row = |x: i32, y: i32| -> i32 {
        let mut hti = LVHITTESTINFO {
            pt: POINT { x, y },
            ..Default::default()
        };
        SendMessageW(
            hwnd,
            LVM_HITTEST,
            None,
            Some(LPARAM(&mut hti as *mut _ as isize)),
        )
        .0 as i32
    };

    match msg {
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let row = hit_row(x, y);
            if row >= 0 {
                SetCapture(hwnd);
                INTERACT.with(|s| {
                    let mut st = s.get();
                    st.q_press_row = row;
                    st.q_press_y = y;
                    st.q_drag_row = -1;
                    st.q_drag_next_changed = false;
                    s.set(st);
                });
                return LRESULT(0);
            }
            call_orig()
        }
        WM_MOUSEMOVE => {
            let (press_row, press_y, drag_row) = INTERACT.with(|s| {
                let st = s.get();
                (st.q_press_row, st.q_press_y, st.q_drag_row)
            });
            if press_row < 0 {
                return call_orig();
            }

            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut active_drag = drag_row;

            if active_drag < 0 && (y - press_y).abs() > 5 {
                let can_drag = APP.with(|a| {
                    a.try_borrow()
                        .ok()
                        .and_then(|b| {
                            let app = b.as_ref()?;
                            if app.queue_filter_rows.is_some() {
                                return Some(false);
                            }
                            let pr = press_row as usize;
                            Some(
                                pr >= app.queue.upcoming_start_row()
                                    && pr < app.queue.display_len(),
                            )
                        })
                        .unwrap_or(false)
                });
                if can_drag {
                    active_drag = press_row;
                    INTERACT.with(|s| {
                        let mut st = s.get();
                        st.q_drag_row = active_drag;
                        s.set(st);
                    });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }

            if active_drag >= 0 {
                if let Ok(cur) = LoadCursorW(None, IDC_SIZENS) {
                    SetCursor(Some(cur));
                }

                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let clamped_y = y.clamp(rc.top + 4, (rc.bottom - 4).max(rc.top + 4));
                let mut target = hit_row(12, clamped_y);

                let bounds = APP.with(|a| {
                    a.try_borrow()
                        .ok()
                        .and_then(|b| {
                            let app = b.as_ref()?;
                            let start = app.queue.upcoming_start_row();
                            let total = app.queue.display_len();
                            Some((start, total))
                        })
                });

                if let Some((start, total)) = bounds {
                    if total > start {
                        if target < 0 {
                            target = if y <= rc.top + 4 {
                                start as i32
                            } else {
                                (total - 1) as i32
                            };
                        }
                        let target_u = (target as usize).clamp(start, total - 1);
                        if target_u != active_drag as usize {
                            let moved = APP.with(|a| {
                                a.try_borrow_mut().ok().and_then(|mut b| {
                                    b.as_mut()?
                                        .queue
                                        .move_upcoming_row(active_drag as usize, target_u)
                                })
                            });
                            if let Some(next_changed) = moved {
                                INTERACT.with(|s| {
                                    let mut st = s.get();
                                    st.q_drag_row = target_u as i32;
                                    st.q_drag_next_changed |= next_changed;
                                    s.set(st);
                                });
                                // Auto-scroll smoothly when dragging near top or bottom edge
                                if y < rc.top + 18 && target_u > 0 {
                                    SendMessageW(
                                        hwnd,
                                        LVM_ENSUREVISIBLE,
                                        Some(WPARAM(target_u - 1)),
                                        Some(LPARAM(0)),
                                    );
                                } else if y > rc.bottom - 18 && target_u + 1 < total {
                                    SendMessageW(
                                        hwnd,
                                        LVM_ENSUREVISIBLE,
                                        Some(WPARAM(target_u + 1)),
                                        Some(LPARAM(0)),
                                    );
                                }
                                let _ = InvalidateRect(Some(hwnd), None, false);
                            }
                        }
                    }
                }
                return LRESULT(0);
            }

            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (press_row, drag_row, next_changed) = INTERACT.with(|s| {
                let mut st = s.get();
                let res = (st.q_press_row, st.q_drag_row, st.q_drag_next_changed);
                st.q_press_row = -1;
                st.q_drag_row = -1;
                st.q_drag_next_changed = false;
                s.set(st);
                res
            });
            if press_row >= 0 {
                let _ = ReleaseCapture();
                if drag_row >= 0 {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if next_changed {
                                    app.prefetched_for_gen = 0;
                                }
                                app.sync_queue_list_count();
                            }
                        }
                    });
                    let _ = InvalidateRect(Some(hwnd), None, false);
                } else {
                    // Single click without drag -> play immediately!
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                app.play_from_queue_row(press_row as usize);
                            }
                        }
                    });
                }
                return LRESULT(0);
            }
            call_orig()
        }
        WM_CAPTURECHANGED => {
            let was = INTERACT.with(|s| {
                let mut st = s.get();
                let d = st.q_drag_row >= 0 || st.q_press_row >= 0;
                st.q_press_row = -1;
                st.q_drag_row = -1;
                st.q_drag_next_changed = false;
                s.set(st);
                d
            });
            if was {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            call_orig()
        }
        _ => call_orig(),
    }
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
                            let app = b.as_ref()?;
                            if app.is_mix_header_row(row) {
                                return Some(i18n::tr(app.cfg.english).for_you.to_string());
                            }
                            let pidx = app.sidebar_playlist_at(row)?;
                            let pl = app.playlists.get(pidx)?;
                            let prefix = if pl.id == -1 {
                                "♪ "
                            } else if pl.is_mix || pl.id == -2 {
                                "✦ "
                            } else {
                                "≡ "
                            };
                            let title = if pl.id == -1 {
                                i18n::tr(app.cfg.english).all_music
                            } else {
                                pl.title.as_ref()
                            };
                            Some(format!("{prefix}{title}"))
                        })
                    });
                    if let Some(t) = txt {
                        set_disp_text(di, &t);
                    }
                }
                LRESULT(0)
            }
            NM_CLICK | LVN_ITEMACTIVATE => {
                let row_opt = if hdr.code == NM_CLICK {
                    let nia = &*(lparam.0 as *const NMITEMACTIVATE);
                    (nia.iItem >= 0).then_some(nia.iItem as usize)
                } else {
                    let sel = SendMessageW(
                        hdr.hwndFrom,
                        LVM_GETNEXTITEM,
                        Some(WPARAM(usize::MAX)),
                        Some(LPARAM(LVNI_SELECTED as isize)),
                    )
                    .0;
                    (sel >= 0).then_some(sel as usize)
                };
                if let Some(row) = row_opt {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if let Some(pidx) = app.sidebar_playlist_at(row) {
                                    app.select_playlist(pidx);
                                }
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
                    let _ = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let (is_hdr, is_active, is_mix) = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| {
                                let app = b.as_ref()?;
                                if app.is_mix_header_row(row) {
                                    return Some((true, false, false));
                                }
                                let pidx = app.sidebar_playlist_at(row)?;
                                let mix = app.playlists.get(pidx).is_some_and(|p| p.is_mix || p.id == -2);
                                Some((false, app.active_playlist_idx == pidx, mix))
                            })
                            .unwrap_or((false, false, false))
                    });
                    let (bk, fg) = if is_hdr {
                        (CLR_PANEL, CLR_MUTED)
                    } else if is_active {
                        let pal = THEME.with(|t| t.get().palette);
                        (pal.accent_row, pal.accent_txt)
                    } else if is_mix {
                        (CLR_PANEL, CLR_MANUAL_Q_TXT)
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
                            let is_cur = app.queue.current() == Some(tidx);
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
            NM_CLICK | LVN_ITEMACTIVATE => {
                let row_opt = if hdr.code == NM_CLICK {
                    let nia = &*(lparam.0 as *const NMITEMACTIVATE);
                    (nia.iItem >= 0).then_some(nia.iItem as usize)
                } else {
                    let sel = SendMessageW(
                        hdr.hwndFrom,
                        LVM_GETNEXTITEM,
                        Some(WPARAM(usize::MAX)),
                        Some(LPARAM(LVNI_SELECTED as isize)),
                    )
                    .0;
                    (sel >= 0).then_some(sel as usize)
                };
                if let Some(row) = row_opt {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if let Some(&tidx) = app.filtered_indices.get(row) {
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
                    let _ = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let is_cur = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| {
                                let app = b.as_ref()?;
                                Some(app.queue.current() == Some(*app.filtered_indices.get(row)?))
                            })
                            .unwrap_or(false)
                    });
                    let pal = THEME.with(|t| t.get().palette);
                    let (bk, fg) = if is_cur {
                        (pal.accent_row, pal.accent_txt)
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
                            let real_row = app.queue_real_row(row)?;
                            let (tidx, kind) = app.queue.display_item_at(real_row)?;
                            let t = app.all_tracks.get(tidx)?;
                            Some(match kind {
                                QueueItemKind::Current => {
                                    let is_paused = app
                                        .audio
                                        .as_ref()
                                        .is_some_and(|e| e.state.is_paused.load(Ordering::Relaxed));
                                    let sym = if is_paused { "||" } else { "▶" };
                                    format!("{}. {sym} {} — {}", real_row + 1, t.artist, t.title)
                                }
                                QueueItemKind::Manual => {
                                    format!("{}. + {} — {}", real_row + 1, t.artist, t.title)
                                }
                                QueueItemKind::Played | QueueItemKind::Auto => {
                                    format!("{}. {} — {}", real_row + 1, t.artist, t.title)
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
            LVN_ITEMACTIVATE => {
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
                    let _ = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let drag_row = INTERACT.with(|s| s.get().q_drag_row);
                    let kind = APP.with(|a| {
                        a.try_borrow().ok().and_then(|b| {
                            let app = b.as_ref()?;
                            let real_row = app.queue_real_row(row)?;
                            Some(app.queue.display_item_at(real_row)?.1)
                        })
                    });
                    let pal = THEME.with(|t| t.get().palette);
                    let (bk, fg) = if drag_row >= 0 && drag_row as usize == row {
                        (pal.btn_active, CLR_TEXT)
                    } else {
                        match kind {
                            Some(QueueItemKind::Current) => (pal.accent_row, pal.accent_txt),
                            Some(QueueItemKind::Played) => (CLR_PANEL, CLR_MUTED),
                            Some(QueueItemKind::Manual) => (CLR_PANEL, CLR_MANUAL_Q_TXT),
                            Some(QueueItemKind::Auto) | None => (CLR_PANEL, CLR_TEXT),
                        }
                    };
                    cd.clrTextBk = COLORREF(bk);
                    cd.clrText = COLORREF(fg);
                    return LRESULT(CDRF_NEWFONT as isize);
                }
                LRESULT(0)
            }
            _ => LRESULT(0),
        },

        ID_LV_VK_SEARCH => match hdr.code {
            LVN_GETDISPINFOW => {
                let di = &mut *(lparam.0 as *mut NMLVDISPINFOW);
                if (di.item.mask & LVIF_TEXT).0 != 0 {
                    let row = di.item.iItem as usize;
                    let col = di.item.iSubItem;
                    let txt = APP.with(|a| {
                        a.try_borrow().ok().and_then(|b| {
                            let app = b.as_ref()?;
                            let t = app.vk_search_tracks.get(row)?;
                            let is_cur = app
                                .current_external_track
                                .as_ref()
                                .is_some_and(|e| e.owner_id == t.owner_id && e.id == t.id);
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
            NM_CLICK | LVN_ITEMACTIVATE => {
                let row_opt = if hdr.code == NM_CLICK {
                    let nia = &*(lparam.0 as *const NMITEMACTIVATE);
                    (nia.iItem >= 0).then_some(nia.iItem as usize)
                } else {
                    let sel = SendMessageW(
                        hdr.hwndFrom,
                        LVM_GETNEXTITEM,
                        Some(WPARAM(usize::MAX)),
                        Some(LPARAM(LVNI_SELECTED as isize)),
                    )
                    .0;
                    (sel >= 0).then_some(sel as usize)
                };
                if let Some(row) = row_opt {
                    APP.with(|a| {
                        if let Ok(mut b) = a.try_borrow_mut() {
                            if let Some(app) = b.as_mut() {
                                if let Some(track) = app.vk_search_tracks.get(row).cloned() {
                                    app.play_external_track(track);
                                }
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
                    let _ = (cd.nmcd.uItemState.0 & CDIS_SELECTED.0) != 0;
                    cd.nmcd.uItemState.0 &= !(CDIS_SELECTED.0 | CDIS_FOCUS.0);
                    let is_cur = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| {
                                let app = b.as_ref()?;
                                let t = app.vk_search_tracks.get(row)?;
                                let ext = app.current_external_track.as_ref()?;
                                Some(ext.owner_id == t.owner_id && ext.id == t.id)
                            })
                            .unwrap_or(false)
                    });
                    let pal = THEME.with(|t| t.get().palette);
                    let (bk, fg) = if is_cur {
                        (pal.accent_row, pal.accent_txt)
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
    let cap = to_wide("VK Tiny");
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR(wt.as_ptr()),
            PCWSTR(cap.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn prompt_save_mp3_dialog(owner: HWND, suggested_name: &str) -> Option<std::path::PathBuf> {
    let clean: String = suggested_name
        .chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .take(120)
        .collect();
    let mut buf = vec![0u16; 512];
    let init = to_wide(&format!("{clean}.mp3"));
    let copy_len = init.len().min(buf.len() - 1);
    buf[..copy_len].copy_from_slice(&init[..copy_len]);

    let filter = to_wide("MP3 Audio (*.mp3)\0*.mp3\0All Files (*.*)\0*.*\0");
    let def_ext = to_wide("mp3");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: windows::core::PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    unsafe {
        if GetSaveFileNameW(&mut ofn).as_bool() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            return Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..end])));
        }
    }
    None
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
