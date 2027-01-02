//! Main Win32 application controller, event loop, tray, hotkeys, and F12 cookie dialog.

mod aa_icons;
mod audio_watch;
mod eq_dialog;
mod i18n;
mod layout;
mod lyrics_view;
mod qr_dialog;
mod smtc;
mod taskbar;
mod theme;
mod thumbs;

use crate::audio::{AudioEngine, PlayerEvent};
use crate::cache;
use crate::config::{self, AppConfig, SessionData};
use crate::cover;
use crate::discord_rpc::DiscordRpc;
use crate::listenbrainz::{self, ListenBrainzClient};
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
    AccentPalette, RowPill, CLR_BG, CLR_BTN_BG, CLR_BTN_BORDER, CLR_EDIT_BG, CLR_HDR_BG,
    CLR_MANUAL_Q_TXT, CLR_MUTED, CLR_PANEL, CLR_TEXT,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC,
    InvalidateRect, RedrawWindow, ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    SetWindowRgn, CLEARTYPE_QUALITY, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CALCRECT, DT_LEFT,
    DT_NOPREFIX, DT_WORDBREAK, FF_SWISS, FONT_CLIP_PRECISION, FW_BOLD, FW_NORMAL, HBITMAP, HBRUSH,
    HDC, HFONT, OPAQUE, OUT_DEFAULT_PRECIS, RDW_ALLCHILDREN, RDW_ERASE, RDW_INVALIDATE,
    RDW_UPDATENOW,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, SetWindowTheme, CDDS_ITEMPREPAINT, CDDS_PREPAINT, CDRF_NOTIFYITEMDRAW,
    DRAWITEMSTRUCT, ICC_BAR_CLASSES,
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
    GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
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
    AppendMenuW, BringWindowToTop, CallWindowProcW, CheckMenuItem, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW,
    GetClientRect, GetCursorPos, GetDlgItem, GetMessageW, GetSystemMenu, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsDialogMessageW, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, KillTimer, LoadCursorW, LoadIconW, MessageBoxW,
    ModifyMenuW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SendMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, UnregisterClassW, BS_OWNERDRAW,
    BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, EN_CHANGE, ES_AUTOHSCROLL, ES_MULTILINE,
    GWLP_WNDPROC, HICON, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_SIZENS,
    IDC_SIZEWE, IDYES, MB_ICONQUESTION, MB_OK, MB_YESNO, MF_BYCOMMAND, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MINMAXINFO, MSG, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_TOPALIGN, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORSTATIC, WM_DESTROY, WM_DRAWITEM, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVE, WM_NOTIFY, WM_QUIT,
    WM_RBUTTONUP, WM_SETFONT, WM_SIZE, WM_SYSCOMMAND, WM_TIMER, WNDCLASSW, WNDPROC, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    WS_VSCROLL,
};

const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;

// Custom messages
const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;
const WM_APP_RELAYOUT: u32 = WM_APP + 3;
const WM_APP_SCROLL_QUEUE: u32 = WM_APP + 4;
const WM_APP_AUDIO_CHANGED: u32 = WM_APP + 5;
const WM_APP_REPAINT_LISTS: u32 = WM_APP + 6;
const WM_APP_LB_VALIDATED: u32 = WM_APP + 7;
const WM_APP_SHOW_INSTANCE: u32 = WM_APP + 8;
const WM_APP_LYRICS_SYNC: u32 = WM_APP + 9;
const TIMER_UI_TICK: usize = 1;
const TIMER_WAKE_RETRY: usize = 2;

#[inline]
fn time_width_bucket(len: usize) -> u8 {
    if len > 13 {
        2
    } else if len > 11 {
        1
    } else {
        0
    }
}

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
pub(super) const ID_BTN_EQ: usize = 128;
pub(super) const ID_BTN_MY_MUSIC: usize = 129;
pub(super) const ID_BTN_LYRICS: usize = 130;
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
pub(super) const IDM_COL_NUM: usize = 216;
pub(super) const IDM_COL_TIME: usize = 217;
const IDM_SET_MARQUEE: usize = 218;
const IDM_SET_REMEMBER_SIZE: usize = 219;
const IDM_SET_VK_BROADCAST: usize = 220;
const IDM_SET_TWO_LINE_LISTS: usize = 221;
const IDM_SET_LIST_COVERS: usize = 222;
const IDM_SET_ALL_COVERS_RAM: usize = 223;
const IDM_ACT_SHUFFLE_ALL: usize = 224;
const IDM_ACT_HIDE_TO_TRAY: usize = 225;
const IDM_SET_LISTENBRAINZ: usize = 229;
const IDM_SET_LISTENBRAINZ_TOKEN: usize = 230;
const LVM_SETIMAGELIST_VAL: u32 = 0x1003;
const LVM_GETTOPINDEX_VAL: u32 = 0x1027;
const LVSIL_SMALL_VAL: usize = 1;
const ONE_LINE_ROW_H: i32 = 23;
const TWO_LINE_ROW_H: i32 = 44;
const PLAYLIST_ROW_H: i32 = 28;

#[link(name = "comctl32")]
extern "system" {
    fn ImageList_Create(cx: i32, cy: i32, flags: u32, c_initial: i32, c_grow: i32) -> isize;
    fn ImageList_Destroy(himl: isize) -> i32;
}
const IDM_SYS_TOPMOST: usize = 0x1010;
const CDRF_SKIPDEFAULT_VAL: isize = 0x0000_0004;
const CDDS_POSTPAINT_VAL: u32 = 0x0000_0002;
const CDRF_NOTIFYPOSTPAINT_VAL: isize = 0x0000_0010;
const IDM_SYS_MINI: usize = 0x1020;

// Cookie dialog IDs
const ID_DLG_COOKIE_EDIT: usize = 301;
const ID_DLG_COOKIE_OK: usize = 302;
const ID_DLG_COOKIE_CANCEL: usize = 303;
const ID_DLG_OPEN_VK: usize = 304;

// ListenBrainz token dialog IDs
const ID_DLG_LB_EDIT: usize = 311;
const ID_DLG_LB_OK: usize = 312;
const ID_DLG_LB_REMOVE: usize = 313;
const ID_DLG_LB_CANCEL: usize = 314;
const ID_DLG_LB_OPEN: usize = 315;

// Global media hotkey IDs
const HK_PLAY_PAUSE: i32 = 1;
const HK_NEXT: i32 = 2;
const HK_PREV: i32 = 3;
const HK_STOP: i32 = 4;

const SS_RIGHT_U32: u32 = 0x0002;
const SS_NOPREFIX_U32: u32 = 0x0080;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarRow {
    Playlist(usize),
    PlaylistsHeader,
    ForYouHeader,
}

/// RAII guard for an `HBITMAP` sent across threads so it can NEVER leak even if dropped undrained.
struct OwnedBitmap(isize);

impl OwnedBitmap {
    fn into_raw(mut self) -> isize {
        let raw = self.0;
        self.0 = 0;
        raw
    }
}

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ = DeleteObject(HBITMAP(self.0 as *mut _).into());
            }
            self.0 = 0;
        }
    }
}

/// Modal dialogs deferred out of `drain_ui_queue()` so `APP` borrow is ALWAYS dropped before `MessageBoxW`.
enum DeferredDialog {
    Error(String),
    UpdateAvailable { tag: String, url: String, english: bool },
    UpdateUpToDate { english: bool },
}

#[derive(Clone, Copy, Default)]
pub(super) struct ThemeHandles {
    pub brush_bg: HBRUSH,
    pub brush_hdr: HBRUSH,
    pub brush_edit: HBRUSH,
    pub font_normal: HFONT,
    pub font_bold: HFONT,
    pub lbl_now_playing: HWND,
    pub lbl_ram_status: HWND,
    pub lbl_time: HWND,
    pub lbl_q_hdr: HWND,
    pub lbl_vk_hdr: HWND,
    pub slider_seek: HWND,
    pub slider_vol: HWND,
    pub splitter_left: HWND,
    pub splitter_right: HWND,
    pub lv_playlists: HWND,
    pub lv_tracks: HWND,
    pub lv_vk_search: HWND,
    pub lv_queue: HWND,
    pub hdr_tracks: HWND,
    pub cover_bmp: isize,
    pub cover_bmp_px: u32,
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
    pub col_num_auto: bool,
    pub hdr_drag_div: i32,
    pub hdr_drag_start_x: i32,
    pub hdr_drag_start_w: i32,
    pub q_press_row: i32,
    pub q_press_y: i32,
    pub q_drag_row: i32,
    pub q_drag_next_changed: bool,
    pub search_box_rc: RECT,
    pub q_search_box_rc: RECT,
    pub q_hdr_div_rc: RECT,
    pub player_div_rc: RECT,
    pub last_seek_ratio: f64,
    pub lv_rgn_sizes: [(i32, i32); 4],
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
    pub btn_my_music: HWND,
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
    pub btn_eq: HWND,
    pub btn_lyrics: HWND,
    pub lyrics_panel: HWND,
    pub slider_vol: HWND,
}

enum UiMsg {
    PlaylistsLoaded(Result<Vec<Playlist>, String>, i64),
    TracksLoaded {
        load_gen: u64,
        playlist_key: (i64, i64),
        res: Result<Vec<Track>, String>,
        detected_uid: i64,
    },
    TracksSynced {
        playlist_key: (i64, i64),
        res: Result<SyncResult, String>,
        detected_uid: i64,
    },
    TrackProgress(u64, usize),
    UrlResolved {
        track_idx: usize,
        track_key: (i64, i64),
        display_name: String,
        url: Result<String, String>,
        cookie_header: String,
        user_agent: String,
        duration_sec: u32,
        request_id: u64,
    },
    CoverLoaded {
        request_id: u64,
        key: (i64, i64),
        content_hash: u64,
        bmp: OwnedBitmap,
        player_bgra: Box<[u8]>,
        player_px: u32,
        list_bgra: Option<Box<[u8]>>,
        list_px: u32,
    },
    ThumbLoaded {
        key: (i64, i64),
        content_hash: u64,
        px: u32,
        bgra: Option<Box<[u8]>>,
    },
    ThumbsBatchLoaded {
        items: Vec<((i64, i64), u64, u32, Option<Box<[u8]>>)>,
    },
    CoverCacheProgress {
        done: usize,
        total: usize,
        finished: bool,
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
    UpdateChecked(Result<Option<(String, String)>, String>, bool),
    ListenBrainzStatus(Result<&'static str, String>),
    Player(PlayerEvent),
}

pub(super) struct AppState {
    ctrl: Controls,
    tray_icon: HICON,
    tray_added: bool,
    pub cfg: AppConfig,
    session: Option<SessionData>,
    vk_client: Option<Arc<VkClient>>,
    pub audio: Option<AudioEngine>,
    active_audio_device_id: String,
    active_audio_device_name: String,
    playlists: Vec<Playlist>,
    sidebar_rows: Vec<SidebarRow>,
    active_playlist_idx: usize,
    playlist_load_gen: u64,
    pending_autoplay_gen: Option<u64>,
    last_playlist_sync: HashMap<(i64, i64), std::time::Instant>,
    /// Single zero-copy slot for "All music" so returning from Mixes/Playlists is instant
    /// while NEVER retaining 5-15 visited playlists in RAM forever!
    cached_all_music: Option<((i64, i64), Arc<[Track]>)>,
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
    audio_track_key: Option<(i64, i64)>,
    play_request_id: u64,
    active_req_atomic: Arc<AtomicU64>,
    audio_watcher: audio_watch::AudioDeviceWatcher,
    prefetched_for_gen: u64,
    retried_current_track: bool,
    consecutive_errors: u32,
    is_loading_tracks: bool,
    status_override: Option<String>,
    status_clear_ticks: u8,
    last_time_text: String,
    last_status_text: String,
    ram_tick_counter: u8,
    timer_interval_ms: u32,
    ram_est_cache: Cell<(u64, usize, f64)>,
    tracks_ver: u64,
    taskbar: taskbar::TaskbarControls,
    smtc: smtc::SmtcController,
    taskbar_msg: u32,
    taskbar_created_msg: u32,
    discord: DiscordRpc,
    listenbrainz: ListenBrainzClient,
    lb_has_token: bool,
    last_lb_now_key: (i64, i64, u64),
    lb_play_gen: u64,
    lb_played_ms: u64,
    lb_last_tick: Option<std::time::Instant>,
    lb_scrobbled_gen: u64,
    session_restored: bool,
    pending_resume_ms: Option<u64>,
    last_discord_key: (i64, i64, bool),
    last_broadcast_key: (i64, i64, bool),
    stats_started_gen: u64,
    stats_reported_gen: u64,
    one_line_himl: isize,
    two_line_himl: isize,
    playlist_himl: isize,
    last_tray_show: Option<std::time::Instant>,
    thumb_sched: thumbs::ThumbScheduler,
    last_thumb_sig: u64,
    pub lyrics_open: bool,
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
}

thread_local! {
    pub(super) static THEME: Cell<ThemeHandles> = Cell::new(ThemeHandles::default());
    pub(super) static INTERACT: Cell<InteractiveState> = Cell::new(InteractiveState {
        hdr_drag_div: -1,
        q_press_row: -1,
        q_drag_row: -1,
        col_widths: [38, 180, 260, 54],
        col_num_auto: true,
        ..Default::default()
    });
    static QUEUE_ORIG_PROC: Cell<WNDPROC> = const { Cell::new(None) };
    static TRACK_LV_ORIG_PROC: Cell<WNDPROC> = const { Cell::new(None) };
    static EDIT_ORIG_PROC: Cell<WNDPROC> = const { Cell::new(None) };
    static VSCROLL_DRAG: Cell<Option<VScrollDrag>> = const { Cell::new(None) };
    pub(super) static APP: RefCell<Option<Box<AppState>>> = const { RefCell::new(None) };
    static COOKIE_DLG_RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
    static LB_DLG_RESULT: RefCell<LbDlgOutcome> = const { RefCell::new(LbDlgOutcome::Cancel) };
    static LB_DLG_EN: Cell<bool> = const { Cell::new(false) };
    static LB_DLG_GEN: Cell<u64> = const { Cell::new(0) };
    static LB_DLG_VAL_SLOT: RefCell<Option<Arc<Mutex<Option<Result<(String, String), String>>>>>> =
        const { RefCell::new(None) };
    static REPAINT_DEFERRED: Cell<bool> = const { Cell::new(false) };
    static CURRENT_DPI: Cell<u32> = const { Cell::new(96) };
}

const WM_DPICHANGED: u32 = 0x02E0;
const SM_CXVSCROLL: i32 = 2;

#[link(name = "user32")]
extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn GetSystemMetricsForDpi(n_index: i32, dpi: u32) -> i32;
    fn AdjustWindowRectExForDpi(
        lp_rect: *mut RECT,
        dw_style: u32,
        b_menu: i32,
        dw_ex_style: u32,
        dpi: u32,
    ) -> i32;
}

pub(super) fn current_dpi() -> u32 {
    CURRENT_DPI.with(|d| d.get()).max(96)
}

pub(super) fn set_current_dpi(dpi: u32) {
    if dpi >= 72 {
        CURRENT_DPI.with(|d| d.set(dpi.clamp(96, 384)));
    }
}

pub(super) fn vscroll_w(dpi: u32) -> i32 {
    let w = unsafe { GetSystemMetricsForDpi(SM_CXVSCROLL, dpi.max(96)) };
    if w > 0 { w } else { 17 }
}

#[inline]
pub(super) fn dpi_scale(px: i32, dpi: u32) -> i32 {
    let d = dpi.max(96) as i32;
    if px < 0 {
        -((-px * d + 48) / 96)
    } else {
        (px * d + 48) / 96
    }
}

pub(super) unsafe fn apply_dark_titlebar(hwnd: HWND) {
    let dark: i32 = 1;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const i32 as _,
        std::mem::size_of::<i32>() as u32,
    );
    let cap_color: u32 = CLR_BG;
    let _ = DwmSetWindowAttribute(
        hwnd,
        windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(35 /* DWMWA_CAPTION_COLOR */),
        &cap_color as *const u32 as _,
        std::mem::size_of::<u32>() as u32,
    );
}

const PLAYLIST_SYNC_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(180);

#[derive(Clone, Copy)]
struct VScrollDrag {
    hwnd: isize,
    grab_offset_y: i32,
    track_top: i32,
    travel: i32,
    max_pos: i32,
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
    let out = APP.with(|a| {
        a.try_borrow().ok().and_then(|b| {
            let app = b.as_ref()?;
            let search_active = !get_text(app.ctrl.edit_search).trim().is_empty();
            Some((
                app.ctrl.hwnd,
                layout::compute(&app.ctrl, &app.cfg, search_active, app.lyrics_open),
            ))
        })
    });
    if let Some((main_hwnd, p)) = out {
        layout::apply(&p);
        lyrics_view::sync_mode(main_hwnd, p.wide_mode, p.lyrics_open);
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

/// Zero-allocation Unicode case-insensitive substring matcher (`needle_lower` is already lowercase).
/// Eliminates ~64,000 `String::to_lowercase()` heap allocations per search across 3,200 tracks!
fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let hb = haystack.as_bytes();
        let nb = needle_lower.as_bytes();
        return nb.len() <= hb.len()
            && hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    let Some(first_n) = needle_lower.chars().next() else {
        return true;
    };
    for (byte_idx, hc) in haystack.char_indices() {
        let matches_first = hc.to_lowercase().next() == Some(first_n);
        if !matches_first {
            continue;
        }
        let mut h_iter = haystack[byte_idx..].chars().flat_map(char::to_lowercase);
        let mut n_iter = needle_lower.chars();
        let mut ok = true;
        for nc in &mut n_iter {
            if h_iter.next() != Some(nc) {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// Formats `u32` / `usize` into a stack buffer with 0 heap allocations.
#[inline]
fn fmt_usize_buf(mut n: usize, buf: &mut [u8; 20]) -> &str {
    if n == 0 {
        buf[19] = b'0';
        return std::str::from_utf8(&buf[19..]).unwrap_or("0");
    }
    let mut i = 20;
    while n > 0 && i > 0 {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    std::str::from_utf8(&buf[i..]).unwrap_or("")
}

#[inline]
fn fmt_dur_buf(sec: u32, buf: &mut [u8; 16]) -> &str {
    let m = sec / 60;
    let s = sec % 60;
    let mut mb = [0u8; 20];
    let ms = fmt_usize_buf(m as usize, &mut mb).as_bytes();
    let len = ms.len().min(12);
    buf[..len].copy_from_slice(&ms[..len]);
    buf[len] = b':';
    buf[len + 1] = b'0' + (s / 10) as u8;
    buf[len + 2] = b'0' + (s % 10) as u8;
    std::str::from_utf8(&buf[..len + 3]).unwrap_or("0:00")
}

fn trim_working_set() {
    unsafe {
        let _ = K32EmptyWorkingSet(GetCurrentProcess());
    }
}

fn open_in_default_browser(url: &str) {
    let ok_scheme = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"));
    if !ok_scheme || url.bytes().any(|b| b == b'\\' || b <= 0x20 || b == 0x7F) {
        return;
    }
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

pub(super) fn clamp_dialog_pos(owner: HWND, dlg_w: i32, dlg_h: i32) -> (i32, i32) {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    unsafe {
        let mut orc = RECT::default();
        if GetWindowRect(owner, &mut orc).is_err() {
            return (CW_USEDEFAULT, CW_USEDEFAULT);
        }
        let mut x = orc.left + (orc.right - orc.left - dlg_w) / 2;
        let mut y = orc.top + (orc.bottom - orc.top - dlg_h) / 2;
        let hmon = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let wr = mi.rcWork;
            x = x.clamp(wr.left, (wr.right - dlg_w).max(wr.left));
            y = y.clamp(wr.top, (wr.bottom - dlg_h).max(wr.top));
        }
        (x, y)
    }
}

pub fn run_main_player() {
    // Single-instance guard: if VK Tiny is already running, restore/focus its window and exit.
    struct InstanceMutex(windows::Win32::Foundation::HANDLE);
    impl Drop for InstanceMutex {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
    let _instance_mutex = unsafe {
        match windows::Win32::System::Threading::CreateMutexW(
            None,
            false,
            w!("Local\\VkTiny_SingleInstance_Mutex"),
        ) {
            Ok(h) => {
                let already = windows::Win32::Foundation::GetLastError()
                    == windows::Win32::Foundation::ERROR_ALREADY_EXISTS;
                if already {
                    let _ = windows::Win32::Foundation::CloseHandle(h);
                    if let Ok(existing) = FindWindowW(w!("VkMusicLiteMainWindow"), None) {
                        if !existing.is_invalid() {
                            let mut pid: u32 = 0;
                            let _ = GetWindowThreadProcessId(existing, Some(&mut pid));
                            if pid != 0 {
                                let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
                            }
                            let _ = PostMessageW(
                                Some(existing),
                                WM_APP_SHOW_INSTANCE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    return;
                }
                Some(InstanceMutex(h))
            }
            Err(_) => None,
        }
    };

    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
    }

    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let (tray_icon, tray_icon_owned) = match unsafe { LoadIconW(Some(hinst), PCWSTR(1 as *const u16)) } {
        Ok(h) => (h, false),
        Err(_) => (theme::create_app_icon(), true),
    };
    let brush_bg = unsafe { CreateSolidBrush(COLORREF(CLR_BG)) };
    let brush_hdr = unsafe { CreateSolidBrush(COLORREF(CLR_HDR_BG)) };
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
        RegisterClassW(&WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(theme::marquee_wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush_bg,
            lpszClassName: w!("VkMusicLiteMarquee"),
            ..Default::default()
        });
    }

    let mut cfg = config::load_config();
    let (init_w, init_h) = if cfg.remember_window_size {
        (
            cfg.window_width.clamp(240, 4096),
            cfg.window_height.clamp(108, 2160),
        )
    } else {
        (1060, 620)
    };

    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            class_name,
            w!("VK Tiny"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            init_w,
            init_h,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("Failed to create main window")
    };

    unsafe {
        apply_dark_titlebar(hwnd);
        let cloak: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(13 /* DWMWA_CLOAK */),
            &cloak as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
    }

    let init_dpi = unsafe { GetDpiForWindow(hwnd) };
    set_current_dpi(init_dpi);

    let font_normal = create_ui_font(dpi_scale(-14, init_dpi), FW_NORMAL.0 as i32);
    let font_bold = create_ui_font(dpi_scale(-15, init_dpi), FW_BOLD.0 as i32);

    let session = config::load_session();
    let vk_client = session
        .as_ref()
        .filter(|s| s.is_valid())
        .map(|s| Arc::new(VkClient::new(s)));

    let ctrl = create_controls(hwnd, hinst, font_normal, font_bold);
    let init_pal = theme::accent_from_color(if cfg.use_windows_accent {
        theme::windows_accent_color()
    } else {
        None
    });
    unsafe {
        theme::init_gdi_cache(init_pal);
        theme::set_marquee_enabled(cfg.marquee_title);
        theme::set_english(cfg.english);
    }
    let _ = thread::Builder::new()
        .name("vk-cov-gc".into())
        .spawn(cache::clear_legacy_covers);

    THEME.with(|t| {
        t.set(ThemeHandles {
            brush_bg,
            brush_hdr,
            brush_edit,
            font_normal,
            font_bold,
            lbl_now_playing: ctrl.lbl_now_playing,
            lbl_ram_status: ctrl.lbl_ram_status,
            lbl_time: ctrl.lbl_time,
            lbl_q_hdr: ctrl.lbl_q_hdr,
            lbl_vk_hdr: ctrl.lbl_vk_hdr,
            slider_seek: ctrl.slider_seek,
            slider_vol: ctrl.slider_vol,
            splitter_left: ctrl.splitter_left,
            splitter_right: ctrl.splitter_right,
            lv_playlists: ctrl.lv_playlists,
            lv_tracks: ctrl.listview,
            lv_vk_search: ctrl.lv_vk_search,
            lv_queue: ctrl.lv_queue,
            hdr_tracks: ctrl.hdr_tracks,
            cover_bmp: 0,
            cover_bmp_px: 0,
            palette: init_pal,
            main_hwnd: hwnd,
        });
    });

    INTERACT.with(|s| {
        s.set(InteractiveState {
            vol_ratio: cfg.volume.clamp(0.0, 1.0) as f64,
            col_widths: [cfg.col_num_w, cfg.col_artist_w, 240, cfg.col_time_w],
            col_num_auto: cfg.two_line_lists || cfg.col_num_custom <= 0,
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

        // Subclass main & VK search ListViews so dragging the scrollbar thumb sideways never snaps back.
        let prev_lv = SetWindowLongPtrW(
            ctrl.listview,
            GWLP_WNDPROC,
            track_lv_proc as *const () as isize,
        );
        SetWindowLongPtrW(
            ctrl.lv_vk_search,
            GWLP_WNDPROC,
            track_lv_proc as *const () as isize,
        );
        let prev_lv_proc: WNDPROC = if prev_lv != 0 {
            Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(prev_lv))
        } else {
            None
        };
        TRACK_LV_ORIG_PROC.with(|p| p.set(prev_lv_proc));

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
    let mut startup_audio_err: Option<String> = None;
    let audio = match AudioEngine::new(
        cfg.volume,
        Arc::new(move |ev| post_ui_msg(hwnd_raw, &q_audio, UiMsg::Player(ev))),
    ) {
        Ok(eng) => Some(eng),
        Err(err) => {
            let prefix = i18n::tr(cfg.english).audio_dev_err;
            startup_audio_err = Some(format!("{prefix}: {err}"));
            None
        }
    };
    let (active_audio_device_id, active_audio_device_name) = audio
        .as_ref()
        .map(|eng| {
            let (id, name) = eng.current_device_info();
            let prof = cfg.eq.handle_physical_device_change(&id);
            eng.set_eq_profile(&prof);
            (id, name)
        })
        .unwrap_or_default();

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
                title: i18n::tr(cfg.english).all_music.into(),
                is_mix: false,
                cover_url: None,
            }]
        });

    let mut lb_has_token = config::has_listenbrainz_token();
    let mut listenbrainz = ListenBrainzClient::new();
    let q_lb = ui_queue.clone();
    listenbrainz.set_status_callback(Arc::new(move |res| {
        post_ui_msg(hwnd_raw, &q_lb, UiMsg::ListenBrainzStatus(res));
    }));
    let mut cfg = cfg;
    if cfg.listenbrainz {
        if let Some(tok) = config::load_listenbrainz_token() {
            listenbrainz.set_token(Some(tok));
            lb_has_token = listenbrainz.has_token();
        }
        if !lb_has_token {
            cfg.listenbrainz = false;
        }
    }

    let init_en = cfg.english;
    lyrics_view::init_config(cfg.lyrics_source, cfg.english);
    let mut state = Box::new(AppState {
        ctrl,
        tray_icon,
        tray_added: false,
        cfg,
        session,
        vk_client,
        audio,
        active_audio_device_id,
        active_audio_device_name,
        playlists: initial_playlists,
        sidebar_rows: Vec::new(),
        active_playlist_idx: 0,
        playlist_load_gen: 0,
        pending_autoplay_gen: None,
        last_playlist_sync: HashMap::new(),
        cached_all_music: None,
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
        audio_track_key: None,
        play_request_id: 0,
        active_req_atomic: Arc::new(AtomicU64::new(0)),
        audio_watcher: audio_watch::AudioDeviceWatcher::new(),
        prefetched_for_gen: 0,
        retried_current_track: false,
        consecutive_errors: 0,
        is_loading_tracks: false,
        status_override: None,
        status_clear_ticks: 0,
        last_time_text: String::new(),
        last_status_text: String::new(),
        ram_tick_counter: 0,
        timer_interval_ms: 0,
        ram_est_cache: Cell::new((0, 0, 0.0)),
        tracks_ver: 0,
        taskbar: taskbar::TaskbarControls::new(),
        smtc: smtc::SmtcController::new(),
        taskbar_msg: unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) },
        taskbar_created_msg: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
        discord: DiscordRpc::new(),
        listenbrainz,
        lb_has_token,
        last_lb_now_key: (0, 0, 0),
        lb_play_gen: 0,
        lb_played_ms: 0,
        lb_last_tick: None,
        lb_scrobbled_gen: 0,
        session_restored: false,
        pending_resume_ms: None,
        last_discord_key: (0, 0, false),
        last_broadcast_key: (0, 0, false),
        stats_started_gen: 0,
        stats_reported_gen: 0,
        one_line_himl: 0,
        two_line_himl: 0,
        playlist_himl: 0,
        last_tray_show: None,
        thumb_sched: thumbs::ThumbScheduler::new(),
        last_thumb_sig: 0,
        lyrics_open: false,
        ui_queue,
    });

    state.init_system_menu();
    state.apply_always_on_top();
    state.apply_language();
    state.apply_list_view_mode();
    state.sync_playlist_list_count();
    state.sync_queue_list_count();
    state.add_tray_icon("VK Tiny");
    state.taskbar.install(hwnd, false, init_en);
    state.smtc.install(hwnd, IDM_TRAY_NEXT, IDM_TRAY_PREV);
    state.audio_watcher.install(hwnd, WM_APP_AUDIO_CHANGED);

    unsafe {
        for (id, vk) in [
            (HK_PLAY_PAUSE, VK_MEDIA_PLAY_PAUSE.0 as u32),
            (HK_NEXT, VK_MEDIA_NEXT_TRACK.0 as u32),
            (HK_PREV, VK_MEDIA_PREV_TRACK.0 as u32),
            (HK_STOP, VK_MEDIA_STOP.0 as u32),
        ] {
            let _ = RegisterHotKey(Some(hwnd), id, HOT_KEY_MODIFIERS(0), vk);
        }
    }
    state.sync_timer();

    let has_session = state.session.as_ref().is_some_and(|s| s.is_valid());
    APP.with(|a| *a.borrow_mut() = Some(state));

    relayout_now();
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
        );
        let cloak: i32 = 0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(13 /* DWMWA_CLOAK */),
            &cloak as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
    }
    if let Some(err_msg) = startup_audio_err {
        show_error(hwnd, &err_msg);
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

    // Quiet background update check at startup (prompts ONLY if a newer release exists)
    {
        let hwnd_raw = hwnd.0 as isize;
        let q = APP.with(|a| a.borrow().as_ref().map(|s| s.ui_queue.clone()));
        if let Some(q) = q {
            thread::spawn(move || {
                let res = vk_api::check_github_update(env!("CARGO_PKG_VERSION"));
                if matches!(res, Ok(Some(_))) {
                    post_ui_msg(hwnd_raw, &q, UiMsg::UpdateChecked(res, true));
                }
            });
        }
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Release AppState (and ITaskbarList3) BEFORE tearing down COM, window classes, and GDI handles!
    eq_dialog::destroy();
    lyrics_view::destroy();
    APP.with(|a| *a.borrow_mut() = None);
    unsafe {
        eq_dialog::unregister_class(hinst);
        lyrics_view::unregister_class(hinst);
        for cls in [
            class_name,
            w!("VkMusicLiteSlider"),
            w!("VkMusicLiteSplitter"),
            w!("VkMusicLiteHeader"),
            w!("VkMusicLiteCover"),
            w!("VkMusicLiteMarquee"),
        ] {
            let _ = UnregisterClassW(cls, Some(hinst));
        }
        theme::destroy_gdi_cache();
        let (fn_cur, fb_cur) = THEME.with(|t| {
            let g = t.get();
            (g.font_normal, g.font_bold)
        });
        if !fn_cur.is_invalid() {
            let _ = DeleteObject(fn_cur.into());
        }
        if !fb_cur.is_invalid() {
            let _ = DeleteObject(fb_cur.into());
        }
        let _ = DeleteObject(brush_bg.into());
        let _ = DeleteObject(brush_hdr.into());
        let _ = DeleteObject(brush_edit.into());
        if tray_icon_owned && !tray_icon.is_invalid() {
            let _ = DestroyIcon(tray_icon);
        }
        if com_ok {
            CoUninitialize();
        }
    }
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
            | 0x0040 /* LVS_SHAREIMAGELISTS */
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

        let btn_my_music = make(w!("BUTTON"), "", btn_style, ID_BTN_MY_MUSIC, false);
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
        let cover_rgn = CreateRoundRectRgn(0, 0, 49, 49, 10, 10);
        if SetWindowRgn(cover_ctrl, Some(cover_rgn), false) == 0 {
            let _ = DeleteObject(cover_rgn.into());
        }
        let lbl_now_playing = make(
            w!("VkMusicLiteMarquee"),
            "Ничего не играет",
            0,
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
        let btn_eq = make(w!("BUTTON"), "", btn_style, ID_BTN_EQ, false);
        let btn_lyrics = make(w!("BUTTON"), "", btn_style, ID_BTN_LYRICS, false);
        let lyrics_panel = lyrics_view::create_inline_panel(parent, hinst);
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
            btn_my_music,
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
            btn_eq,
            btn_lyrics,
            lyrics_panel,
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
        let s = i18n::tr(self.cfg.english);
        unsafe {
            let sys = GetSystemMenu(self.ctrl.hwnd, false);
            if !sys.is_invalid() {
                let top_txt = to_wide(s.menu_topmost);
                let mini_txt = to_wide(s.menu_mini);
                let _ = AppendMenuW(sys, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(sys, MF_STRING, IDM_SYS_TOPMOST, PCWSTR(top_txt.as_ptr()));
                let _ = AppendMenuW(sys, MF_STRING, IDM_SYS_MINI, PCWSTR(mini_txt.as_ptr()));
            }
        }
    }

    fn update_system_menu_labels(&self) {
        let s = i18n::tr(self.cfg.english);
        unsafe {
            let sys = GetSystemMenu(self.ctrl.hwnd, false);
            if !sys.is_invalid() {
                let top_flag = MF_BYCOMMAND
                    | MF_STRING
                    | if self.cfg.always_on_top {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                let top_txt = to_wide(s.menu_topmost);
                let mini_txt = to_wide(s.menu_mini);
                let _ = ModifyMenuW(
                    sys,
                    IDM_SYS_TOPMOST as u32,
                    top_flag,
                    IDM_SYS_TOPMOST,
                    PCWSTR(top_txt.as_ptr()),
                );
                let _ = ModifyMenuW(
                    sys,
                    IDM_SYS_MINI as u32,
                    MF_BYCOMMAND | MF_STRING,
                    IDM_SYS_MINI,
                    PCWSTR(mini_txt.as_ptr()),
                );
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
                i18n::tr(self.cfg.english).title_topmost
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
        unsafe {
            if IsIconic(self.ctrl.hwnd).as_bool() || windows::Win32::UI::WindowsAndMessaging::IsZoomed(self.ctrl.hwnd).as_bool() {
                let _ = ShowWindow(self.ctrl.hwnd, SW_RESTORE);
            }
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.ctrl.hwnd, &mut rc);
        }
        let dpi = current_dpi();
        let (nw, nh) = if (rc.bottom - rc.top) < dpi_scale(220, dpi) {
            (dpi_scale(1060, dpi), dpi_scale(620, dpi))
        } else {
            (dpi_scale(320, dpi), dpi_scale(146, dpi))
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

    pub(super) fn set_lyrics_open(&mut self, open: bool) {
        if self.lyrics_open == open {
            return;
        }
        self.lyrics_open = open;
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_lyrics), None, false);
            let _ = PostMessageW(Some(self.ctrl.hwnd), WM_APP_RELAYOUT, WPARAM(0), LPARAM(0));
        }
    }

    pub(super) fn toggle_lyrics(&mut self) {
        self.set_lyrics_open(!self.lyrics_open);
    }

    fn post_lyrics_sync(&self, track_changed: bool) {
        unsafe {
            let _ = PostMessageW(
                Some(self.ctrl.hwnd),
                WM_APP_LYRICS_SYNC,
                WPARAM(usize::from(track_changed)),
                LPARAM(0),
            );
        }
    }

    fn apply_accent_color(&self, accent: Option<u32>) {
        let pal = theme::accent_from_color(accent);
        THEME.with(|th| {
            let mut t = th.get();
            t.palette = pal;
            th.set(t);
        });
        unsafe {
            theme::update_gdi_accent(pal);
            for h in [
                self.ctrl.slider_seek,
                self.ctrl.slider_vol,
                self.ctrl.btn_shuffle_all,
                self.ctrl.btn_play_pause,
                self.ctrl.btn_shuffle,
                self.ctrl.btn_repeat,
                self.ctrl.btn_eq,
                self.ctrl.btn_lyrics,
                self.ctrl.btn_my_music,
                self.ctrl.lv_playlists,
                self.ctrl.listview,
                self.ctrl.lv_vk_search,
                self.ctrl.lv_queue,
            ] {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        eq_dialog::notify_changed();
        lyrics_view::notify_theme_or_lang(self.cfg.english);
    }

    fn on_audio_device_switched(&mut self, new_id: String, new_name: String) {
        let had_saved = self.cfg.eq.device_profiles.contains_key(&new_id);
        self.active_audio_device_id = new_id.clone();
        self.active_audio_device_name = new_name.clone();
        let prof = self.cfg.eq.handle_physical_device_change(&new_id);
        let active = prof.is_effect_active();
        if let Some(ref audio) = self.audio {
            audio.set_eq_profile(&prof);
        }
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_eq), None, false);
        }
        eq_dialog::notify_changed();
        if had_saved || active {
            self.status_override = Some(format!("EQ: {new_name}"));
            self.status_clear_ticks = 10;
            self.refresh_status_label();
        }
    }

    fn set_cover_bitmap(&self, new_hbmp: isize, px: u32) {
        let old = THEME.with(|th| {
            let mut t = th.get();
            let prev = t.cover_bmp;
            t.cover_bmp = new_hbmp;
            t.cover_bmp_px = if new_hbmp != 0 { px } else { 0 };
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

    fn rebuild_sidebar_rows(&mut self) {
        self.sidebar_rows.clear();
        self.sidebar_rows.reserve(self.playlists.len() + 2);
        let mut pl_hdr_added = false;
        let mut mix_hdr_added = false;
        for (i, p) in self.playlists.iter().enumerate() {
            if p.id == -1 {
                continue;
            } else if p.is_mix || p.id == -2 {
                if !mix_hdr_added {
                    self.sidebar_rows.push(SidebarRow::ForYouHeader);
                    mix_hdr_added = true;
                }
                self.sidebar_rows.push(SidebarRow::Playlist(i));
            } else {
                if !pl_hdr_added {
                    self.sidebar_rows.push(SidebarRow::PlaylistsHeader);
                    pl_hdr_added = true;
                }
                self.sidebar_rows.push(SidebarRow::Playlist(i));
            }
        }
    }

    #[inline]
    fn sidebar_playlist_at(&self, row: usize) -> Option<usize> {
        match self.sidebar_rows.get(row).copied()? {
            SidebarRow::Playlist(i) => Some(i),
            SidebarRow::PlaylistsHeader | SidebarRow::ForYouHeader => None,
        }
    }

    #[inline]
    fn sidebar_header_at(&self, row: usize) -> Option<SidebarRow> {
        match self.sidebar_rows.get(row).copied()? {
            SidebarRow::Playlist(_) => None,
            h => Some(h),
        }
    }

    fn sync_playlist_list_count(&mut self) {
        self.rebuild_sidebar_rows();
        unsafe {
            SendMessageW(
                self.ctrl.lv_playlists,
                LVM_SETITEMCOUNT,
                Some(WPARAM(self.sidebar_rows.len())),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.btn_my_music), None, false);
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
                        if contains_ignore_case(&t.artist, &q)
                            || contains_ignore_case(&t.title, &q)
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
        let prefix = i18n::tr(self.cfg.english).added_to_queue;
        self.status_override = Some(format!("{prefix}: {label}"));
        self.status_clear_ticks = 10;
        self.refresh_status_label();
        self.sync_timer();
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

    fn hide_to_tray(&mut self) {
        unsafe {
            let _ = ShowWindow(self.ctrl.hwnd, SW_HIDE);
            theme::sync_marquee_timer(self.ctrl.lbl_now_playing);
        }
        self.sync_timer();
        trim_working_set();
    }

    fn show_from_tray(&mut self) {
        self.last_tray_show = Some(std::time::Instant::now());
        unsafe {
            let hwnd = self.ctrl.hwnd;
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            theme::sync_marquee_timer(self.ctrl.lbl_now_playing);
        }
        self.sync_timer();
    }

    /// Runs `TIMER_UI_TICK` at 250ms only during active playback/search/toast,
    /// 500ms when lazily browsing covers, 2s only if audio device is lost,
    /// and stops it completely (0 wakeups/sec!) when idle, paused in tray, or minimized.
    fn stop_playback(&mut self) {
        self.play_request_id = self.play_request_id.wrapping_add(1);
        self.active_req_atomic
            .store(self.play_request_id, Ordering::Relaxed);
        self.pending_resume_ms = None;
        self.audio_track_key = None;
        self.last_time_text.clear();
        set_text(self.ctrl.lbl_time, "0:00 / 0:00");
        INTERACT.with(|s| {
            let mut st = s.get();
            st.seek_ratio = 0.0;
            st.last_seek_ratio = -1.0;
            s.set(st);
        });
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.slider_seek), None, false);
        }
        if let Some(ref audio) = self.audio {
            audio.stop();
        }
        self.taskbar
            .update_playing(self.ctrl.hwnd, false, self.cfg.english);
        self.sync_integrations(false);
        self.refresh_playing_highlight();
        self.post_lyrics_sync(true);
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
        }
    }

    fn sync_timer(&mut self) {
        let playing_flag = self.audio.as_ref().is_some_and(|a| {
            a.state.is_playing.load(Ordering::Relaxed)
                && !a.state.is_paused.load(Ordering::Relaxed)
        });
        let lost_now = self
            .audio
            .as_ref()
            .is_some_and(|a| a.state.device_lost.load(Ordering::Relaxed));
        let visible = unsafe {
            IsWindowVisible(self.ctrl.hwnd).as_bool() && !IsIconic(self.ctrl.hwnd).as_bool()
        };
        let want_ms: u32 = if playing_flag
            || self.vk_search_debounce_ticks > 0
            || self.status_clear_ticks > 0
        {
            250
        } else if visible
            && self.cfg.two_line_lists
            && self.cfg.show_list_covers
            && !self.cfg.all_covers_in_ram
        {
            500
        } else if lost_now {
            2000
        } else {
            0
        };
        if want_ms == self.timer_interval_ms {
            return;
        }
        self.timer_interval_ms = want_ms;
        unsafe {
            if want_ms == 0 {
                let _ = KillTimer(Some(self.ctrl.hwnd), TIMER_UI_TICK);
            } else {
                SetTimer(Some(self.ctrl.hwnd), TIMER_UI_TICK, want_ms, None);
            }
        }
    }

    fn start_load_all(&mut self, force_refresh: bool) {
        let Some(client) = self.vk_client.clone() else {
            self.status_override = Some(if self.cfg.english {
                "Gear → Sign in / QR".into()
            } else {
                "Шестерёнка → Войти / QR-код".into()
            });
            self.status_clear_ticks = 0;
            self.refresh_status_label();
            return;
        };
        if force_refresh {
            self.cached_all_music = None;
        }
        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let c_pl = client.clone();
        thread::spawn(move || {
            let res = c_pl.load_playlists();
            if let Ok(ref pls) = res {
                if !pls.is_empty() {
                    cache::save_playlists(pls);
                    cache::prune_playlist_covers(pls);
                }
            }
            let uid = c_pl.user_id();
            post_ui_msg(hwnd_raw, &q, UiMsg::PlaylistsLoaded(res, uid));
        });
        self.start_load_active_playlist(force_refresh);
    }

    fn play_active_playlist_start(&mut self) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if self.cfg.shuffle {
            if let Some(idx) = self.queue.shuffle_all_start(&self.filtered_indices) {
                self.sync_queue_list_count();
                self.play_track_index(idx);
            }
        } else if let Some(&first) = self.filtered_indices.first() {
            self.play_track_from_user_click(first);
        }
    }

    fn select_playlist(&mut self, idx: usize, auto_play: bool) {
        if idx >= self.playlists.len() {
            return;
        }
        if auto_play && idx == self.active_playlist_idx {
            if self.is_loading_tracks {
                self.pending_autoplay_gen = Some(self.playlist_load_gen);
            } else if !self.filtered_indices.is_empty() {
                self.pending_autoplay_gen = None;
                self.play_active_playlist_start();
            } else {
                self.start_load_active_playlist(false);
                if self.is_loading_tracks {
                    self.pending_autoplay_gen = Some(self.playlist_load_gen);
                } else {
                    self.play_active_playlist_start();
                }
            }
            return;
        }
        self.active_playlist_idx = idx;
        self.pending_autoplay_gen = None;
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_my_music), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, false);
        }
        self.start_load_active_playlist(false);
        if auto_play {
            if self.is_loading_tracks {
                self.pending_autoplay_gen = Some(self.playlist_load_gen);
            } else {
                self.play_active_playlist_start();
            }
        }
    }

    fn stash_playing_track_if_needed(&mut self) {
        if self.current_external_track.is_none() {
            if let Some(ak) = self.audio_track_key {
                if let Some(t) = self.all_tracks.iter().find(|t| (t.owner_id, t.id) == ak).cloned() {
                    self.current_external_track = Some(t);
                }
            }
        }
    }

    fn start_load_active_playlist(&mut self, force_refresh: bool) {
        let Some(pl) = self.playlists.get(self.active_playlist_idx).cloned() else {
            return;
        };
        self.playlist_load_gen = self.playlist_load_gen.wrapping_add(1);
        let load_gen = self.playlist_load_gen;

        let uid_hint = self.session.as_ref().map(|s| s.user_id).unwrap_or(0);
        let owner_hint = if pl.owner_id != 0 { pl.owner_id } else { uid_hint };
        let key = (owner_hint, pl.id);

        let is_mix = pl.is_mix || pl.id == -2;
        if !force_refresh && !is_mix {
            // 1) Instant zero-copy hit for "All music"
            if let Some(cached) = self
                .cached_all_music
                .as_ref()
                .filter(|(ck, _)| *ck == key)
                .map(|(_, c)| c.clone())
            {
                self.stash_playing_track_if_needed();
                self.all_tracks = cached;
                self.tracks_ver = self.tracks_ver.wrapping_add(1);
                self.queue.clear_all();
                self.is_loading_tracks = false;
                self.status_override = None;
                self.status_clear_ticks = 0;
                self.apply_filter();
                self.queue
                    .rebuild_auto(&self.filtered_indices, self.cfg.shuffle, None);
                self.sync_queue_list_count();
                self.last_thumb_sig = 0;
                self.prune_ram_thumbs_for_current_playlist();
                self.schedule_visible_thumbs(true);
                self.maybe_start_ram_preload();
                unsafe {
                    let _ = EnableWindow(self.ctrl.btn_refresh, true);
                }
                return;
            }
            // 2) Instant compact binary disk cache hit (~1-2 ms) -> show immediately, then incremental sync in background!
            if owner_hint > 0 {
                if let Some(disk_tracks) = cache::load_tracks(owner_hint, pl.id) {
                    if !disk_tracks.is_empty() {
                        self.stash_playing_track_if_needed();
                        self.sync_user_library_ids_if_all(pl.id, &disk_tracks);
                        let arc: Arc<[Track]> = Arc::from(disk_tracks);
                        if pl.id == -1 {
                            self.cached_all_music = Some((key, arc.clone()));
                        }
                        self.all_tracks = arc.clone();
                        self.tracks_ver = self.tracks_ver.wrapping_add(1);
                        self.queue.clear_all();
                        self.is_loading_tracks = false;
                        unsafe {
                            let _ = EnableWindow(self.ctrl.btn_refresh, true);
                        }
                        let recently_synced = self
                            .last_playlist_sync
                            .get(&key)
                            .is_some_and(|t| t.elapsed() < PLAYLIST_SYNC_COOLDOWN);
                        self.status_override = if recently_synced {
                            None
                        } else {
                            Some(i18n::tr(self.cfg.english).sync_checking.into())
                        };
                        self.status_clear_ticks = if recently_synced { 0 } else { 40 };
                        self.sync_timer();
                        let is_playing_audio = self
                            .audio
                            .as_ref()
                            .is_some_and(|a| a.state.is_playing.load(Ordering::Relaxed));
                        if self.active_track().is_none() && !is_playing_audio {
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
                        self.last_thumb_sig = 0;
                        self.prune_ram_thumbs_for_current_playlist();
                        self.schedule_visible_thumbs(true);
                        self.maybe_start_cover_precache();
                        self.maybe_start_ram_preload();

                        if !recently_synced {
                            if let Some(client) = self.vk_client.clone() {
                                self.last_playlist_sync
                                    .insert(key, std::time::Instant::now());
                                let hwnd_raw = self.ctrl.hwnd.0 as isize;
                                let q = self.ui_queue.clone();
                                thread::spawn(move || {
                                    let res = client.sync_playlist_incremental(&pl, &arc);
                                    let uid = client.user_id();
                                    let actual_key = (
                                        if pl.owner_id != 0 { pl.owner_id } else { uid },
                                        pl.id,
                                    );
                                    if let Ok(ref sync) = res {
                                        if sync.changed {
                                            cache::save_tracks(
                                                actual_key.0,
                                                actual_key.1,
                                                &sync.tracks,
                                            );
                                            cache::prune_unused_covers();
                                        }
                                    }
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
                        }
                        return;
                    }
                }
            }
        }

        let Some(client) = self.vk_client.clone() else {
            return;
        };
        let display_title = if pl.id == -1 {
            i18n::tr(self.cfg.english).all_music
        } else {
            pl.title.as_ref()
        };
        self.is_loading_tracks = true;
        self.status_override = Some(format!(
            "{} «{}»...",
            i18n::tr(self.cfg.english).loading_playlist,
            display_title
        ));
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
                post_ui_msg(hwnd_raw, &q_prog, UiMsg::TrackProgress(load_gen, count));
            });
            let uid = client.user_id();
            let actual_key = (if pl.owner_id != 0 { pl.owner_id } else { uid }, pl.id);
            if !is_mix {
                if let Ok(ref tracks) = res {
                    cache::save_tracks(actual_key.0, actual_key.1, tracks);
                }
            }
            post_ui_msg(
                hwnd_raw,
                &q,
                UiMsg::TracksLoaded {
                    load_gen,
                    playlist_key: actual_key,
                    res,
                    detected_uid: uid,
                },
            );
        });
    }

    fn sync_vk_search_list_count(&self) {
        let s = i18n::tr(self.cfg.english);
        let count = self.vk_search_tracks.len();
        set_text(
            self.ctrl.lbl_vk_hdr,
            &if self.vk_search_debounce_ticks > 0 {
                s.vk_search_busy.to_string()
            } else {
                format!("{} ({count})", s.vk_search_hdr)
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

    fn set_time_label(&mut self, time_txt: String) {
        if self.last_time_text == time_txt {
            return;
        }
        let prev_b = time_width_bucket(self.last_time_text.len());
        let new_b = time_width_bucket(time_txt.len());
        set_text(self.ctrl.lbl_time, &time_txt);
        self.last_time_text = time_txt;
        if prev_b != new_b {
            unsafe {
                let _ = PostMessageW(Some(self.ctrl.hwnd), WM_APP_RELAYOUT, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn play_external_track(&mut self, track: Track) {
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        self.pending_resume_ms = None;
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
        }

        let display = track.display_name();
        set_text(self.ctrl.lbl_now_playing, &display);
        self.set_time_label(format!("0:00 / {}:{:02}", track.duration / 60, track.duration % 60));
        self.update_tray_tip(&format!("VK Tiny: {display}"));
        self.set_cover_bitmap(0, 0);
        self.refresh_playing_highlight();
        self.post_lyrics_sync(true);

        if let Some(ref cover_url) = track.cover_url {
            self.spawn_shared_player_cover_fetch(
                (track.owner_id, track.id),
                cover_url.to_string(),
                client.user_agent().to_string(),
                req_id,
                self.user_library_ids.contains(&(track.owner_id, track.id)),
            );
        }

        if let Some(cached_url) = client.get_cached_url(track.owner_id, track.id) {
            if let Some(ref audio) = self.audio {
                self.current_generation = audio.play(
                    cached_url,
                    client.cookie_header().to_string(),
                    client.user_agent().to_string(),
                    track.duration,
                );
                self.audio_track_key = Some((track.owner_id, track.id));
                self.sync_timer();
                self.taskbar
                    .update_playing(self.ctrl.hwnd, true, self.cfg.english);
                self.sync_integrations(true);
                self.post_lyrics_sync(false);
                unsafe {
                    let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                }
            }
            return;
        }

        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let duration_sec = track.duration;
        let track_key = (track.owner_id, track.id);
        let display_name = track.display_name();
        thread::spawn(move || {
            let url = client.resolve_track(&track);
            post_ui_msg(
                hwnd_raw,
                &q,
                UiMsg::UrlResolved {
                    track_idx: usize::MAX,
                    track_key,
                    display_name,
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
            self.vk_search_tracks = Vec::new();
            self.vk_search_pending_query.clear();
            self.vk_search_debounce_ticks = 0;
            self.vk_search_gen = self.vk_search_gen.wrapping_add(1);
        } else {
            for (idx, t) in self.all_tracks.iter().enumerate() {
                if contains_ignore_case(&t.artist, &low) || contains_ignore_case(&t.title, &low) {
                    self.filtered_indices.push(idx);
                }
            }
            self.vk_search_pending_query = query;
            self.vk_search_debounce_ticks = 2; // ~500ms debounce
            self.sync_timer();
        }
        self.queue.retain_in_bounds(self.all_tracks.len());

        let len = self.filtered_indices.len();
        unsafe {
            let prev_len = SendMessageW(self.ctrl.listview, 0x1004 /* LVM_GETITEMCOUNT */, None, None).0.max(0) as usize;
            let bucket = |n: usize| n >= 1000;
            SendMessageW(
                self.ctrl.listview,
                LVM_SETITEMCOUNT,
                Some(WPARAM(len)),
                Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
            );
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
            if bucket(prev_len) != bucket(len) {
                let _ = PostMessageW(Some(self.ctrl.hwnd), WM_APP_RELAYOUT, WPARAM(0), LPARAM(0));
            }
        }
        self.sync_vk_search_list_count();
        self.refresh_status_label();
    }

    fn rebuild_filtered_only(&mut self) {
        let query = get_text(self.ctrl.edit_search).trim().to_lowercase();
        self.filtered_indices.clear();
        if query.is_empty() {
            self.filtered_indices.extend(0..self.all_tracks.len());
        } else {
            for (idx, t) in self.all_tracks.iter().enumerate() {
                if contains_ignore_case(&t.artist, &query) || contains_ignore_case(&t.title, &query)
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
        if self.cfg.last_track_owner_id != track.owner_id
            || self.cfg.last_track_id != track.id
        {
            self.pending_resume_ms = None;
        }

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
        self.set_time_label(format!("0:00 / {}:{:02}", track.duration / 60, track.duration % 60));
        self.update_tray_tip(&format!("VK Tiny: {display}"));
        self.set_cover_bitmap(0, 0);
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
        }
        self.sync_queue_list_count();
        self.scroll_queue_to_current();
        self.refresh_playing_highlight();
        self.post_lyrics_sync(true);

        // Start fetching/loading the shared 48x48 cover asynchronously AFTER kicking off playback
        if let Some(ref cover_url) = track.cover_url {
            self.spawn_shared_player_cover_fetch(
                (track.owner_id, track.id),
                cover_url.to_string(),
                client.user_agent().to_string(),
                req_id,
                !self.active_playlist_is_mix()
                    || self.user_library_ids.contains(&(track.owner_id, track.id)),
            );
        }

        // Fast-skip unavailable VK tracks (no action/url hash) in 0 ms!
        if !track.is_playable() {
            self.retried_current_track = true;
            self.handle_track_failure(track_idx, i18n::tr(self.cfg.english).track_unavailable);
            return;
        }

        if let Some(cached_url) = client.get_cached_url(track.owner_id, track.id) {
            if let Some(ref audio) = self.audio {
                self.current_generation = audio.play(
                    cached_url,
                    client.cookie_header().to_string(),
                    client.user_agent().to_string(),
                    track.duration,
                );
                self.audio_track_key = Some((track.owner_id, track.id));
                if let Some(resume_ms) = self.pending_resume_ms.take() {
                    let matches_saved = self.cfg.last_track_owner_id == track.owner_id
                        && self.cfg.last_track_id == track.id;
                    if matches_saved
                        && resume_ms > 1500
                        && resume_ms + 3000 < track.duration as u64 * 1000
                    {
                        audio.seek(resume_ms as f64 / 1000.0);
                    }
                }
                self.sync_timer();
                self.taskbar
                    .update_playing(self.ctrl.hwnd, true, self.cfg.english);
                self.sync_integrations(true);
                self.post_lyrics_sync(false);
                unsafe {
                    let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                }
            }
            return;
        }

        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let duration_sec = track.duration;
        let track_key = (track.owner_id, track.id);
        let display_name = track.display_name();
        thread::spawn(move || {
            let url = client.resolve_track(&track);
            post_ui_msg(
                hwnd_raw,
                &q,
                UiMsg::UrlResolved {
                    track_idx,
                    track_key,
                    display_name,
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
        if self.current_generation == 0
            || self.prefetched_for_gen == self.current_generation
            || self.current_external_track.is_some()
            || self.cfg.repeat_mode == config::RepeatMode::One
        {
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
        if !next_track.is_playable() {
            return;
        }

        if let Some(url) = client.get_cached_url(next_track.owner_id, next_track.id) {
            audio.prefetch_next(
                url,
                client.cookie_header().to_string(),
                client.user_agent().to_string(),
            );
        } else {
            // Keep `prefetched_for_gen` marked for this generation so a failing/unplayable
            // next track NEVER causes a 250ms retry/thread storm!
            let gen = self.current_generation;
            let prefetcher = audio.prefetcher();
            thread::spawn(move || {
                if let Ok(url) = client.resolve_track(&next_track) {
                    prefetcher.prefetch_for_gen(
                        gen,
                        url,
                        client.cookie_header().to_string(),
                        client.user_agent().to_string(),
                    );
                }
            });
        }
    }

    /// Schedules scrolling ONLY the Queue panel strictly AFTER `APP` borrow is dropped,
    /// so `LVM_ENSUREVISIBLE` -> synchronous `WM_PAINT` can NEVER hit `RefCell` re-entrancy
    /// and leave blank black rows!
    fn scroll_queue_to_current(&self) {
        if self.queue_filter_rows.is_some()
            || self.queue.current_display_row().is_none()
            || self.queue.display_len() == 0
        {
            return;
        }
        unsafe {
            let _ = PostMessageW(
                Some(self.ctrl.hwnd),
                WM_APP_SCROLL_QUEUE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    /// Repaints the playing-row indicator in Tracks, VK Search & Queue WITHOUT jumping/scrolling!
    fn refresh_playing_highlight(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_vk_search), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn toggle_play_pause(&mut self) {
        let Some(ref audio) = self.audio else {
            return;
        };
        if !audio.state.is_playing.load(Ordering::Relaxed) {
            if let Some(ext) = self.current_external_track.clone() {
                self.play_external_track(ext);
            } else if let Some(cur) = self.queue.current() {
                self.play_track_index(cur);
            } else if let Some(&first) = self.filtered_indices.first() {
                self.play_track_from_user_click(first);
            }
            return;
        }
        let _ = audio.toggle_pause();
        let now_playing = audio.state.is_playing.load(Ordering::Relaxed)
            && !audio.state.is_paused.load(Ordering::Relaxed);
        self.taskbar
            .update_playing(self.ctrl.hwnd, now_playing, self.cfg.english);
        self.sync_integrations(now_playing);
        self.sync_timer();
        self.post_lyrics_sync(false);
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            let _ = InvalidateRect(Some(self.ctrl.listview), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_vk_search), None, false);
            let _ = InvalidateRect(Some(self.ctrl.lv_queue), None, false);
        }
    }

    fn next_track(&mut self, from_auto_end: bool) {
        if let Some(idx) = self.queue.advance_next(
            &self.filtered_indices,
            self.cfg.shuffle,
            self.cfg.repeat_mode,
            from_auto_end,
        ) {
            self.sync_queue_list_count();
            self.play_track_index(idx);
        } else if from_auto_end {
            self.taskbar
                .update_playing(self.ctrl.hwnd, false, self.cfg.english);
            self.sync_integrations(false);
            self.refresh_playing_highlight();
            self.post_lyrics_sync(false);
            unsafe {
                let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            }
        }
    }

    /// Advances after a playback error WITHOUT resetting `consecutive_errors`,
    /// so offline/broken states stop cleanly instead of skipping forever!
    fn skip_track_after_error(&mut self) {
        if let Some(idx) = self.queue.advance_next(
            &self.filtered_indices,
            self.cfg.shuffle,
            self.cfg.repeat_mode,
            false,
        ) {
            self.sync_queue_list_count();
            self.retried_current_track = false;
            self.play_track_index_inner(idx);
        }
    }

    fn prev_track(&mut self) {
        if let Some(idx) = self.queue.step_prev(&self.filtered_indices, self.cfg.shuffle) {
            self.sync_queue_list_count();
            self.play_track_index(idx);
        }
    }

    pub(super) fn seek_to_ratio(&mut self, ratio: f64, commit: bool) {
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
            self.smtc.update_timeline(target_ms, dur_ms);
            self.post_lyrics_sync(false);
            let playing = audio.state.is_playing.load(Ordering::Relaxed)
                && !audio.state.is_paused.load(Ordering::Relaxed);
            if self.cfg.discord_rpc && playing {
                self.last_discord_key = (0, 0, false);
                self.sync_integrations(true);
            }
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
        let text = if let Some(ref ov) = self.status_override {
            ov.clone()
        } else if self.filtered_indices.len() != self.all_tracks.len() {
            format!(
                "{} {}/{}",
                s.shown_word,
                self.filtered_indices.len(),
                self.all_tracks.len()
            )
        } else {
            String::new()
        };
        if self.last_status_text != text {
            let need_relayout = self.last_status_text.is_empty() != text.is_empty()
                || self.last_status_text.len().abs_diff(text.len()) >= 6;
            set_text(self.ctrl.lbl_ram_status, &text);
            self.last_status_text = text;
            if need_relayout {
                unsafe {
                    let _ = PostMessageW(
                        Some(self.ctrl.hwnd),
                        WM_APP_RELAYOUT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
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
                } else {
                    // Logged out: reset header off "searching..." immediately.
                    self.sync_vk_search_list_count();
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
        let lost_now = self
            .audio
            .as_ref()
            .is_some_and(|a| a.state.device_lost.load(Ordering::Relaxed));
        if lost_now {
            let switched = self
                .audio
                .as_mut()
                .and_then(|audio| audio.poll_output_device());
            if let Some((new_id, new_name)) = switched {
                self.on_audio_device_switched(new_id, new_name);
            }
        }
        let visible = unsafe {
            IsWindowVisible(self.ctrl.hwnd).as_bool() && !IsIconic(self.ctrl.hwnd).as_bool()
        };
        if visible && self.cfg.two_line_lists && self.cfg.show_list_covers {
            if self.timer_interval_ms >= 500 {
                self.schedule_visible_thumbs(false);
            } else {
                self.ram_tick_counter = self.ram_tick_counter.wrapping_add(1);
                if self.ram_tick_counter >= 2 {
                    self.ram_tick_counter = 0;
                    self.schedule_visible_thumbs(false);
                }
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
            if pos_ms >= 3000 && self.consecutive_errors > 0 {
                self.consecutive_errors = 0;
            }
            if self.smtc.is_active() {
                let live_dur = self
                    .audio
                    .as_ref()
                    .map_or(0, |a| a.state.duration_ms.load(Ordering::Relaxed));
                if live_dur > 0 && live_dur != self.smtc.last_dur_ms() {
                    self.smtc.update_timeline(pos_ms, live_dur);
                }
            }
            // Report real VK `audio_sts` start event once per playback generation (independent of broadcast toggle)
            if pos_ms >= 1000
                && self.current_generation != 0
                && self.stats_started_gen != self.current_generation
            {
                self.stats_started_gen = self.current_generation;
                if let (Some(t), Some(client)) =
                    (self.active_track().cloned(), self.vk_client.clone())
                {
                    let (oid, aid) = (t.owner_id, t.id);
                    thread::spawn(move || {
                        client.send_audio_sts_event(oid, aid, 0, false);
                    });
                }
            }
            // Report real VK `audio_sts` completion event once listened >= 60% of the track
            let threshold_ms = ((dur_ms as f64) * 0.60).max(20_000.0) as u64;
            if pos_ms >= threshold_ms
                && self.current_generation != 0
                && self.stats_reported_gen != self.current_generation
            {
                self.stats_reported_gen = self.current_generation;
                if let (Some(t), Some(client)) =
                    (self.active_track().cloned(), self.vk_client.clone())
                {
                    let (oid, aid) = (t.owner_id, t.id);
                    let sec = (pos_ms / 1000) as u32;
                    thread::spawn(move || {
                        client.send_audio_sts_event(oid, aid, sec, true);
                    });
                }
            }
            // ListenBrainz: accumulate real elapsed playback time (ignores paused time & seeks)
            if self.cfg.listenbrainz && self.listenbrainz.has_token() && self.current_generation != 0 {
                let now = std::time::Instant::now();
                if self.lb_play_gen != self.current_generation {
                    self.lb_play_gen = self.current_generation;
                    self.lb_played_ms = 0;
                    self.lb_last_tick = Some(now);
                } else if let Some(prev) = self.lb_last_tick.replace(now) {
                    let dt = (now.saturating_duration_since(prev).as_millis() as u64).min(2000);
                    self.lb_played_ms = self.lb_played_ms.saturating_add(dt);
                } else {
                    self.lb_last_tick = Some(now);
                }
                if self.lb_scrobbled_gen != self.current_generation {
                    let meta = self.active_track().map(|t| {
                        let eff_dur = if dur_ms > 1 {
                            dur_ms
                        } else {
                            t.duration as u64 * 1000
                        };
                        (t.artist.clone(), t.title.clone(), eff_dur)
                    });
                    if let Some((artist, title, eff_dur)) = meta {
                        if let Some(lb_thr) = listenbrainz::scrobble_threshold_ms(eff_dur) {
                            if self.lb_played_ms >= lb_thr {
                                self.lb_scrobbled_gen = self.current_generation;
                                self.listenbrainz.submit_single(&artist, &title, eff_dur);
                            }
                        }
                    }
                }
            } else {
                self.lb_last_tick = None;
            }
            self.maybe_prefetch_next_track();
            if visible && !INTERACT.with(|s| s.get().seek_dragging) {
                let (ps, ds) = ((pos_ms / 1000).min(dur_ms / 1000), dur_ms / 1000);
                self.set_time_label(format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60));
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
        } else {
            self.lb_last_tick = None;
        }
    }

    fn drain_ui_queue(&mut self) -> Vec<DeferredDialog> {
        let mut dialogs = Vec::new();
        let Ok(mut guard) = self.ui_queue.lock() else {
            return dialogs;
        };
        let msgs: Vec<UiMsg> = guard.drain(..).collect();
        drop(guard);

        for msg in msgs {
            match msg {
                UiMsg::PlaylistsLoaded(res, uid) => {
                    self.persist_detected_uid(uid);
                    if let Ok(pls) = res {
                        if !pls.is_empty() {
                            let prev_key = self
                                .playlists
                                .get(self.active_playlist_idx)
                                .map(|p| (p.owner_id, p.id));
                            self.playlists = pls;
                            self.active_playlist_idx = prev_key
                                .and_then(|(oid, pid)| {
                                    self.playlists.iter().position(|p| {
                                        p.id == pid && (oid == 0 || p.owner_id == oid)
                                    })
                                })
                                .unwrap_or(0);
                            self.sync_playlist_list_count();
                            self.schedule_playlist_thumbs();
                        }
                    }
                }
                UiMsg::TrackProgress(load_gen, count) => {
                    if load_gen == self.playlist_load_gen {
                        let lbl = i18n::tr(self.cfg.english).loaded_tracks;
                        self.status_override = Some(format!("{lbl}: {count}..."));
                        self.status_clear_ticks = 0;
                        self.refresh_status_label();
                    }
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
                                let arc: Arc<[Track]> = Arc::from(sync.tracks);
                                if playlist_key.1 == -1 {
                                    self.cached_all_music = Some((playlist_key, arc.clone()));
                                    self.sync_user_library_ids_if_all(playlist_key.1, &arc);
                                }

                                let active_key = self.playlists.get(self.active_playlist_idx).map(|p| {
                                    let oid = if p.owner_id != 0 { p.owner_id } else { detected_uid };
                                    (oid, p.id)
                                });
                                if active_key == Some(playlist_key) {
                                    let prev_len = self.all_tracks.len();
                                    let cur_key = self
                                        .active_track()
                                        .map(|t| (t.owner_id, t.id));
                                    let added = sync.added_count;
                                    self.all_tracks = arc;
                                    self.tracks_ver = self.tracks_ver.wrapping_add(1);
                                    if added > 0 {
                                        if get_text(self.ctrl.edit_search).trim().is_empty() {
                                            self.queue.prepend_synced_auto(added);
                                        } else {
                                            self.queue.shift_indices(added);
                                        }
                                        self.rebuild_filtered_only();
                                        self.sync_queue_list_count();
                                        self.maybe_start_cover_precache();
                                        self.last_thumb_sig = 0;
                                        self.schedule_visible_thumbs(true);
                                        self.status_override = Some(if self.cfg.english {
                                            format!("+{added} new tracks")
                                        } else {
                                            format!("+{added} новых треков")
                                        });
                                        self.status_clear_ticks = 12;
                                    } else if self.all_tracks.len() != prev_len {
                                        // Full reload triggered by deleted tracks on server:
                                        // safely rebuild filter & queue indices (no out-of-bounds!).
                                        let keep_idx = cur_key.and_then(|ck| {
                                            self.all_tracks
                                                .iter()
                                                .position(|t| (t.owner_id, t.id) == ck)
                                        });
                                        self.apply_filter();
                                        self.queue.rebuild_auto(
                                            &self.filtered_indices,
                                            self.cfg.shuffle,
                                            keep_idx,
                                        );
                                        self.sync_queue_list_count();
                                        self.last_thumb_sig = 0;
                                        self.prune_ram_thumbs_for_current_playlist();
                                        self.schedule_visible_thumbs(true);
                                        self.maybe_start_cover_precache();
                                        self.status_override = None;
                                        self.status_clear_ticks = 0;
                                    } else {
                                        // Cover-only sync update: refresh visible thumbs & precache.
                                        self.last_thumb_sig = 0;
                                        self.schedule_visible_thumbs(true);
                                        self.maybe_start_cover_precache();
                                        self.status_override = None;
                                        self.status_clear_ticks = 0;
                                    }
                                    self.refresh_status_label();
                                }
                            } else if !self.is_loading_tracks {
                                let sync_lbl = i18n::tr(self.cfg.english).sync_checking;
                                if self.status_override.as_deref() == Some(sync_lbl) {
                                    self.status_override = None;
                                    self.status_clear_ticks = 0;
                                    self.refresh_status_label();
                                }
                            }
                        }
                        Err(_) => {
                            if !self.is_loading_tracks {
                                let sync_lbl = i18n::tr(self.cfg.english).sync_checking;
                                if self.status_override.as_deref() == Some(sync_lbl) {
                                    self.status_override = None;
                                    self.status_clear_ticks = 0;
                                    self.refresh_status_label();
                                }
                            }
                        }
                    }
                }
                UiMsg::TracksLoaded {
                    load_gen,
                    playlist_key,
                    res,
                    detected_uid,
                } => {
                    self.persist_detected_uid(detected_uid);
                    if load_gen != self.playlist_load_gen {
                        // Stale playlist load finished after user already switched elsewhere;
                        // disk cache was already written on the worker thread, just ignore UI apply.
                        continue;
                    }
                    self.is_loading_tracks = false;
                    unsafe {
                        let _ = EnableWindow(self.ctrl.btn_refresh, true);
                        let _ = InvalidateRect(Some(self.ctrl.btn_refresh), None, false);
                    }
                    match res {
                        Ok(tracks) => {
                            self.last_playlist_sync
                                .insert(playlist_key, std::time::Instant::now());
                            self.sync_user_library_ids_if_all(playlist_key.1, &tracks);
                            let arc: Arc<[Track]> = Arc::from(tracks);
                            if playlist_key.1 == -1 {
                                self.cached_all_music = Some((playlist_key, arc.clone()));
                            }
                            self.stash_playing_track_if_needed();
                            self.all_tracks = arc;
                            self.tracks_ver = self.tracks_ver.wrapping_add(1);
                            self.queue.clear_all();
                            self.status_override = None;
                            self.status_clear_ticks = 0;
                            let is_playing_audio = self
                                .audio
                                .as_ref()
                                .is_some_and(|a| a.state.is_playing.load(Ordering::Relaxed));
                            if self.active_track().is_none() && !is_playing_audio {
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
                            self.last_thumb_sig = 0;
                            self.prune_ram_thumbs_for_current_playlist();
                            self.schedule_visible_thumbs(true);
                            self.maybe_start_cover_precache();
                            self.maybe_start_ram_preload();
                            if self.pending_autoplay_gen.take() == Some(load_gen) {
                                self.play_active_playlist_start();
                            }
                        }
                        Err(err) => {
                            if self.pending_autoplay_gen == Some(load_gen) {
                                self.pending_autoplay_gen = None;
                            }
                            self.status_override =
                                Some(i18n::tr(self.cfg.english).load_error.into());
                            self.status_clear_ticks = 0;
                            self.refresh_status_label();
                            dialogs.push(DeferredDialog::Error(err));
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
                    track_key,
                    display_name,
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
                            if let Some(ref audio) = self.audio {
                                self.current_generation = audio.play(
                                    stream_url,
                                    cookie_header,
                                    user_agent,
                                    duration_sec,
                                );
                                self.audio_track_key = Some(track_key);
                                if self.active_track().is_some_and(|t| (t.owner_id, t.id) == track_key) {
                                    set_text(self.ctrl.lbl_now_playing, &display_name);
                                }
                                if track_idx != usize::MAX {
                                    if let Some(resume_ms) = self.pending_resume_ms.take() {
                                        let matches_saved = track_key.0 == self.cfg.last_track_owner_id
                                            && track_key.1 == self.cfg.last_track_id;
                                        if matches_saved
                                            && resume_ms > 1500
                                            && resume_ms + 3000 < duration_sec as u64 * 1000
                                        {
                                            audio.seek(resume_ms as f64 / 1000.0);
                                        }
                                    }
                                }
                                self.sync_timer();
                                self.taskbar.update_playing(
                                    self.ctrl.hwnd,
                                    true,
                                    self.cfg.english,
                                );
                                self.sync_integrations(true);
                                self.post_lyrics_sync(false);
                                unsafe {
                                    let _ =
                                        InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                                }
                            }
                        }
                        Err(err) => {
                            if track_idx == usize::MAX {
                                let msg = if err == crate::vk_api::AUTH_EXPIRED_ERR {
                                    i18n::tr(self.cfg.english).session_expired.to_string()
                                } else {
                                    format!("{}: {err}", i18n::tr(self.cfg.english).play_error)
                                };
                                set_text(self.ctrl.lbl_now_playing, &msg);
                            } else {
                                self.handle_track_failure(track_idx, &err);
                            }
                        }
                    }
                }
                UiMsg::CoverLoaded {
                    request_id,
                    key,
                    content_hash,
                    bmp,
                    player_bgra,
                    player_px,
                    list_bgra,
                    list_px,
                } => {
                    if self.session.is_none() {
                        continue;
                    }
                    if request_id == self.play_request_id {
                        self.set_cover_bitmap(bmp.into_raw(), player_px);
                        self.smtc.set_cover_bgra(key, &player_bgra, player_px);
                    }
                    if let Some(lb) = list_bgra {
                        if self.cfg.two_line_lists
                            && self.cfg.show_list_covers
                            && thumbs::insert_loaded(key, content_hash, list_px, Some(lb))
                        {
                            self.invalidate_visible_list_views();
                        }
                    }
                    // Otherwise `OwnedBitmap::drop` frees the HBITMAP automatically!
                }
                UiMsg::ThumbLoaded {
                    key,
                    content_hash,
                    px,
                    bgra,
                } => {
                    if self.session.is_some() {
                        if thumbs::is_playlist_thumb_key(key) {
                            if thumbs::insert_loaded(key, content_hash, px, bgra) {
                                unsafe {
                                    let _ = InvalidateRect(Some(self.ctrl.btn_my_music), None, false);
                                    let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, false);
                                }
                            }
                        } else if self.cfg.two_line_lists
                            && self.cfg.show_list_covers
                            && thumbs::insert_loaded(key, content_hash, px, bgra)
                        {
                            self.invalidate_visible_list_views();
                        }
                    }
                }
                UiMsg::ThumbsBatchLoaded { items } => {
                    if self.session.is_some()
                        && self.cfg.two_line_lists
                        && self.cfg.show_list_covers
                        && self.cfg.all_covers_in_ram
                        && thumbs::insert_preloaded_batch(items)
                    {
                        self.invalidate_visible_list_views();
                    }
                }
                UiMsg::CoverCacheProgress {
                    done,
                    total,
                    finished,
                } => {
                    if self.session.is_none() {
                        continue;
                    }
                    if !self.is_loading_tracks {
                        if finished {
                            self.status_override = Some(if self.cfg.english {
                                format!("Covers cached: {total}")
                            } else {
                                format!("Обложки закэшированы: {total}")
                            });
                            self.status_clear_ticks = 12;
                        } else {
                            self.status_override = Some(if self.cfg.english {
                                format!("Caching covers: {done} / {total}")
                            } else {
                                format!("Кэш обложек: {done} / {total}")
                            });
                            self.status_clear_ticks = 20;
                        }
                        self.refresh_status_label();
                    }
                }
                UiMsg::LibraryActionDone {
                    added,
                    orig_key,
                    new_key,
                    res,
                } => match res {
                    Ok(()) => {
                        let s = i18n::tr(self.cfg.english);
                        if added {
                            self.user_library_ids.insert(orig_key);
                            if let Some(nk) = new_key {
                                self.user_library_ids.insert(nk);
                            }
                            self.status_override = Some(s.lib_added.into());
                        } else {
                            self.user_library_ids.remove(&orig_key);
                            thumbs::remove_from_ram_cache(orig_key);
                            thread::spawn(move || {
                                cache::delete_cover_thumb(orig_key.0, orig_key.1);
                                cache::flush_cover_index();
                            });
                            self.status_override = Some(s.lib_deleted.into());
                        }
                        self.status_clear_ticks = 12;
                        self.refresh_status_label();
                        unsafe {
                            let _ = InvalidateRect(Some(self.ctrl.btn_lib_action), None, false);
                        }
                    }
                    Err(e) => {
                        dialogs.push(DeferredDialog::Error(e));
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
                        dialogs.push(DeferredDialog::Error(e));
                    }
                },
                UiMsg::ListenBrainzStatus(res) => match res {
                    Ok("single") => {
                        self.show_toast("✓ ListenBrainz: scrobble".to_string());
                    }
                    Ok(_) => {}
                    Err(err) => {
                        self.show_toast(format!("ListenBrainz: {err}"));
                    }
                },
                UiMsg::UpdateChecked(res, silent_if_none) => match res {
                    Ok(Some((tag, url))) => {
                        dialogs.push(DeferredDialog::UpdateAvailable {
                            tag,
                            url,
                            english: self.cfg.english,
                        });
                    }
                    Ok(None) if !silent_if_none => {
                        dialogs.push(DeferredDialog::UpdateUpToDate {
                            english: self.cfg.english,
                        });
                    }
                    Ok(None) => {}
                    Err(e) if !silent_if_none => dialogs.push(DeferredDialog::Error(e)),
                    Err(_) => {}
                },
                UiMsg::Player(ev) => match ev {
                    PlayerEvent::TrackEnded(gen) if gen == self.current_generation => {
                        self.consecutive_errors = 0;
                        self.audio_track_key = None;
                        if self.current_external_track.is_some() {
                            self.taskbar
                                .update_playing(self.ctrl.hwnd, false, self.cfg.english);
                            self.sync_integrations(false);
                            self.refresh_playing_highlight();
                            unsafe {
                                let _ =
                                    InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                            }
                        } else {
                            self.next_track(true);
                        }
                    }
                    PlayerEvent::TrackError(gen, err) if gen == self.current_generation => {
                        self.audio_track_key = None;
                        if let Some(ext) = self.current_external_track.clone() {
                            if let Some(ref client) = self.vk_client {
                                client.invalidate_cached_url(ext.owner_id, ext.id);
                            }
                            let pe = i18n::tr(self.cfg.english).play_error;
                            set_text(self.ctrl.lbl_now_playing, &format!("{pe}: {err}"));
                            self.taskbar
                                .update_playing(self.ctrl.hwnd, false, self.cfg.english);
                            self.sync_integrations(false);
                            unsafe {
                                let _ =
                                    InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
                            }
                        } else if let Some(tidx) = self.queue.current() {
                            self.handle_track_failure(tidx, &err);
                        }
                    }
                    _ => {}
                },
            }
        }
        self.sync_timer();
        dialogs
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
        let s = i18n::tr(self.cfg.english);
        if err == crate::vk_api::AUTH_EXPIRED_ERR {
            self.consecutive_errors = 0;
            self.retried_current_track = false;
            if let Some(ref audio) = self.audio {
                audio.stop();
            }
            self.audio_track_key = None;
            set_text(self.ctrl.lbl_now_playing, s.session_expired);
            self.taskbar
                .update_playing(self.ctrl.hwnd, false, self.cfg.english);
            self.sync_integrations(false);
            unsafe {
                let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            }
            return;
        }
        if !self.retried_current_track {
            self.retried_current_track = true;
            if let (Some(t), Some(ref client)) =
                (self.all_tracks.get(track_idx), self.vk_client.as_ref())
            {
                client.invalidate_cached_url(t.owner_id, t.id);
            }
            set_text(self.ctrl.lbl_now_playing, s.reconnecting);
            self.play_track_index_inner(track_idx);
            return;
        }

        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        if self.consecutive_errors <= 3
            && (self.filtered_indices.len() > 1 || self.queue.has_manual())
        {
            set_text(
                self.ctrl.lbl_now_playing,
                &format!("{} ({err})...", s.skipping_track),
            );
            self.skip_track_after_error();
        } else {
            self.consecutive_errors = 0;
            set_text(
                self.ctrl.lbl_now_playing,
                &format!("{}: {err}", s.play_error),
            );
            self.taskbar
                .update_playing(self.ctrl.hwnd, false, self.cfg.english);
            self.sync_integrations(false);
            unsafe {
                let _ = InvalidateRect(Some(self.ctrl.btn_play_pause), None, false);
            }
        }
    }

    fn capture_window_size(&mut self) -> bool {
        unsafe {
            if IsIconic(self.ctrl.hwnd).as_bool() || IsZoomed(self.ctrl.hwnd).as_bool() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(self.ctrl.hwnd, &mut rc).is_ok() {
                let w = (rc.right - rc.left).clamp(240, 4096);
                let h = (rc.bottom - rc.top).clamp(108, 2160);
                if self.cfg.window_width != w || self.cfg.window_height != h {
                    self.cfg.window_width = w;
                    self.cfg.window_height = h;
                    return true;
                }
            }
        }
        false
    }

    fn save_session_position(&mut self) {
        cache::flush_cover_index();
        let mut dirty = false;
        if self.cfg.remember_window_size {
            dirty |= self.capture_window_size();
        }
        if let Some((oid, tid)) = self.active_track().map(|t| (t.owner_id, t.id)) {
            self.cfg.last_track_owner_id = oid;
            self.cfg.last_track_id = tid;
            self.cfg.last_position_ms = self
                .audio
                .as_ref()
                .map(|a| a.state.position_ms.load(Ordering::Relaxed))
                .unwrap_or(0);
            dirty = true;
        }
        if dirty {
            config::save_config(&self.cfg);
        }
        // Persist the full ordered queue timeline (~17 bytes/track) so restarts never scramble it!
        if let Some(pl) = self.playlists.get(self.active_playlist_idx) {
            let (entries, cur_pos) = self.queue.export_entries();
            if !entries.is_empty() {
                let saved_entries: Vec<(i64, i64, bool)> = entries
                    .iter()
                    .filter_map(|e| {
                        let t = self.all_tracks.get(e.track_idx())?;
                        Some((t.owner_id, t.id, e.is_manual()))
                    })
                    .collect();
                cache::save_queue(&cache::SavedQueue {
                    playlist_owner_id: pl.owner_id,
                    playlist_id: pl.id,
                    current_pos: cur_pos.filter(|&p| p < saved_entries.len()),
                    entries: saved_entries,
                });
            }
        }
    }

    fn try_restore_session(&mut self) {
        if self.session_restored || self.queue.current().is_some() {
            return;
        }
        let mut restored_queue = false;
        let active_pl_key = self.playlists.get(self.active_playlist_idx).map(|p| {
            let oid = if p.owner_id != 0 {
                p.owner_id
            } else {
                self.session.as_ref().map_or(0, |s| s.user_id)
            };
            (oid, p.id)
        });
        if let Some(sq) = cache::load_queue() {
            if active_pl_key == Some((sq.playlist_owner_id, sq.playlist_id)) {
                let mut by_id: HashMap<(i64, i64), usize> =
                    HashMap::with_capacity(self.all_tracks.len());
                for (i, t) in self.all_tracks.iter().enumerate() {
                    by_id.insert((t.owner_id, t.id), i);
                }
                let mut entries = Vec::with_capacity(sq.entries.len());
                let mut mapped_cur = None;
                for (raw_pos, (oid, tid, manual)) in sq.entries.into_iter().enumerate() {
                    if let Some(&idx) = by_id.get(&(oid, tid)) {
                        if sq.current_pos == Some(raw_pos) {
                            mapped_cur = Some(entries.len());
                        }
                        entries.push(crate::queue::QueueEntry::new(idx, manual));
                    }
                }
                if !entries.is_empty() {
                    self.queue.restore_entries(entries, mapped_cur);
                    restored_queue = true;
                }
            }
        }

        if !restored_queue {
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
                self.queue
                    .select_from_list(idx, &self.filtered_indices, self.cfg.shuffle);
            } else {
                return;
            }
        }

        self.session_restored = true;
        self.sync_queue_list_count();
        self.scroll_queue_to_current();
        if let Some(idx) = self.queue.current() {
            if let Some(t) = self.all_tracks.get(idx) {
                set_text(self.ctrl.lbl_now_playing, &t.display_name());
                let dur_ms = (t.duration as u64 * 1000).max(1);
                let pos_ms = self.cfg.last_position_ms.min(dur_ms);
                self.pending_resume_ms = (pos_ms > 1500 && pos_ms + 3000 < dur_ms).then_some(pos_ms);
                let (ps, ds) = (pos_ms / 1000, dur_ms / 1000);
                let time_txt = format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60);
                let prev_b = time_width_bucket(self.last_time_text.len());
                let new_b = time_width_bucket(time_txt.len());
                set_text(self.ctrl.lbl_time, &time_txt);
                self.last_time_text = time_txt;
                if prev_b != new_b {
                    unsafe {
                        let _ = PostMessageW(Some(self.ctrl.hwnd), WM_APP_RELAYOUT, WPARAM(0), LPARAM(0));
                    }
                }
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
        let track_matches_audio = track_opt
            .as_ref()
            .is_some_and(|t| self.audio_track_key == Some((t.owner_id, t.id)));
        let (active_audio, pos_ms, dur_ms) = if track_matches_audio {
            self.audio
                .as_ref()
                .map(|a| {
                    let is_act = a.state.is_playing.load(Ordering::Relaxed);
                    let pos = a.state.position_ms.load(Ordering::Relaxed);
                    let dur = a.state.duration_ms.load(Ordering::Relaxed);
                    (is_act, pos, dur)
                })
                .unwrap_or((false, 0, 0))
        } else {
            (false, 0, 0)
        };
        let eff_dur = if dur_ms > 0 {
            dur_ms
        } else {
            track_opt.as_ref().map_or(0, |t| t.duration as u64 * 1000)
        };
        self.smtc
            .update(track_opt.as_ref(), active_audio || playing, playing, pos_ms, eff_dur);

        if self.cfg.discord_rpc {
            if let Some(ref t) = track_opt {
                let key = (t.owner_id, t.id, playing);
                if key != self.last_discord_key {
                    self.last_discord_key = key;
                    self.discord.set_track(
                        &self.cfg.discord_client_id,
                        &t.artist,
                        &t.title,
                        t.cover_url.as_deref(),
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

        if self.cfg.listenbrainz && self.listenbrainz.has_token() {
            if let Some(ref t) = track_opt {
                if playing {
                    let key = (t.owner_id, t.id, self.current_generation);
                    if key != self.last_lb_now_key {
                        self.last_lb_now_key = key;
                        self.listenbrainz
                            .submit_playing_now(&t.artist, &t.title, eff_dur);
                    }
                } else {
                    self.lb_last_tick = None;
                }
            } else {
                self.last_lb_now_key = (0, 0, 0);
                self.lb_last_tick = None;
            }
        } else {
            self.last_lb_now_key = (0, 0, 0);
            self.lb_last_tick = None;
        }

        if self.cfg.vk_broadcast {
            if let (Some(ref t), Some(ref client)) = (&track_opt, &self.vk_client) {
                let key = (t.owner_id, t.id, playing);
                if key != self.last_broadcast_key {
                    self.last_broadcast_key = key;
                    let c = client.clone();
                    let seq = c.next_broadcast_seq();
                    let arg = playing.then_some((t.owner_id, t.id));
                    thread::spawn(move || {
                        let _ = c.set_broadcast_seq(arg, seq);
                    });
                }
            } else if self.last_broadcast_key.2 {
                self.last_broadcast_key = (0, 0, false);
                if let Some(ref client) = self.vk_client {
                    let c = client.clone();
                    let seq = c.next_broadcast_seq();
                    thread::spawn(move || {
                        let _ = c.set_broadcast_seq(None, seq);
                    });
                }
            }
        } else if self.last_broadcast_key.2 {
            self.last_broadcast_key = (0, 0, false);
            if let Some(ref client) = self.vk_client {
                let c = client.clone();
                let seq = c.next_broadcast_seq();
                thread::spawn(move || {
                    let _ = c.set_broadcast_seq(None, seq);
                });
            }
        }
    }

    fn apply_language(&mut self) {
        theme::set_english(self.cfg.english);
        let s = i18n::tr(self.cfg.english);
        if self.active_track().is_none() {
            set_text(self.ctrl.lbl_now_playing, s.nothing_playing);
        }
        set_text(self.ctrl.lbl_search, s.search_label);
        set_text(self.ctrl.btn_tray, s.tray);
        let cue = to_wide(s.queue_cue);
        unsafe {
            SendMessageW(
                self.ctrl.edit_queue_search,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(cue.as_ptr() as isize)),
            );
        }
        self.update_system_menu_labels();
        self.apply_always_on_top();
        let playing = self.audio.as_ref().is_some_and(|e| {
            e.state.is_playing.load(Ordering::Relaxed) && !e.state.is_paused.load(Ordering::Relaxed)
        });
        self.taskbar
            .update_playing(self.ctrl.hwnd, playing, self.cfg.english);
        self.sync_vk_search_list_count();
        self.sync_queue_list_count_only();
        self.refresh_status_label();
        unsafe {
            let _ = InvalidateRect(Some(self.ctrl.btn_my_music), None, false);
        }
        lyrics_view::notify_theme_or_lang(self.cfg.english);
    }

    /// Fetches or reads compressed cover bytes from disk cache ONCE, decoding directly into
    /// exact physical DPI size for the bottom player (`48 px` logical) and lists (`36 px` logical).
    fn spawn_shared_player_cover_fetch(
        &self,
        key: (i64, i64),
        cover_url: String,
        ua: String,
        req_id: u64,
        save_to_disk: bool,
    ) {
        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let active_req = self.active_req_atomic.clone();
        let dpi = current_dpi();
        let player_px = dpi_scale(cover::PLAYER_PX as i32, dpi).max(16) as u32;
        let list_px = dpi_scale(cover::LIST_PX as i32, dpi).max(16) as u32;
        // Check UI-thread `RAM_CACHE` BEFORE spawning worker (it is `thread_local!`).
        let need_list_thumb =
            self.cfg.two_line_lists && self.cfg.show_list_covers && thumbs::needs_fetch(key);
        let cache_epoch = self.thumb_sched.cache_epoch();
        let start_epoch = cache_epoch.load(Ordering::SeqCst);
        thread::spawn(move || {
            if active_req.load(Ordering::Relaxed) != req_id {
                return;
            }
            let encoded = if let Some(cached) = cache::load_cover_encoded(key.0, key.1) {
                thumbs::register_cached_url(&cover_url, key);
                Some(cached)
            } else {
                if active_req.load(Ordering::Relaxed) != req_id {
                    return;
                }
                let fetched = cover::fetch_cover_bytes_raw(&cover_url, &ua);
                if let (Some(ref bytes), true) = (&fetched, save_to_disk) {
                    if cache_epoch.load(Ordering::SeqCst) == start_epoch
                        && active_req.load(Ordering::Relaxed) == req_id
                    {
                        cache::save_cover_encoded(key.0, key.1, bytes);
                        cache::flush_cover_index();
                        thumbs::register_cached_url(&cover_url, key);
                    }
                }
                fetched
            };
            if let Some(raw) = encoded {
                if cache_epoch.load(Ordering::SeqCst) != start_epoch {
                    return;
                }
                let content_hash = cover::fnv1a64(&raw);
                let list_bgra = need_list_thumb
                    .then(|| {
                        cover::decode_cover_to_bgra(
                            &raw,
                            list_px,
                            cover::corner_radius_for_px(list_px),
                        )
                    })
                    .flatten();
                if active_req.load(Ordering::Relaxed) == req_id {
                    if let Some(player_bgra) = cover::decode_cover_to_bgra(
                        &raw,
                        player_px,
                        cover::corner_radius_for_px(player_px),
                    ) {
                        if let Some(hbmp) = cover::create_dib_hbitmap(&player_bgra, player_px) {
                            post_ui_msg(
                                hwnd_raw,
                                &q,
                                UiMsg::CoverLoaded {
                                    request_id: req_id,
                                    key,
                                    content_hash,
                                    bmp: OwnedBitmap(hbmp),
                                    player_bgra,
                                    player_px,
                                    list_bgra,
                                    list_px,
                                },
                            );
                            return;
                        }
                    }
                }
                if need_list_thumb && list_bgra.is_some() {
                    post_ui_msg(
                        hwnd_raw,
                        &q,
                        UiMsg::ThumbLoaded {
                            key,
                            content_hash,
                            px: list_px,
                            bgra: list_bgra,
                        },
                    );
                }
            }
        });
    }

    fn active_playlist_is_mix(&self) -> bool {
        self.playlists
            .get(self.active_playlist_idx)
            .is_some_and(|p| p.is_mix || p.id == -2)
    }

    fn invalidate_visible_list_views(&self) {
        unsafe {
            for lv in [self.ctrl.listview, self.ctrl.lv_vk_search, self.ctrl.lv_queue] {
                if IsWindowVisible(lv).as_bool() {
                    let _ = InvalidateRect(Some(lv), None, false);
                }
            }
        }
    }

    fn schedule_visible_thumbs(&mut self, force: bool) {
        if !self.cfg.two_line_lists || !self.cfg.show_list_covers {
            return;
        }
        let mut sig: u64 = self.playlist_load_gen.wrapping_mul(31) ^ self.vk_search_gen;
        sig = sig.rotate_left(7) ^ (self.all_tracks.len() as u64);
        sig = sig.rotate_left(7) ^ (self.filtered_indices.len() as u64);
        sig = sig.rotate_left(7) ^ (self.queue.display_len() as u64);

        let visible_range = |lv: HWND, total: usize| -> (usize, usize) {
            if total == 0 || !unsafe { IsWindowVisible(lv).as_bool() } {
                return (0, 0);
            }
            let top = unsafe { SendMessageW(lv, LVM_GETTOPINDEX_VAL, None, None).0.max(0) as usize };
            let page =
                unsafe { SendMessageW(lv, LVM_GETCOUNTPERPAGE, None, None).0.max(1) as usize };
            (top.min(total), (top + page).min(total))
        };

        let (tr_s, tr_e) = visible_range(self.ctrl.listview, self.filtered_indices.len());
        let (vk_s, vk_e) = visible_range(self.ctrl.lv_vk_search, self.vk_search_tracks.len());
        let q_len = self
            .queue_filter_rows
            .as_ref()
            .map_or(self.queue.display_len(), |v| v.len());
        let (q_s, q_e) = visible_range(self.ctrl.lv_queue, q_len);

        for v in [tr_s, tr_e, vk_s, vk_e, q_s, q_e] {
            sig = sig.rotate_left(11) ^ (v as u64);
        }
        // Hash visible queue item keys so drag-reordering/filtering always refreshes thumbs.
        for row in q_s..q_e {
            if let Some(real_row) = self.queue_real_row(row) {
                if let Some((tidx, _)) = self.queue.display_item_at(real_row) {
                    if let Some(t) = self.all_tracks.get(tidx) {
                        sig = sig.rotate_left(5) ^ (t.owner_id as u64) ^ ((t.id as u64).rotate_left(17));
                    }
                }
            }
        }
        if !force && sig == self.last_thumb_sig {
            return;
        }
        self.last_thumb_sig = sig;

        let save_lib = !self.active_playlist_is_mix();
        let mut jobs = Vec::with_capacity(64);
        let mut seen = HashSet::new();

        let list_px = dpi_scale(cover::LIST_PX as i32, current_dpi()).max(16) as u32;
        let mut push_track = |t: &Track, urgent: bool, save_to_disk: bool| {
            let Some(ref url) = t.cover_url else {
                return;
            };
            if url.is_empty() {
                return;
            }
            let key = (t.owner_id, t.id);
            if !thumbs::needs_fetch(key) || !seen.insert(key) {
                return;
            }
            jobs.push(thumbs::ThumbJob {
                key,
                url: url.clone(),
                dst_px: list_px,
                save_to_disk,
                urgent,
            });
        };

        // 1) Urgent visible rows across all 3 lists
        for row in tr_s..tr_e {
            if let Some(&tidx) = self.filtered_indices.get(row) {
                if let Some(t) = self.all_tracks.get(tidx) {
                    push_track(t, true, save_lib);
                }
            }
        }
        for row in q_s..q_e {
            if let Some(real_row) = self.queue_real_row(row) {
                if let Some((tidx, _)) = self.queue.display_item_at(real_row) {
                    if let Some(t) = self.all_tracks.get(tidx) {
                        push_track(t, true, save_lib);
                    }
                }
            }
        }
        for row in vk_s..vk_e {
            if let Some(t) = self.vk_search_tracks.get(row) {
                push_track(t, true, false);
            }
        }

        // 2) Lookahead buffer (6 above + 10 below viewport so scrolling feels instant!)
        let look = |s: usize, e: usize, total: usize| {
            let lo = s.saturating_sub(6);
            let hi = (e + 10).min(total);
            (lo..s).chain(e..hi)
        };
        for row in look(tr_s, tr_e, self.filtered_indices.len()) {
            if let Some(&tidx) = self.filtered_indices.get(row) {
                if let Some(t) = self.all_tracks.get(tidx) {
                    push_track(t, false, save_lib);
                }
            }
        }
        for row in look(q_s, q_e, q_len) {
            if let Some(real_row) = self.queue_real_row(row) {
                if let Some((tidx, _)) = self.queue.display_item_at(real_row) {
                    if let Some(t) = self.all_tracks.get(tidx) {
                        push_track(t, false, save_lib);
                    }
                }
            }
        }
        for row in look(vk_s, vk_e, self.vk_search_tracks.len()) {
            if let Some(t) = self.vk_search_tracks.get(row) {
                push_track(t, false, false);
            }
        }

        if !jobs.is_empty() {
            let hwnd_raw = self.ctrl.hwnd.0 as isize;
            let q = self.ui_queue.clone();
            self.thumb_sched.submit_batch(jobs, hwnd_raw, q);
        }
    }

    fn prune_ram_thumbs_for_current_playlist(&self) {
        if !(self.cfg.two_line_lists
            && self.cfg.show_list_covers
            && self.cfg.all_covers_in_ram
            && !self.all_tracks.is_empty())
        {
            return;
        }
        let mut keep: HashSet<(i64, i64)> =
            HashSet::with_capacity(self.all_tracks.len().min(thumbs::MAX_ALL_RAM_BITMAPS));
        for t in self.all_tracks.iter() {
            keep.insert((t.owner_id, t.id));
        }
        if let Some((_, ref lib)) = self.cached_all_music {
            for t in lib.iter() {
                keep.insert((t.owner_id, t.id));
            }
        }
        thumbs::retain_keys(&keep);
    }

    fn maybe_start_ram_preload(&self) {
        if self.cfg.two_line_lists
            && self.cfg.show_list_covers
            && self.cfg.all_covers_in_ram
            && !self.all_tracks.is_empty()
        {
            let list_px = dpi_scale(cover::LIST_PX as i32, current_dpi()).max(16) as u32;
            let hwnd_raw = self.ctrl.hwnd.0 as isize;
            let q = self.ui_queue.clone();
            self.thumb_sched
                .start_preload_all_ram(self.all_tracks.clone(), list_px, hwnd_raw, q);
        }
    }

    fn maybe_start_cover_precache(&self) {
        if !self.cfg.two_line_lists
            || !self.cfg.show_list_covers
            || self.active_playlist_is_mix()
            || self.all_tracks.is_empty()
        {
            return;
        }
        // Skip spawning `vk-thumb-cache` completely when every track is already indexed on disk!
        if !cache::has_uncached_tracks(&self.all_tracks) {
            return;
        }
        let hwnd_raw = self.ctrl.hwnd.0 as isize;
        let q = self.ui_queue.clone();
        let seed = self.cached_all_music.as_ref().map(|(_, arc)| arc.clone());
        let lib_uid = self.session.as_ref().map_or(0, |s| s.user_id);
        self.thumb_sched
            .start_precache(self.all_tracks.clone(), seed, lib_uid, hwnd_raw, q);
    }

    fn schedule_playlist_thumbs(&mut self) {
        let pl_px = dpi_scale(cover::PLAYLIST_PX as i32, current_dpi()).max(12) as u32;
        let mut jobs = Vec::new();
        let mut seen = HashSet::new();
        for pl in &self.playlists {
            let Some(ref url) = pl.cover_url else {
                continue;
            };
            if url.is_empty() {
                continue;
            }
            let key = thumbs::playlist_thumb_key(pl.owner_id, pl.id);
            if !thumbs::needs_fetch(key) || !seen.insert(key) {
                continue;
            }
            jobs.push(thumbs::ThumbJob {
                key,
                url: url.clone(),
                dst_px: pl_px,
                save_to_disk: true,
                urgent: true,
            });
        }
        if !jobs.is_empty() {
            let hwnd_raw = self.ctrl.hwnd.0 as isize;
            let q = self.ui_queue.clone();
            self.thumb_sched.submit_playlist_batch(jobs, hwnd_raw, q);
        }
    }

    fn apply_list_view_mode(&mut self) {
        let on = self.cfg.two_line_lists;
        let covers_on = on && self.cfg.show_list_covers;
        let all_ram = covers_on && self.cfg.all_covers_in_ram;
        theme::set_two_line_lists(on);
        theme::set_list_covers(covers_on);
        if !all_ram {
            self.thumb_sched.cancel_ram_preload();
        }
        thumbs::set_all_in_ram(all_ram);
        if !covers_on {
            self.thumb_sched.cancel_all();
            thumbs::clear_ram_cache();
        }
        self.last_thumb_sig = 0;
        unsafe {
            // Note: Win32 ListView caches the last small ImageList height even if set to NULL,
            // so switching back to 1-line mode must supply an explicit `ONE_LINE_ROW_H` ImageList.
            let row_1 = dpi_scale(ONE_LINE_ROW_H, current_dpi());
            let row_2 = dpi_scale(TWO_LINE_ROW_H, current_dpi());
            let himl = if on {
                if self.two_line_himl == 0 {
                    self.two_line_himl = ImageList_Create(1, row_2, 0, 1, 0);
                }
                self.two_line_himl
            } else if self.two_line_himl != 0 {
                if self.one_line_himl == 0 {
                    self.one_line_himl = ImageList_Create(1, row_1, 0, 1, 0);
                }
                self.one_line_himl
            } else {
                0
            };
            for lv in [self.ctrl.listview, self.ctrl.lv_vk_search, self.ctrl.lv_queue] {
                SendMessageW(
                    lv,
                    LVM_SETIMAGELIST_VAL,
                    Some(WPARAM(LVSIL_SMALL_VAL)),
                    Some(LPARAM(himl)),
                );
                let _ = InvalidateRect(Some(lv), None, true);
            }
            if self.playlist_himl == 0 {
                self.playlist_himl =
                    ImageList_Create(1, dpi_scale(PLAYLIST_ROW_H, current_dpi()), 0, 1, 0);
                SendMessageW(
                    self.ctrl.lv_playlists,
                    LVM_SETIMAGELIST_VAL,
                    Some(WPARAM(LVSIL_SMALL_VAL)),
                    Some(LPARAM(self.playlist_himl)),
                );
            }
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, true);
            let _ = InvalidateRect(Some(self.ctrl.hdr_tracks), None, false);
        }
        self.schedule_playlist_thumbs();
        if covers_on {
            self.schedule_visible_thumbs(true);
            self.maybe_start_cover_precache();
            if all_ram {
                let list_px = dpi_scale(cover::LIST_PX as i32, current_dpi()).max(16) as u32;
                let hwnd_raw = self.ctrl.hwnd.0 as isize;
                let q = self.ui_queue.clone();
                self.thumb_sched
                    .start_preload_all_ram(self.all_tracks.clone(), list_px, hwnd_raw, q);
            }
        }
    }

    fn apply_dpi_change(&mut self, new_dpi: u32) {
        let new_normal = create_ui_font(dpi_scale(-14, new_dpi), FW_NORMAL.0 as i32);
        let new_bold = create_ui_font(dpi_scale(-15, new_dpi), FW_BOLD.0 as i32);
        let (old_normal, old_bold) = THEME.with(|t| {
            let mut g = t.get();
            let prev = (g.font_normal, g.font_bold);
            g.font_normal = new_normal;
            g.font_bold = new_bold;
            t.set(g);
            prev
        });
        unsafe {
            for h in [
                self.ctrl.btn_shuffle_all,
                self.ctrl.btn_refresh,
                self.ctrl.lbl_now_playing,
                self.ctrl.btn_play_pause,
            ] {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(new_bold.0 as usize)), Some(LPARAM(0)));
            }
            for h in [
                self.ctrl.lbl_search,
                self.ctrl.edit_search,
                self.ctrl.btn_clear_search,
                self.ctrl.btn_account,
                self.ctrl.btn_tray,
                self.ctrl.btn_my_music,
                self.ctrl.lv_playlists,
                self.ctrl.hdr_tracks,
                self.ctrl.listview,
                self.ctrl.lbl_vk_hdr,
                self.ctrl.lv_vk_search,
                self.ctrl.lbl_q_hdr,
                self.ctrl.edit_queue_search,
                self.ctrl.btn_clear_queue_search,
                self.ctrl.lv_queue,
                self.ctrl.lbl_ram_status,
                self.ctrl.lbl_time,
                self.ctrl.btn_prev,
                self.ctrl.btn_next,
                self.ctrl.btn_shuffle,
                self.ctrl.btn_repeat,
                self.ctrl.btn_lib_action,
                self.ctrl.btn_eq,
                self.ctrl.btn_lyrics,
            ] {
                SendMessageW(h, WM_SETFONT, Some(WPARAM(new_normal.0 as usize)), Some(LPARAM(0)));
            }
            if !old_normal.is_invalid() {
                let _ = DeleteObject(old_normal.into());
            }
            if !old_bold.is_invalid() {
                let _ = DeleteObject(old_bold.into());
            }

            // Rebuild row-height ImageLists for the new DPI before relayout.
            for lv in [self.ctrl.listview, self.ctrl.lv_vk_search, self.ctrl.lv_queue] {
                SendMessageW(
                    lv,
                    LVM_SETIMAGELIST_VAL,
                    Some(WPARAM(LVSIL_SMALL_VAL)),
                    Some(LPARAM(0)),
                );
            }
            if self.two_line_himl != 0 {
                let _ = ImageList_Destroy(self.two_line_himl);
                self.two_line_himl = 0;
            }
            if self.one_line_himl != 0 {
                let _ = ImageList_Destroy(self.one_line_himl);
                self.one_line_himl = 0;
            }
            let himl = if self.cfg.two_line_lists {
                self.two_line_himl = ImageList_Create(1, dpi_scale(TWO_LINE_ROW_H, new_dpi), 0, 1, 0);
                self.two_line_himl
            } else {
                self.one_line_himl = ImageList_Create(1, dpi_scale(ONE_LINE_ROW_H, new_dpi), 0, 1, 0);
                self.one_line_himl
            };
            for lv in [self.ctrl.listview, self.ctrl.lv_vk_search, self.ctrl.lv_queue] {
                SendMessageW(
                    lv,
                    LVM_SETIMAGELIST_VAL,
                    Some(WPARAM(LVSIL_SMALL_VAL)),
                    Some(LPARAM(himl)),
                );
                let _ = InvalidateRect(Some(lv), None, true);
            }
            SendMessageW(
                self.ctrl.lv_playlists,
                LVM_SETIMAGELIST_VAL,
                Some(WPARAM(LVSIL_SMALL_VAL)),
                Some(LPARAM(0)),
            );
            if self.playlist_himl != 0 {
                let _ = ImageList_Destroy(self.playlist_himl);
            }
            self.playlist_himl = ImageList_Create(1, dpi_scale(PLAYLIST_ROW_H, new_dpi), 0, 1, 0);
            SendMessageW(
                self.ctrl.lv_playlists,
                LVM_SETIMAGELIST_VAL,
                Some(WPARAM(LVSIL_SMALL_VAL)),
                Some(LPARAM(self.playlist_himl)),
            );
            let _ = InvalidateRect(Some(self.ctrl.lv_playlists), None, true);
        }
        // Re-decode covers at exact 1:1 physical size for the new monitor DPI from local `.img` cache.
        lyrics_view::notify_theme_or_lang(self.cfg.english);
        self.thumb_sched.cancel_all();
        thumbs::clear_ram_cache();
        self.last_thumb_sig = 0;
        self.schedule_playlist_thumbs();
        if self.cfg.two_line_lists && self.cfg.show_list_covers {
            self.schedule_visible_thumbs(true);
            self.maybe_start_ram_preload();
        }
        if let Some(t) = self.active_track().cloned() {
            if let Some(ref cover_url) = t.cover_url {
                let ua = self
                    .vk_client
                    .as_ref()
                    .map(|c| c.user_agent().to_string())
                    .unwrap_or_default();
                let save = !self.active_playlist_is_mix();
                self.spawn_shared_player_cover_fetch(
                    (t.owner_id, t.id),
                    cover_url.to_string(),
                    ua,
                    self.play_request_id,
                    save,
                );
            }
        }
    }

    fn estimate_all_covers_ram_mb(&self) -> f64 {
        let px = dpi_scale(cover::LIST_PX as i32, current_dpi()).max(16) as usize;
        let (cv, clen, cmb) = self.ram_est_cache.get();
        if cv == self.tracks_ver.wrapping_add(px as u64) && clen == self.all_tracks.len() {
            return cmb;
        }
        let mut uniq: HashSet<&str> = HashSet::new();
        for t in self.all_tracks.iter() {
            if let Some(ref u) = t.cover_url {
                let canon = thumbs::canonical_cover_url(u);
                if !canon.is_empty() {
                    uniq.insert(canon);
                    if uniq.len() >= thumbs::MAX_ALL_RAM_BITMAPS {
                        break;
                    }
                }
            }
        }
        let bytes_per = (px * px * 4) as f64;
        let mb = (uniq.len() as f64 * bytes_per) / (1024.0 * 1024.0);
        self.ram_est_cache
            .set((self.tracks_ver.wrapping_add(px as u64), self.all_tracks.len(), mb));
        mb
    }

    fn account_menu_snapshot(&self) -> AccountMenuSnapshot {
        let all_covers_label = if self.cfg.all_covers_in_ram && self.cfg.two_line_lists && self.cfg.show_list_covers {
            let mb = thumbs::ram_cache_bytes() as f64 / (1024.0 * 1024.0);
            if self.cfg.english {
                format!("All covers in RAM ({mb:.1} MB)")
            } else {
                format!("Все обложки в ОЗУ ({mb:.1} МБ)")
            }
        } else {
            let mb = self.estimate_all_covers_ram_mb().max(0.1);
            if self.cfg.english {
                format!("All covers in RAM (+~{mb:.1} MB)")
            } else {
                format!("Все обложки в ОЗУ (+~{mb:.1} МБ)")
            }
        };
        AccountMenuSnapshot {
            hwnd: self.ctrl.hwnd,
            btn_account: self.ctrl.btn_account,
            english: self.cfg.english,
            discord_rpc: self.cfg.discord_rpc,
            listenbrainz: self.cfg.listenbrainz && self.lb_has_token,
            lb_has_token: self.lb_has_token,
            vk_broadcast: self.cfg.vk_broadcast,
            use_windows_accent: self.cfg.use_windows_accent,
            marquee_title: self.cfg.marquee_title,
            two_line_lists: self.cfg.two_line_lists,
            show_list_covers: self.cfg.show_list_covers,
            all_covers_in_ram: self.cfg.all_covers_in_ram,
            all_covers_label,
            remember_window_size: self.cfg.remember_window_size,
        }
    }

    fn player_menu_snapshot(&self) -> PlayerMenuSnapshot {
        PlayerMenuSnapshot {
            hwnd: self.ctrl.hwnd,
            english: self.cfg.english,
            always_on_top: self.cfg.always_on_top,
            has_active_track: self.active_track().is_some(),
        }
    }

    fn show_toast(&mut self, msg: String) {
        self.status_override = Some(msg);
        self.status_clear_ticks = 12;
        self.refresh_status_label();
        self.sync_timer();
    }

    fn tray_menu_snapshot(&self) -> (HWND, bool) {
        (self.ctrl.hwnd, self.cfg.english)
    }
}

struct AccountMenuSnapshot {
    hwnd: HWND,
    btn_account: HWND,
    english: bool,
    discord_rpc: bool,
    listenbrainz: bool,
    lb_has_token: bool,
    vk_broadcast: bool,
    use_windows_accent: bool,
    marquee_title: bool,
    two_line_lists: bool,
    show_list_covers: bool,
    all_covers_in_ram: bool,
    all_covers_label: String,
    remember_window_size: bool,
}

struct PlayerMenuSnapshot {
    hwnd: HWND,
    english: bool,
    always_on_top: bool,
    has_active_track: bool,
}

/// Opens the Gear settings menu strictly AFTER dropping `APP` borrow so modal `TrackPopupMenu`
/// can NEVER block `TIMER_UI_TICK`, `WM_APP_WAKE`, or cause a spin-loop / Alt+Tab hang!
fn open_account_menu(snap: AccountMenuSnapshot) {
    let s = i18n::tr(snap.english);
    unsafe {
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
        let mut items: Vec<(windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS, usize, &str)> = vec![
            (chk(snap.discord_rpc), IDM_SET_DISCORD, s.menu_discord),
            (chk(snap.listenbrainz), IDM_SET_LISTENBRAINZ, s.menu_listenbrainz),
        ];
        if snap.listenbrainz && snap.lb_has_token {
            items.push((MF_STRING, IDM_SET_LISTENBRAINZ_TOKEN, s.menu_listenbrainz_token));
        }
        items.extend([
            (
                chk(snap.vk_broadcast),
                IDM_SET_VK_BROADCAST,
                s.menu_vk_broadcast,
            ),
            (
                chk(snap.use_windows_accent),
                IDM_SET_WIN_ACCENT,
                s.menu_win_accent,
            ),
            (chk(snap.marquee_title), IDM_SET_MARQUEE, s.menu_marquee),
            (
                chk(snap.two_line_lists),
                IDM_SET_TWO_LINE_LISTS,
                s.menu_two_line_lists,
            ),
            (
                chk(snap.two_line_lists && snap.show_list_covers),
                IDM_SET_LIST_COVERS,
                s.menu_list_covers,
            ),
            (
                chk(snap.two_line_lists && snap.show_list_covers && snap.all_covers_in_ram),
                IDM_SET_ALL_COVERS_RAM,
                snap.all_covers_label.as_str(),
            ),
            (
                chk(snap.remember_window_size),
                IDM_SET_REMEMBER_SIZE,
                s.menu_remember_size,
            ),
            (chk(snap.english), IDM_SET_LANG, s.menu_lang),
            (MF_SEPARATOR, 0, ""),
            (MF_STRING, IDM_TRAY_RELOGIN, s.menu_relogin),
            (MF_STRING, IDM_TRAY_LOGOUT, s.menu_logout),
            (MF_STRING, IDM_CHECK_UPDATE, s.menu_check_update),
        ]);
        for (flags, id, label) in items {
            if flags == MF_SEPARATOR {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            } else {
                let w = to_wide(label);
                let _ = AppendMenuW(menu, flags, id, PCWSTR(w.as_ptr()));
            }
        }
        let mut rc = RECT::default();
        let _ = GetWindowRect(snap.btn_account, &mut rc);
        let _ = SetForegroundWindow(snap.hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_TOPALIGN,
            rc.left,
            rc.bottom + 2,
            None,
            snap.hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

/// Compact right-click menu inside the player window (opened strictly outside `APP` borrow).
fn open_player_context_menu(snap: PlayerMenuSnapshot) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let top_flags = if snap.always_on_top {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        };
        let s = i18n::tr(snap.english);
        let mut items: Vec<(windows::Win32::UI::WindowsAndMessaging::MENU_ITEM_FLAGS, usize, &str)> =
            Vec::new();
        if snap.has_active_track {
            items.push((MF_STRING, IDM_ACT_SAVE_MP3, s.menu_save_mp3));
            items.push((MF_SEPARATOR, 0, ""));
        }
        items.extend([
            (MF_STRING, IDM_ACT_SHUFFLE_ALL, s.shuffle_all),
            (MF_SEPARATOR, 0, ""),
            (top_flags, IDM_TRAY_TOPMOST, s.menu_topmost),
            (MF_STRING, IDM_TRAY_MINI, s.menu_mini),
            (MF_STRING, IDM_ACT_HIDE_TO_TRAY, s.menu_hide_to_tray),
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
        let _ = SetForegroundWindow(snap.hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            snap.hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
    }
}

/// Compact tray icon right-click menu (opened strictly outside `APP` borrow).
fn open_tray_menu(hwnd: HWND, english: bool) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let s = i18n::tr(english);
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
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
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

            // Paint sleek dark rounded frames around search EDIT controls using cached GDI objects
            let (s_rc, q_rc, qh_rc, p_rc) = INTERACT.with(|s| {
                let st = s.get();
                (
                    st.search_box_rc,
                    st.q_search_box_rc,
                    st.q_hdr_div_rc,
                    st.player_div_rc,
                )
            });
            for box_rc in [qh_rc] {
                if box_rc.right > box_rc.left && box_rc.bottom > box_rc.top {
                    theme::paint_header_pill(hdc, &box_rc);
                }
            }
            for box_rc in [s_rc, q_rc] {
                if box_rc.right > box_rc.left && box_rc.bottom > box_rc.top {
                    theme::paint_search_pill(hdc, &box_rc);
                }
            }
            for div_rc in [p_rc] {
                if div_rc.right > div_rc.left && div_rc.bottom > div_rc.top {
                    theme::paint_h_divider(hdc, &div_rc);
                }
            }
            LRESULT(1)
        }
        WM_SIZE => {
            if wparam.0 == 1 /* SIZE_MINIMIZED */ {
                theme::sync_marquee_timer(THEME.with(|t| t.get().lbl_now_playing));
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.sync_timer();
                        }
                    }
                });
                trim_working_set();
                return LRESULT(0);
            }
            relayout_now();
            theme::sync_marquee_timer(THEME.with(|t| t.get().lbl_now_playing));
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.sync_timer();
                    }
                }
            });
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
        WM_MOVE => {
            lyrics_view::notify_monitor_changed();
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            set_current_dpi(new_dpi);
            layout::invalidate_dpi_caches();
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(ref mut app) = *b {
                        app.apply_dpi_change(new_dpi);
                    }
                }
            });
            let suggested = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                (suggested.right - suggested.left).max(dpi_scale(260, new_dpi)),
                (suggested.bottom - suggested.top).max(dpi_scale(117, new_dpi)),
                SWP_NOZORDER | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = current_dpi();
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: dpi_scale(244, dpi),
                bottom: dpi_scale(78, dpi),
            };
            let ok = AdjustWindowRectExForDpi(
                &mut rc,
                WS_OVERLAPPEDWINDOW.0,
                0,
                0,
                dpi,
            ) != 0;
            if ok {
                mmi.ptMinTrackSize.x = (rc.right - rc.left).max(dpi_scale(260, dpi));
                mmi.ptMinTrackSize.y = (rc.bottom - rc.top).max(dpi_scale(117, dpi));
            } else {
                mmi.ptMinTrackSize.x = dpi_scale(260, dpi);
                mmi.ptMinTrackSize.y = dpi_scale(117, dpi);
            }
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let src = HWND(wparam.0 as *mut _);
            let theme = THEME.with(|t| t.get());
            if src == theme.lv_tracks
                || src == theme.lv_queue
                || src == theme.lv_playlists
                || src == theme.lv_vk_search
                || src == theme.hdr_tracks
            {
                return LRESULT(0);
            }
            let snap = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|app| app.player_menu_snapshot()))
            });
            if let Some(s) = snap {
                open_player_context_menu(s);
            }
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
            let is_q_hdr = ctl == t.lbl_q_hdr;
            SetBkColor(hdc, COLORREF(if is_q_hdr { CLR_HDR_BG } else { CLR_BG }));
            let muted = ctl == t.lbl_ram_status
                || ctl == t.lbl_time
                || is_q_hdr
                || ctl == t.lbl_vk_hdr;
            SetTextColor(hdc, COLORREF(if muted { CLR_MUTED } else { CLR_TEXT }));
            LRESULT(if is_q_hdr { t.brush_hdr.0 } else { t.brush_bg.0 } as isize)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetTextColor(hdc, COLORREF(CLR_TEXT));
            SetBkColor(hdc, COLORREF(CLR_EDIT_BG));
            LRESULT(t.brush_edit.0 as isize)
        }
        WM_TIMER if wparam.0 == TIMER_WAKE_RETRY => {
            let _ = KillTimer(Some(hwnd), TIMER_WAKE_RETRY);
            let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_UI_TICK => {
            let has_pending = APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.on_timer_tick();
                        app.sync_timer();
                        return app.ui_queue.lock().is_ok_and(|q| !q.is_empty());
                    }
                }
                false
            });
            if has_pending {
                let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_REPAINT_LISTS => {
            REPAINT_DEFERRED.with(|f| f.set(false));
            let t = THEME.with(|th| th.get());
            for lv in [t.lv_playlists, t.lv_tracks, t.lv_queue, t.lv_vk_search] {
                let _ = InvalidateRect(Some(lv), None, false);
            }
            LRESULT(0)
        }
        WM_APP_AUDIO_CHANGED => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        let switched = app
                            .audio
                            .as_mut()
                            .and_then(|audio| audio.poll_output_device());
                        if let Some((new_id, new_name)) = switched {
                            app.on_audio_device_switched(new_id, new_name);
                        }
                        app.sync_timer();
                    }
                }
            });
            LRESULT(0)
        }
        WM_APP_RELAYOUT => {
            relayout_now();
            LRESULT(0)
        }
        WM_APP_LYRICS_SYNC => {
            if wparam.0 != 0 {
                lyrics_view::notify_track_changed();
            } else {
                lyrics_view::notify_playback_state();
            }
            LRESULT(0)
        }
        x if x == lyrics_view::WM_LYRICS_DONE => {
            lyrics_view::handle_fetch_done(lparam);
            LRESULT(0)
        }
        WM_APP_SCROLL_QUEUE => {
            // Read indices and DROP `APP` borrow BEFORE sending `LVM_ENSUREVISIBLE`!
            let target = APP.with(|a| {
                a.try_borrow().ok().and_then(|b| {
                    let app = b.as_ref()?;
                    if app.queue_filter_rows.is_some() {
                        return None;
                    }
                    let cur_row = app.queue.current_display_row()?;
                    let total = app.queue.display_len();
                    (total > 0).then_some((app.ctrl.lv_queue, cur_row, total))
                })
            });
            if let Some((lv, cur_row, total)) = target {
                let page = (SendMessageW(lv, LVM_GETCOUNTPERPAGE, None, None).0 as usize).max(1);
                let desired_top = if page >= 6 {
                    cur_row.saturating_sub(2)
                } else if page >= 3 {
                    cur_row.saturating_sub(1)
                } else {
                    cur_row
                };
                let desired_bottom = (desired_top + page - 1).min(total - 1);
                SendMessageW(
                    lv,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(desired_bottom)),
                    Some(LPARAM(0)),
                );
                SendMessageW(
                    lv,
                    LVM_ENSUREVISIBLE,
                    Some(WPARAM(desired_top)),
                    Some(LPARAM(0)),
                );
                let _ = InvalidateRect(Some(lv), None, false);
            }
            LRESULT(0)
        }
        WM_APP_WAKE => {
            let dialogs_opt = APP.with(|a| {
                a.try_borrow_mut()
                    .ok()
                    .map(|mut b| b.as_mut().map_or_else(Vec::new, |app| app.drain_ui_queue()))
            });
            match dialogs_opt {
                Some(dialogs) => {
                    // Display modal dialogs strictly AFTER dropping `APP` borrow (zero blank-list re-entrancy!)
                    for dlg in dialogs {
                        match dlg {
                            DeferredDialog::Error(e) => show_error(hwnd, &e),
                            DeferredDialog::UpdateAvailable { tag, url, english } => {
                                let msg = if english {
                                    format!(
                                        "New version available: {tag} (current: v{}).\n\nOpen Releases page?",
                                        env!("CARGO_PKG_VERSION")
                                    )
                                } else {
                                    format!(
                                        "Доступна новая версия: {tag} (текущая: v{}).\n\nОткрыть страницу релизов?",
                                        env!("CARGO_PKG_VERSION")
                                    )
                                };
                                let wm = to_wide(&msg);
                                let cap = to_wide("VK Tiny");
                                let ans = MessageBoxW(
                                    Some(hwnd),
                                    PCWSTR(wm.as_ptr()),
                                    PCWSTR(cap.as_ptr()),
                                    MB_YESNO | MB_ICONQUESTION,
                                );
                                if ans == IDYES {
                                    open_in_default_browser(&url);
                                }
                            }
                            DeferredDialog::UpdateUpToDate { english } => {
                                let msg = if english {
                                    format!(
                                        "You have the latest version (v{}).",
                                        env!("CARGO_PKG_VERSION")
                                    )
                                } else {
                                    format!(
                                        "Установлена последняя версия (v{}).",
                                        env!("CARGO_PKG_VERSION")
                                    )
                                };
                                let wm = to_wide(&msg);
                                let cap = to_wide("VK Tiny");
                                let _ = MessageBoxW(
                                    Some(hwnd),
                                    PCWSTR(wm.as_ptr()),
                                    PCWSTR(cap.as_ptr()),
                                    MB_OK,
                                );
                            }
                        }
                    }
                }
                None => {
                    // Never tight-repost WM_APP_WAKE (would spin 100% of a core during modal loops);
                    // arm a single 50ms retry timer so messages are never stranded when TIMER_UI_TICK is off.
                    let _ = SetTimer(Some(hwnd), TIMER_WAKE_RETRY, 50, None);
                }
            }
            LRESULT(0)
        }
        WM_APP_SHOW_INSTANCE => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.show_from_tray();
                    }
                }
            });
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            match (lparam.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP => APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            let hwnd = app.ctrl.hwnd;
                            let visible = IsWindowVisible(hwnd).as_bool()
                                && !IsIconic(hwnd).as_bool();
                            if !visible {
                                app.show_from_tray();
                            } else if app.last_tray_show.is_some_and(|t| {
                                t.elapsed() < std::time::Duration::from_millis(500)
                            }) {
                                // Ignore the second click-up from a fast double-click so it never blinks shut.
                                let _ = BringWindowToTop(hwnd);
                                let _ = SetForegroundWindow(hwnd);
                            } else {
                                app.hide_to_tray();
                            }
                        }
                    }
                }),
                WM_LBUTTONDBLCLK => APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.show_from_tray();
                        }
                    }
                }),
                WM_RBUTTONUP => {
                    let snap = APP.with(|a| {
                        a.try_borrow()
                            .ok()
                            .and_then(|b| b.as_ref().map(|app| app.tray_menu_snapshot()))
                    });
                    if let Some((h, en)) = snap {
                        open_tray_menu(h, en);
                    }
                }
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
                            HK_STOP => app.stop_playback(),
                            _ => {}
                        }
                    }
                }
            });
            LRESULT(0)
        }
        0x0011 /* WM_QUERYENDSESSION */ => LRESULT(1),
        0x0016 /* WM_ENDSESSION */ => {
            if wparam.0 != 0 {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.save_session_position();
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_COMMAND => handle_command(hwnd, wparam),
        WM_NOTIFY => handle_notify(lparam),
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TIMER_UI_TICK);
            for id in [HK_PLAY_PAUSE, HK_NEXT, HK_PREV, HK_STOP] {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
            let broadcast_rx = APP.with(|a| {
                let mut b = a.try_borrow_mut().ok()?;
                let app = b.as_mut()?;
                app.save_session_position();
                app.audio_watcher.uninstall();
                app.smtc.shutdown();
                if let Some(ref audio) = app.audio {
                    audio.stop();
                }
                app.thumb_sched.shutdown();
                thumbs::clear_ram_cache();
                app.remove_tray_icon();
                app.discord.disconnect();
                app.listenbrainz.reset();
                let mut rx_out = None;
                if app.last_broadcast_key.2 {
                    app.last_broadcast_key = (0, 0, false);
                    if let Some(c) = app.vk_client.clone() {
                        let (tx, rx) = std::sync::mpsc::channel::<()>();
                        let _ = thread::spawn(move || {
                            c.clear_broadcast_once();
                            let _ = tx.send(());
                        });
                        rx_out = Some(rx);
                    }
                }
                app.set_cover_bitmap(0, 0);
                // Detach shared image lists from all 3 ListViews before destroying handles
                // (prevents double-free / dangling handles on exit).
                for lv in [app.ctrl.listview, app.ctrl.lv_vk_search, app.ctrl.lv_queue] {
                    SendMessageW(
                        lv,
                        LVM_SETIMAGELIST_VAL,
                        Some(WPARAM(LVSIL_SMALL_VAL)),
                        Some(LPARAM(0)),
                    );
                }
                if app.two_line_himl != 0 {
                    let _ = ImageList_Destroy(app.two_line_himl);
                    app.two_line_himl = 0;
                }
                if app.one_line_himl != 0 {
                    let _ = ImageList_Destroy(app.one_line_himl);
                    app.one_line_himl = 0;
                }
                SendMessageW(
                    app.ctrl.lv_playlists,
                    LVM_SETIMAGELIST_VAL,
                    Some(WPARAM(LVSIL_SMALL_VAL)),
                    Some(LPARAM(0)),
                );
                if app.playlist_himl != 0 {
                    let _ = ImageList_Destroy(app.playlist_himl);
                    app.playlist_himl = 0;
                }
                rx_out
            });
            // Brief bounded wait so VK status clears cleanly when online without hanging offline exits.
            if let Some(rx) = broadcast_rx {
                let _ = rx.recv_timeout(std::time::Duration::from_millis(250));
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => {
            let (is_tb, is_tray_recreate) = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| {
                        let app = b.as_ref()?;
                        Some((
                            msg != 0 && msg == app.taskbar_msg,
                            msg != 0 && msg == app.taskbar_created_msg,
                        ))
                    })
                    .unwrap_or((false, false))
            });
            if is_tb {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            let playing = app.audio.as_ref().is_some_and(|e| {
                                e.state.is_playing.load(Ordering::Relaxed)
                                    && !e.state.is_paused.load(Ordering::Relaxed)
                            });
                            app.taskbar.install(hwnd, playing, app.cfg.english);
                        }
                    }
                });
                return LRESULT(0);
            }
            if is_tray_recreate {
                APP.with(|a| {
                    if let Ok(mut b) = a.try_borrow_mut() {
                        if let Some(app) = b.as_mut() {
                            app.tray_added = false;
                            let tip = app
                                .active_track()
                                .map(|t| format!("VK Tiny: {}", t.display_name()))
                                .unwrap_or_else(|| "VK Tiny".to_string());
                            app.add_tray_icon(&tip);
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
        ID_BTN_ACCOUNT => {
            let snap = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|app| app.account_menu_snapshot()))
            });
            if let Some(s) = snap {
                open_account_menu(s);
            }
        }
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
        IDM_SET_MARQUEE => {
            let res = APP.with(|a| {
                a.try_borrow_mut().ok().and_then(|mut b| {
                    let app = b.as_mut()?;
                    app.cfg.marquee_title = !app.cfg.marquee_title;
                    config::save_config(&app.cfg);
                    Some((app.ctrl.lbl_now_playing, app.cfg.marquee_title))
                })
            });
            if let Some((h, enabled)) = res {
                theme::set_marquee_enabled(enabled);
                theme::sync_marquee_timer(h);
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        IDM_SET_TWO_LINE_LISTS => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.two_line_lists = !app.cfg.two_line_lists;
                        config::save_config(&app.cfg);
                        app.apply_list_view_mode();
                    }
                }
            });
            relayout_now();
        }
        IDM_SET_LIST_COVERS => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.show_list_covers = !app.cfg.show_list_covers;
                        if app.cfg.show_list_covers && !app.cfg.two_line_lists {
                            app.cfg.two_line_lists = true;
                        }
                        if app.cfg.show_list_covers {
                            thumbs::clear_missing();
                        }
                        config::save_config(&app.cfg);
                        app.apply_list_view_mode();
                    }
                }
            });
            relayout_now();
        }
        IDM_SET_ALL_COVERS_RAM => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.all_covers_in_ram = !app.cfg.all_covers_in_ram;
                        if app.cfg.all_covers_in_ram {
                            app.cfg.two_line_lists = true;
                            app.cfg.show_list_covers = true;
                            thumbs::clear_missing();
                        }
                        config::save_config(&app.cfg);
                        app.apply_list_view_mode();
                        if !app.cfg.all_covers_in_ram {
                            trim_working_set();
                        }
                    }
                }
            });
            relayout_now();
        }
        IDM_SET_REMEMBER_SIZE => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.remember_window_size = !app.cfg.remember_window_size;
                    if app.cfg.remember_window_size {
                        app.capture_window_size();
                    }
                    config::save_config(&app.cfg);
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
        IDM_SET_DISCORD => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.discord_rpc = !app.cfg.discord_rpc;
                    config::save_config(&app.cfg);
                    if !app.cfg.discord_rpc {
                        app.discord.disconnect();
                        app.last_discord_key = (0, 0, false);
                    } else {
                        let playing = app.audio.as_ref().is_some_and(|e| {
                            e.state.is_playing.load(Ordering::Relaxed)
                                && !e.state.is_paused.load(Ordering::Relaxed)
                        });
                        app.sync_integrations(playing);
                    }
                }
            }
        }),
        IDM_SET_LISTENBRAINZ => {
            let need_dialog = APP.with(|a| {
                let Ok(mut b) = a.try_borrow_mut() else {
                    return None;
                };
                let Some(app) = b.as_mut() else {
                    return None;
                };
                if app.cfg.listenbrainz && app.lb_has_token {
                    app.cfg.listenbrainz = false;
                    app.listenbrainz.reset();
                    app.last_lb_now_key = (0, 0, 0);
                    app.lb_last_tick = None;
                    config::save_config(&app.cfg);
                    let msg = i18n::tr(app.cfg.english).lb_removed.to_string();
                    app.show_toast(msg);
                    None
                } else if app.lb_has_token {
                    if !app.listenbrainz.has_token() {
                        if let Some(tok) = config::load_listenbrainz_token() {
                            app.listenbrainz.set_token(Some(tok));
                        }
                    }
                    if app.listenbrainz.has_token() {
                        app.cfg.listenbrainz = true;
                        config::save_config(&app.cfg);
                        app.last_lb_now_key = (0, 0, 0);
                        let playing = app.audio.as_ref().is_some_and(|e| {
                            e.state.is_playing.load(Ordering::Relaxed)
                                && !e.state.is_paused.load(Ordering::Relaxed)
                        });
                        app.sync_integrations(playing);
                        let msg = i18n::tr(app.cfg.english).lb_connected.to_string();
                        app.show_toast(msg);
                        None
                    } else {
                        app.lb_has_token = false;
                        Some((app.cfg.english, false))
                    }
                } else {
                    Some((app.cfg.english, false))
                }
            });
            if let Some((en, has_tok)) = need_dialog {
                let outcome = show_listenbrainz_dialog(hwnd, en, has_tok);
                apply_listenbrainz_outcome(outcome);
            }
        }
        IDM_SET_LISTENBRAINZ_TOKEN => {
            let snap = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| b.as_ref().map(|app| (app.cfg.english, app.lb_has_token)))
            });
            if let Some((en, has_tok)) = snap {
                let outcome = show_listenbrainz_dialog(hwnd, en, has_tok);
                apply_listenbrainz_outcome(outcome);
            }
        }
        IDM_SET_VK_BROADCAST => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.vk_broadcast = !app.cfg.vk_broadcast;
                    config::save_config(&app.cfg);
                    let playing = app.audio.as_ref().is_some_and(|e| {
                        e.state.is_playing.load(Ordering::Relaxed)
                            && !e.state.is_paused.load(Ordering::Relaxed)
                    });
                    app.sync_integrations(playing);
                }
            }
        }),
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
        IDM_COL_NUM => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.show_col_num = !app.cfg.show_col_num;
                        config::save_config(&app.cfg);
                    }
                }
            });
            relayout_now();
        }
        IDM_COL_TIME => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.cfg.show_col_time = !app.cfg.show_col_time;
                        config::save_config(&app.cfg);
                    }
                }
            });
            relayout_now();
        }
        IDM_CHECK_UPDATE => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.status_override =
                        Some(i18n::tr(app.cfg.english).checking_updates.into());
                    app.status_clear_ticks = 16;
                    app.refresh_status_label();
                    app.sync_timer();
                    let hwnd_raw = app.ctrl.hwnd.0 as isize;
                    let q = app.ui_queue.clone();
                    thread::spawn(move || {
                        let res = vk_api::check_github_update(env!("CARGO_PKG_VERSION"));
                        post_ui_msg(hwnd_raw, &q, UiMsg::UpdateChecked(res, false));
                    });
                }
            }
        }),
        IDM_TRAY_LOGOUT => {
            // Cancel in-flight workers and bump cache_epoch BEFORE deleting cache on disk
            // so dying workers can never recreate files from the previous account!
            let edits_to_clear = APP.with(|a| {
                let mut b = a.try_borrow_mut().ok()?;
                let app = b.as_mut()?;
                if let Some(ref audio) = app.audio {
                    audio.stop();
                }
                app.thumb_sched.invalidate_and_cancel();
                thumbs::clear_ram_cache();
                app.last_thumb_sig = 0;
                app.playlist_load_gen = app.playlist_load_gen.wrapping_add(1);
                app.last_playlist_sync.clear();
                app.vk_search_gen = app.vk_search_gen.wrapping_add(1);
                app.vk_search_pending_query.clear();
                app.vk_search_debounce_ticks = 0;
                app.play_request_id = app.play_request_id.wrapping_add(1);
                app.active_req_atomic
                    .store(app.play_request_id, Ordering::Relaxed);
                app.current_generation = 0;
                app.audio_track_key = None;
                app.cfg.last_track_owner_id = 0;
                app.cfg.last_track_id = 0;
                app.cfg.last_position_ms = 0;
                config::save_config(&app.cfg);
                app.last_time_text.clear();
                INTERACT.with(|s| {
                    let mut st = s.get();
                    st.seek_ratio = 0.0;
                    st.last_seek_ratio = -1.0;
                    s.set(st);
                });
                let _ = InvalidateRect(Some(app.ctrl.slider_seek), None, false);
                if app.last_broadcast_key.2 {
                    app.last_broadcast_key = (0, 0, false);
                    if let Some(c) = app.vk_client.clone() {
                        let _ = thread::spawn(move || {
                            c.clear_broadcast_once();
                        });
                    }
                }
                app.discord.disconnect();
                app.listenbrainz.reset();
                app.smtc.update(None, false, false, 0, 0);
                app.last_discord_key = (0, 0, false);
                app.last_lb_now_key = (0, 0, 0);
                app.lb_last_tick = None;
                app.taskbar
                    .update_playing(app.ctrl.hwnd, false, app.cfg.english);
                app.session = None;
                app.vk_client = None;
                app.cached_all_music = None;
                app.user_library_ids.clear();
                app.user_library_ids.shrink_to_fit();
                app.current_external_track = None;
                app.session_restored = false;
                app.pending_resume_ms = None;
                app.set_cover_bitmap(0, 0);
                app.all_tracks = Arc::from([]);
                app.filtered_indices = Vec::new();
                app.vk_search_tracks = Vec::new();
                app.queue.clear_all();
                app.queue_filter_rows = None;
                app.playlists = vec![Playlist {
                    id: -1,
                    owner_id: 0,
                    access_hash: "".into(),
                    title: i18n::tr(app.cfg.english).all_music.into(),
                    is_mix: false,
                    cover_url: None,
                }];
                app.active_playlist_idx = 0;
                app.is_loading_tracks = false;
                let _ = EnableWindow(app.ctrl.btn_refresh, true);
                app.sync_playlist_list_count();
                SendMessageW(
                    app.ctrl.listview,
                    LVM_SETITEMCOUNT,
                    Some(WPARAM(0)),
                    Some(LPARAM((LVSICF_NOINVALIDATEALL | LVSICF_NOSCROLL) as isize)),
                );
                let _ = InvalidateRect(Some(app.ctrl.listview), None, false);
                app.sync_vk_search_list_count();
                app.sync_queue_list_count();
                set_text(
                    app.ctrl.lbl_now_playing,
                    if app.cfg.english {
                        "Logged out"
                    } else {
                        "Вы вышли из аккаунта"
                    },
                );
                set_text(app.ctrl.lbl_time, "0:00 / 0:00");
                let _ = InvalidateRect(Some(app.ctrl.btn_play_pause), None, false);
                let _ = InvalidateRect(Some(app.ctrl.btn_lib_action), None, false);
                app.status_override = Some(if app.cfg.english {
                    "Gear → Sign in / QR".into()
                } else {
                    "Шестерёнка → Войти / QR-код".into()
                });
                app.status_clear_ticks = 0;
                app.refresh_status_label();
                Some((app.ctrl.edit_search, app.ctrl.edit_queue_search))
            });
            config::clear_session();
            cache::clear_all();
            lyrics_view::notify_track_changed();
            // Clear search boxes AFTER dropping `APP` borrow so synchronous `EN_CHANGE` never re-enters!
            if let Some((e1, e2)) = edits_to_clear {
                set_text(e1, "");
                set_text(e2, "");
            }
            relayout_now();
            trim_working_set();
        }
        IDM_TRAY_RELOGIN => {
            let en = APP.with(|a| {
                a.try_borrow_mut()
                    .ok()
                    .and_then(|mut b| {
                        let app = b.as_mut()?;
                        app.show_from_tray();
                        Some(app.cfg.english)
                    })
                    .unwrap_or(false)
            });
            let apply_session = |sess: SessionData| {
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
            };
            match qr_dialog::show_qr_login_dialog(hwnd, en) {
                qr_dialog::QrDialogOutcome::Session(sess) => apply_session(sess),
                qr_dialog::QrDialogOutcome::UseCookies => {
                    if let Some(raw) = show_cookie_input_dialog(hwnd, en) {
                        let sess = SessionData::from_raw_cookie_input(&raw);
                        if sess.is_valid() {
                            apply_session(sess);
                        } else {
                            show_error(hwnd, i18n::tr(en).bad_cookie_err);
                        }
                    }
                }
                qr_dialog::QrDialogOutcome::Cancelled => {}
            }
        }
        ID_BTN_REFRESH => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.start_load_all(true);
                }
            }
        }),
        ID_BTN_SHUFFLE_ALL | IDM_ACT_SHUFFLE_ALL => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.shuffle_all_and_play();
                }
            }
        }),
        ID_EDIT_SEARCH if notif == EN_CHANGE as usize => {
            thread_local! {
                static PREV_SEARCH_EMPTY: Cell<bool> = const { Cell::new(true) };
            }
            let need_relayout = APP.with(|a| {
                a.try_borrow_mut().ok().and_then(|mut b| {
                    let app = b.as_mut()?;
                    app.apply_filter();
                    let empty = GetWindowTextLengthW(app.ctrl.edit_search) == 0;
                    Some(PREV_SEARCH_EMPTY.with(|c| {
                        let changed = c.get() != empty;
                        c.set(empty);
                        changed
                    }))
                })
            });
            if need_relayout == Some(true) {
                relayout_now();
            }
        }
        ID_EDIT_QUEUE_SEARCH if notif == EN_CHANGE as usize => {
            thread_local! {
                static PREV_Q_EMPTY: Cell<bool> = const { Cell::new(true) };
            }
            let need_relayout = APP.with(|a| {
                a.try_borrow_mut().ok().and_then(|mut b| {
                    let app = b.as_mut()?;
                    app.apply_queue_filter();
                    let empty = GetWindowTextLengthW(app.ctrl.edit_queue_search) == 0;
                    Some(PREV_Q_EMPTY.with(|c| {
                        let changed = c.get() != empty;
                        c.set(empty);
                        changed
                    }))
                })
            });
            if need_relayout == Some(true) {
                relayout_now();
            }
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
        x if x == smtc::IDM_SMTC_PLAY => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    let is_paused = app.audio.as_ref().is_some_and(|e| {
                        !e.state.is_playing.load(Ordering::Relaxed)
                            || e.state.is_paused.load(Ordering::Relaxed)
                    });
                    if is_paused {
                        app.toggle_play_pause();
                    }
                }
            }
        }),
        x if x == smtc::IDM_SMTC_PAUSE => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    let is_playing = app.audio.as_ref().is_some_and(|e| {
                        e.state.is_playing.load(Ordering::Relaxed)
                            && !e.state.is_paused.load(Ordering::Relaxed)
                    });
                    if is_playing {
                        app.toggle_play_pause();
                    }
                }
            }
        }),
        x if x == smtc::IDM_SMTC_STOP => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.stop_playback();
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
                    app.prefetched_for_gen = 0;
                    app.sync_queue_list_count();
                    let _ = InvalidateRect(Some(app.ctrl.btn_shuffle), None, false);
                }
            }
        }),
        ID_BTN_REPEAT => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    app.cfg.repeat_mode = app.cfg.repeat_mode.cycle();
                    app.prefetched_for_gen = 0;
                    config::save_config(&app.cfg);
                    let _ = InvalidateRect(Some(app.ctrl.btn_repeat), None, false);
                }
            }
        }),
        ID_BTN_EQ => eq_dialog::open(hwnd),
        ID_BTN_LYRICS => {
            APP.with(|a| {
                if let Ok(mut b) = a.try_borrow_mut() {
                    if let Some(app) = b.as_mut() {
                        app.lyrics_open = !app.lyrics_open;
                        let _ = InvalidateRect(Some(app.ctrl.btn_lyrics), None, false);
                    }
                }
            });
            relayout_now();
        }
        ID_BTN_MY_MUSIC => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    if let Some(idx) = app.playlists.iter().position(|p| p.id == -1) {
                        app.select_playlist(idx, notif == 5 /* BN_DBLCLK */);
                    }
                }
            }
        }),
        ID_BTN_LIB_ACTION => {
            // Prepare data and DROP `APP` borrow BEFORE calling `MessageBoxW` so `draw_dark_button`
            // never hits a RefCell borrow failure (which flipped the trash icon to '+' on Cancel!).
            let prepared = APP.with(|a| {
                a.try_borrow()
                    .ok()
                    .and_then(|b| {
                        let app = b.as_ref()?;
                        Some((app.prepare_library_action()?, app.cfg.english))
                    })
            });
            if let Some(((owner_hwnd, client, track, in_lib, q), en)) = prepared {
                if in_lib {
                    let s = i18n::tr(en);
                    let msg = to_wide(&format!(
                        "{}\n\n{}",
                        s.confirm_delete_prefix,
                        track.display_name()
                    ));
                    let cap = to_wide(s.confirm_delete_title);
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
                    if let Ok(btn) = GetDlgItem(Some(owner_hwnd), ID_BTN_LIB_ACTION as i32) {
                        let _ = InvalidateRect(Some(btn), None, false);
                    }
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
        ID_BTN_TRAY | IDM_ACT_HIDE_TO_TRAY => APP.with(|a| {
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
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
            if let Ok(mut b) = a.try_borrow_mut() {
                if let Some(app) = b.as_mut() {
                    if IsWindowVisible(app.ctrl.hwnd).as_bool()
                        && !IsIconic(app.ctrl.hwnd).as_bool()
                    {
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

/// Intercepts dragging the vertical scrollbar thumb on ListViews so moving the cursor
unsafe fn scroll_lv_to(hwnd: HWND, target_pos: i32) {
    const LVM_GETTOPINDEX: u32 = 0x1027;
    const LVM_SCROLL: u32 = 0x1014;
    const LVM_GETITEMRECT: u32 = 0x100E;
    let cur_top = SendMessageW(hwnd, LVM_GETTOPINDEX, None, None).0 as i32;
    if target_pos == cur_top {
        return;
    }
    let mut irc = RECT::default();
    let row_h = if SendMessageW(
        hwnd,
        LVM_GETITEMRECT,
        Some(WPARAM(cur_top.max(0) as usize)),
        Some(LPARAM(&mut irc as *mut _ as isize)),
    )
    .0 != 0
        && irc.bottom > irc.top
    {
        irc.bottom - irc.top
    } else if theme::is_two_line_lists() {
        dpi_scale(TWO_LINE_ROW_H, current_dpi())
    } else {
        dpi_scale(ONE_LINE_ROW_H, current_dpi())
    };
    let dy = (target_pos - cur_top).saturating_mul(row_h);
    SendMessageW(hwnd, LVM_SCROLL, Some(WPARAM(0)), Some(LPARAM(dy as isize)));
    if theme::is_two_line_lists() && theme::is_list_covers() {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Intercepts clicking/dragging anywhere on the ListView vertical scrollbar track (between arrows)
/// so even a tiny 8px thumb on 3,000+ tracks is effortless to grab and dragging outside the narrow
/// scrollbar NEVER triggers Windows' rubber-band snap-back.
unsafe fn try_handle_vscroll_thumb_drag(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetScrollBarInfo, GetScrollInfo, OBJID_VSCROLL, SB_VERT, SCROLLBARINFO,
        SCROLLINFO, SIF_ALL,
    };
    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
    const HTVSCROLL: usize = 7;

    let hwnd_raw = hwnd.0 as isize;
    match msg {
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam.0 == HTVSCROLL => {
            let mut sbi = SCROLLBARINFO {
                cbSize: std::mem::size_of::<SCROLLBARINFO>() as u32,
                ..Default::default()
            };
            if GetScrollBarInfo(hwnd, OBJID_VSCROLL, &mut sbi).is_err() {
                return None;
            }
            let mut si = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                ..Default::default()
            };
            if GetScrollInfo(hwnd, SB_VERT, &mut si).is_err() {
                return None;
            }
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let track_top = sbi.rcScrollBar.top + sbi.dxyLineButton;
            let track_bottom = sbi.rcScrollBar.bottom - sbi.dxyLineButton;
            if y < track_top || y > track_bottom {
                return None; // Top/bottom arrow buttons -> let default scrollbar handle it.
            }
            let thumb_top = sbi.rcScrollBar.top + sbi.xyThumbTop;
            let thumb_bottom = sbi.rcScrollBar.top + sbi.xyThumbBottom;
            let thumb_h = (sbi.xyThumbBottom - sbi.xyThumbTop).max(1);
            let travel = (track_bottom - track_top - thumb_h).max(1);
            let max_pos = (si.nMax - si.nPage as i32 + 1).max(0);
            if max_pos <= 0 {
                return None;
            }
            let on_thumb = y >= thumb_top - 4 && y <= thumb_bottom + 4;
            let grab_offset_y = if on_thumb {
                (y - thumb_top).clamp(0, thumb_h)
            } else {
                // Click anywhere on the track: jump thumb center immediately and keep dragging!
                let ratio = ((y - thumb_h / 2 - track_top) as f64 / travel as f64).clamp(0.0, 1.0);
                let target_pos = (ratio * max_pos as f64).round() as i32;
                scroll_lv_to(hwnd, target_pos);
                thumb_h / 2
            };
            let _ = SetFocus(Some(hwnd));
            SetCapture(hwnd);
            VSCROLL_DRAG.with(|c| {
                c.set(Some(VScrollDrag {
                    hwnd: hwnd_raw,
                    grab_offset_y,
                    track_top,
                    travel,
                    max_pos,
                }));
            });
            Some(LRESULT(0))
        }
        WM_MOUSEMOVE => {
            let d = VSCROLL_DRAG.with(|c| c.get())?;
            if d.hwnd != hwnd_raw {
                return None;
            }
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                let ratio = ((pt.y - d.grab_offset_y - d.track_top) as f64 / d.travel as f64)
                    .clamp(0.0, 1.0);
                let target_pos = (ratio * d.max_pos as f64).round() as i32;
                scroll_lv_to(hwnd, target_pos);
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let d = VSCROLL_DRAG.with(|c| c.get())?;
            if d.hwnd != hwnd_raw {
                return None;
            }
            VSCROLL_DRAG.with(|c| c.set(None));
            if msg == WM_LBUTTONUP {
                let _ = ReleaseCapture();
            }
            let _ = InvalidateRect(Some(hwnd), None, false);
            Some(LRESULT(0))
        }
        _ => None,
    }
}

unsafe extern "system" fn track_lv_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = try_handle_vscroll_thumb_drag(hwnd, msg, wparam, lparam) {
        return res;
    }
    let orig = TRACK_LV_ORIG_PROC.with(|p| p.get());
    let res = CallWindowProcW(orig, hwnd, msg, wparam, lparam);
    if (msg == 0x0115 || msg == 0x020A) && theme::is_two_line_lists() && theme::is_list_covers() {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
    res
}

unsafe extern "system" fn queue_lv_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(res) = try_handle_vscroll_thumb_drag(hwnd, msg, wparam, lparam) {
        return res;
    }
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
        0x0115 /* WM_VSCROLL */ | 0x020A /* WM_MOUSEWHEEL */ => {
            let res = call_orig();
            // Full repaint only when 2-line covers are active (avoids partial-row blit artifacts at y=0)
            if theme::is_two_line_lists() && theme::is_list_covers() {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            return res;
        }
        WM_LBUTTONDOWN => {
            let _ = SetFocus(Some(hwnd));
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
    if di.item.pszText.is_null() || di.item.cchTextMax <= 0 {
        return;
    }
    let dst = std::slice::from_raw_parts_mut(di.item.pszText.0, di.item.cchTextMax as usize);
    write_wide_fixed(dst, text);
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
                            if let Some(hdr_kind) = app.sidebar_header_at(row) {
                                let s = i18n::tr(app.cfg.english);
                                return Some(match hdr_kind {
                                    SidebarRow::PlaylistsHeader => s.playlists.to_string(),
                                    SidebarRow::ForYouHeader => s.for_you.to_string(),
                                    SidebarRow::Playlist(_) => String::new(),
                                });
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
                let is_activate = hdr.code == LVN_ITEMACTIVATE;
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
                                    app.select_playlist(pidx, is_activate);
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
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize | CDRF_NOTIFYPOSTPAINT_VAL);
                }
                if cd.nmcd.dwDrawStage.0 == CDDS_POSTPAINT_VAL {
                    theme::clear_listview_postpaint(cd.nmcd.hdc, hdr.hwndFrom, true);
                    return LRESULT(0);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let mut cli = RECT::default();
                    let _ = GetClientRect(hdr.hwndFrom, &mut cli);
                    let rc = RECT {
                        left: 0,
                        top: cd.nmcd.rc.top,
                        right: if cli.right > 0 { cli.right } else { cd.nmcd.rc.right },
                        bottom: cd.nmcd.rc.bottom,
                    };
                    let pal = THEME.with(|t| t.get().palette);
                    let painted = APP.with(|a| {
                        let Ok(b) = a.try_borrow() else {
                            return false;
                        };
                        let Some(app) = b.as_ref() else {
                            return true;
                        };
                        if let Some(hdr_kind) = app.sidebar_header_at(row) {
                            let s = i18n::tr(app.cfg.english);
                            let label = match hdr_kind {
                                SidebarRow::PlaylistsHeader => s.playlists,
                                SidebarRow::ForYouHeader => s.for_you,
                                SidebarRow::Playlist(_) => "",
                            };
                            theme::paint_sidebar_header_row(cd.nmcd.hdc, &rc, label);
                            return true;
                        }
                        if let Some(pidx) = app.sidebar_playlist_at(row) {
                            if let Some(pl) = app.playlists.get(pidx) {
                                let is_active = app.active_playlist_idx == pidx;
                                let mix = pl.is_mix || pl.id == -2;
                                let icon_kind = if pl.id == -1 {
                                    theme::PlaylistIconKind::AllMusic
                                } else if mix {
                                    theme::PlaylistIconKind::Mix
                                } else {
                                    theme::PlaylistIconKind::Playlist
                                };
                                let title = if pl.id == -1 {
                                    i18n::tr(app.cfg.english).all_music
                                } else {
                                    pl.title.as_ref()
                                };
                                let (pill, fg) = if is_active {
                                    (RowPill::AccentRow, pal.accent_txt)
                                } else if mix {
                                    (RowPill::None, CLR_MANUAL_Q_TXT)
                                } else {
                                    (RowPill::None, CLR_TEXT)
                                };
                                let thumb_key = pl
                                    .cover_url
                                    .as_deref()
                                    .filter(|u| !u.is_empty())
                                    .map(|_| thumbs::playlist_thumb_key(pl.owner_id, pl.id));
                                theme::paint_rounded_playlist_row(
                                    cd.nmcd.hdc,
                                    &rc,
                                    pill,
                                    fg,
                                    icon_kind,
                                    thumb_key,
                                    title,
                                );
                            }
                        }
                        true
                    });
                    if !painted {
                        if !REPAINT_DEFERRED.with(|f| f.replace(true)) {
                            let mh = THEME.with(|t| t.get().main_hwnd);
                            let _ = PostMessageW(Some(mh), WM_APP_REPAINT_LISTS, WPARAM(0), LPARAM(0));
                        }
                    }
                    return LRESULT(CDRF_SKIPDEFAULT_VAL);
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
                            let is_cur = app.current_external_track.is_none()
                                && app.queue.current() == Some(tidx);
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
                    // Auto-widen `#` from 30px -> 42px ONLY when track list row 1000+ is visible.
                    let th = THEME.with(|t| t.get());
                    if hdr.hwndFrom == th.lv_tracks {
                        let (cur_num, col_num_auto) = INTERACT.with(|s| {
                            let st = s.get();
                            (st.col_widths[0], st.col_num_auto)
                        });
                        if cur_num > 0 && col_num_auto {
                            let mut cli = RECT::default();
                            let _ = GetClientRect(hdr.hwndFrom, &mut cli);
                            let avail = cli.right.max(0);
                            let total = SendMessageW(
                                hdr.hwndFrom,
                                0x1004, // LVM_GETITEMCOUNT
                                None,
                                None,
                            )
                            .0
                            .max(0);
                            let top = SendMessageW(hdr.hwndFrom, LVM_GETTOPINDEX_VAL, None, None)
                                .0
                                .max(0);
                            let page = SendMessageW(hdr.hwndFrom, LVM_GETCOUNTPERPAGE, None, None)
                                .0
                                .max(1);
                            let dpi = current_dpi();
                            let threshold = dpi_scale(42, dpi);
                            let want_num = if (top + page).min(total) >= 1000 {
                                threshold
                            } else {
                                dpi_scale(30, dpi)
                            };
                            // Threshold `>= 200` (scaled) ensures `col_num` is never clamped below `threshold`.
                            if avail >= dpi_scale(200, dpi)
                                && (cur_num >= threshold) != (want_num >= threshold)
                            {
                                let _ = PostMessageW(
                                    Some(th.main_hwnd),
                                    WM_APP_RELAYOUT,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize | CDRF_NOTIFYPOSTPAINT_VAL);
                }
                if cd.nmcd.dwDrawStage.0 == CDDS_POSTPAINT_VAL {
                    theme::clear_listview_postpaint(cd.nmcd.hdc, hdr.hwndFrom, false);
                    return LRESULT(0);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let cols = INTERACT.with(|s| s.get().col_widths);
                    let pal = THEME.with(|t| t.get().palette);
                    let mut cli = RECT::default();
                    let _ = GetClientRect(hdr.hwndFrom, &mut cli);
                    let rc = RECT {
                        left: 0,
                        top: cd.nmcd.rc.top,
                        right: if cli.right > 0 { cli.right } else { cd.nmcd.rc.right },
                        bottom: cd.nmcd.rc.bottom,
                    };
                    let painted = APP.with(|a| {
                        let Ok(b) = a.try_borrow() else {
                            return false;
                        };
                        let Some(app) = b.as_ref() else {
                            return true;
                        };
                        if let Some(&tidx) = app.filtered_indices.get(row) {
                            if let Some(t) = app.all_tracks.get(tidx) {
                                let is_cur = app.current_external_track.is_none()
                                    && app.queue.current() == Some(tidx);
                                let is_paused = app.audio.as_ref().is_some_and(|e| {
                                    e.state.is_paused.load(Ordering::Relaxed)
                                });
                                let mut num_buf = [0u8; 20];
                                let mut dur_buf = [0u8; 16];
                                let col0 = if is_cur {
                                    if is_paused { "||" } else { "▶" }
                                } else {
                                    fmt_usize_buf(row + 1, &mut num_buf)
                                };
                                let col3 = fmt_dur_buf(t.duration, &mut dur_buf);
                                let (pill, fg) = if is_cur {
                                    (RowPill::AccentRow, pal.accent_txt)
                                } else {
                                    (RowPill::None, CLR_TEXT)
                                };
                                if theme::is_two_line_lists() {
                                    let thumb_key = theme::is_list_covers()
                                        .then_some((t.owner_id, t.id));
                                    theme::paint_rounded_two_line_track_row(
                                        cd.nmcd.hdc,
                                        &rc,
                                        cols,
                                        pill,
                                        fg,
                                        col0,
                                        t.title.as_ref(),
                                        t.artist.as_ref(),
                                        col3,
                                        thumb_key,
                                    );
                                } else {
                                    theme::paint_rounded_track_row(
                                        cd.nmcd.hdc,
                                        &rc,
                                        cols,
                                        pill,
                                        fg,
                                        [col0, t.artist.as_ref(), t.title.as_ref(), col3],
                                    );
                                }
                            }
                        }
                        true
                    });
                    if !painted {
                        if !REPAINT_DEFERRED.with(|f| f.replace(true)) {
                            let mh = THEME.with(|t| t.get().main_hwnd);
                            let _ = PostMessageW(Some(mh), WM_APP_REPAINT_LISTS, WPARAM(0), LPARAM(0));
                        }
                    }
                    return LRESULT(CDRF_SKIPDEFAULT_VAL);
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
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize | CDRF_NOTIFYPOSTPAINT_VAL);
                }
                if cd.nmcd.dwDrawStage.0 == CDDS_POSTPAINT_VAL {
                    theme::clear_listview_postpaint(cd.nmcd.hdc, hdr.hwndFrom, true);
                    return LRESULT(0);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let drag_row = INTERACT.with(|s| s.get().q_drag_row);
                    let pal = THEME.with(|t| t.get().palette);
                    let mut cli = RECT::default();
                    let _ = GetClientRect(hdr.hwndFrom, &mut cli);
                    let rc = RECT {
                        left: 0,
                        top: cd.nmcd.rc.top,
                        right: if cli.right > 0 { cli.right } else { cd.nmcd.rc.right },
                        bottom: cd.nmcd.rc.bottom,
                    };
                    let two_line = theme::is_two_line_lists();
                    let painted = APP.with(|a| {
                        let Ok(b) = a.try_borrow() else {
                            return false;
                        };
                        let Some(app) = b.as_ref() else {
                            theme::paint_rounded_single_row(
                                cd.nmcd.hdc,
                                &rc,
                                RowPill::None,
                                CLR_TEXT,
                                "",
                            );
                            return true;
                        };
                        let Some(real_row) = app.queue_real_row(row) else {
                            theme::paint_rounded_single_row(
                                cd.nmcd.hdc,
                                &rc,
                                RowPill::None,
                                CLR_TEXT,
                                "",
                            );
                            return true;
                        };
                        let Some((tidx, kind)) = app.queue.display_item_at(real_row) else {
                            theme::paint_rounded_single_row(
                                cd.nmcd.hdc,
                                &rc,
                                RowPill::None,
                                CLR_TEXT,
                                "",
                            );
                            return true;
                        };
                        let Some(t) = app.all_tracks.get(tidx) else {
                            theme::paint_rounded_single_row(
                                cd.nmcd.hdc,
                                &rc,
                                RowPill::None,
                                CLR_TEXT,
                                "",
                            );
                            return true;
                        };
                        let is_ext = app.current_external_track.is_some();
                        let is_drag = drag_row >= 0 && drag_row as usize == row;
                        let (pill, fg) = if is_drag {
                            (RowPill::DragActive, CLR_TEXT)
                        } else {
                            match kind {
                                QueueItemKind::Current if !is_ext => {
                                    (RowPill::AccentRow, pal.accent_txt)
                                }
                                QueueItemKind::Played => (RowPill::None, CLR_MUTED),
                                QueueItemKind::Manual => (RowPill::None, CLR_MANUAL_Q_TXT),
                                QueueItemKind::Current | QueueItemKind::Auto => {
                                    (RowPill::None, CLR_TEXT)
                                }
                            }
                        };
                        use std::fmt::Write as _;
                        thread_local! {
                            static Q_TOP_BUF: RefCell<String> = const { RefCell::new(String::new()) };
                        }
                        Q_TOP_BUF.with(|c| {
                            let mut s = c.borrow_mut();
                            s.clear();
                            let _ = match kind {
                                QueueItemKind::Current if !is_ext => {
                                    let is_paused = app.audio.as_ref().is_some_and(|e| {
                                        e.state.is_paused.load(Ordering::Relaxed)
                                    });
                                    let sym = if is_paused { "||" } else { "▶" };
                                    if two_line {
                                        write!(s, "{}. {sym} {}", real_row + 1, t.title)
                                    } else {
                                        write!(s, "{}. {sym} {} — {}", real_row + 1, t.artist, t.title)
                                    }
                                }
                                QueueItemKind::Manual => {
                                    if two_line {
                                        write!(s, "{}. + {}", real_row + 1, t.title)
                                    } else {
                                        write!(s, "{}. + {} — {}", real_row + 1, t.artist, t.title)
                                    }
                                }
                                QueueItemKind::Current
                                | QueueItemKind::Played
                                | QueueItemKind::Auto => {
                                    if two_line {
                                        write!(s, "{}. {}", real_row + 1, t.title)
                                    } else {
                                        write!(s, "{}. {} — {}", real_row + 1, t.artist, t.title)
                                    }
                                }
                            };
                            if two_line {
                                let thumb_key = theme::is_list_covers().then_some((t.owner_id, t.id));
                                theme::paint_rounded_two_line_single_row(
                                    cd.nmcd.hdc,
                                    &rc,
                                    pill,
                                    fg,
                                    &s,
                                    &t.artist,
                                    thumb_key,
                                );
                            } else {
                                theme::paint_rounded_single_row(cd.nmcd.hdc, &rc, pill, fg, &s);
                            }
                        });
                        true
                    });
                    if !painted {
                        // `APP` was momentarily borrowed — defer repaint after borrow drops (no WM_PAINT spin-loop!).
                        if !REPAINT_DEFERRED.with(|f| f.replace(true)) {
                            let mh = THEME.with(|t| t.get().main_hwnd);
                            let _ = PostMessageW(Some(mh), WM_APP_REPAINT_LISTS, WPARAM(0), LPARAM(0));
                        }
                    }
                    return LRESULT(CDRF_SKIPDEFAULT_VAL);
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
                    return LRESULT(CDRF_NOTIFYITEMDRAW as isize | CDRF_NOTIFYPOSTPAINT_VAL);
                }
                if cd.nmcd.dwDrawStage.0 == CDDS_POSTPAINT_VAL {
                    theme::clear_listview_postpaint(cd.nmcd.hdc, hdr.hwndFrom, false);
                    return LRESULT(0);
                }
                if cd.nmcd.dwDrawStage == CDDS_ITEMPREPAINT {
                    let row = cd.nmcd.dwItemSpec;
                    let cols = INTERACT.with(|s| s.get().col_widths);
                    let pal = THEME.with(|t| t.get().palette);
                    let mut cli = RECT::default();
                    let _ = GetClientRect(hdr.hwndFrom, &mut cli);
                    let rc = RECT {
                        left: 0,
                        top: cd.nmcd.rc.top,
                        right: if cli.right > 0 { cli.right } else { cd.nmcd.rc.right },
                        bottom: cd.nmcd.rc.bottom,
                    };
                    let painted = APP.with(|a| {
                        let Ok(b) = a.try_borrow() else {
                            return false;
                        };
                        let Some(app) = b.as_ref() else {
                            return true;
                        };
                        if let Some(t) = app.vk_search_tracks.get(row) {
                            let is_cur = app
                                .current_external_track
                                .as_ref()
                                .is_some_and(|e| e.owner_id == t.owner_id && e.id == t.id);
                            let is_paused = app
                                .audio
                                .as_ref()
                                .is_some_and(|e| e.state.is_paused.load(Ordering::Relaxed));
                            let mut num_buf = [0u8; 20];
                            let mut dur_buf = [0u8; 16];
                            let col0 = if is_cur {
                                if is_paused { "||" } else { "▶" }
                            } else {
                                fmt_usize_buf(row + 1, &mut num_buf)
                            };
                            let col3 = fmt_dur_buf(t.duration, &mut dur_buf);
                            let (pill, fg) = if is_cur {
                                (RowPill::AccentRow, pal.accent_txt)
                            } else {
                                (RowPill::None, CLR_TEXT)
                            };
                            if theme::is_two_line_lists() {
                                let thumb_key = theme::is_list_covers()
                                    .then_some((t.owner_id, t.id));
                                theme::paint_rounded_two_line_track_row(
                                    cd.nmcd.hdc,
                                    &rc,
                                    cols,
                                    pill,
                                    fg,
                                    col0,
                                    t.title.as_ref(),
                                    t.artist.as_ref(),
                                    col3,
                                    thumb_key,
                                );
                            } else {
                                theme::paint_rounded_track_row(
                                    cd.nmcd.hdc,
                                    &rc,
                                    cols,
                                    pill,
                                    fg,
                                    [col0, t.artist.as_ref(), t.title.as_ref(), col3],
                                );
                            }
                        }
                        true
                    });
                    if !painted {
                        if !REPAINT_DEFERRED.with(|f| f.replace(true)) {
                            let mh = THEME.with(|t| t.get().main_hwnd);
                            let _ = PostMessageW(Some(mh), WM_APP_REPAINT_LISTS, WPARAM(0), LPARAM(0));
                        }
                    }
                    return LRESULT(CDRF_SKIPDEFAULT_VAL);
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
    show_error_box(hwnd, "VK Tiny", text);
}

fn prompt_save_mp3_dialog(owner: HWND, suggested_name: &str) -> Option<std::path::PathBuf> {
    let mut clean: String = suggested_name
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .take(120)
        .collect();
    while clean.ends_with('.') || clean.ends_with(' ') {
        clean.pop();
    }
    let upper = clean.to_ascii_uppercase();
    let is_reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    );
    if clean.is_empty() || is_reserved {
        clean = "track".to_string();
    }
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
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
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

fn show_cookie_input_dialog(owner: HWND, english: bool) -> Option<String> {
    COOKIE_DLG_RESULT.with(|r| *r.borrow_mut() = None);
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let cls = w!("VkMusicCookieF12DlgClass");
    let theme = THEME.with(|t| t.get());
    let s = i18n::tr(english);

    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(cookie_dlg_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: theme.brush_bg,
            lpszClassName: cls,
            ..Default::default()
        });

        let dpi = current_dpi();
        let sc = |v: i32| dpi_scale(v, dpi);
        let dlg_w = sc(600);
        let dlg_h = sc(315);
        let (dx, dy) = clamp_dialog_pos(owner, dlg_w, dlg_h);

        let w_title = to_wide(s.cookie_dlg_title);
        let dlg = CreateWindowExW(
            Default::default(),
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            dx,
            dy,
            dlg_w,
            dlg_h,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        apply_dark_titlebar(dlg);

        let mut cli = RECT::default();
        let _ = GetClientRect(dlg, &mut cli);
        let cw = (cli.right - cli.left).max(sc(520));
        let ch = (cli.bottom - cli.top).max(sc(240));
        let pad = sc(14);
        let inner_w = cw - pad * 2;

        let font = theme.font_normal;
        let mut help_txt = to_wide(s.cookie_dlg_help);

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
        let lbl_h = (text_rc.bottom - text_rc.top + sc(6)).max(sc(80));
        let btn_h = sc(30);
        let btn_y = ch - pad - btn_h;
        let edit_y = sc(12) + lbl_h + sc(10);
        let edit_h = (btn_y - sc(12) - edit_y).max(sc(76));

        let lbl = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(help_txt.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            sc(12),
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

        let w_open = to_wide(s.cookie_dlg_open_vk);
        let w_ok = to_wide(s.cookie_dlg_ok);
        let w_cancel = to_wide(s.cookie_dlg_cancel);

        let btn_open = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_open.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad,
            btn_y,
            sc(120),
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_OPEN_VK as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_w = sc(92);
        let btn_cancel_x = cw - pad - btn_w;
        let btn_ok_x = btn_cancel_x - sc(8) - btn_w;

        let btn_ok = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_ok.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_ok_x,
            btn_y,
            btn_w,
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
            PCWSTR(w_cancel.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_cancel_x,
            btn_y,
            btn_w,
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
        let _ = SetFocus(Some(edit));
        let mut msg = MSG::default();
        while IsWindow(Some(dlg)).as_bool() {
            let gm = GetMessageW(&mut msg, None, 0, 0);
            if gm.0 <= 0 {
                if msg.message == WM_QUIT {
                    let _ = DestroyWindow(dlg);
                    PostQuitMessage(msg.wParam.0 as i32);
                }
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
            } else if id == ID_DLG_COOKIE_CANCEL || id == 2 /* IDCANCEL (Esc) */ {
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

enum LbDlgOutcome {
    Save(String, String),
    Remove,
    Cancel,
}

fn apply_listenbrainz_outcome(outcome: LbDlgOutcome) {
    APP.with(|a| {
        if let Ok(mut b) = a.try_borrow_mut() {
            if let Some(app) = b.as_mut() {
                match outcome {
                    LbDlgOutcome::Save(token, user) => {
                        if let Err(err) = config::save_listenbrainz_token(&token) {
                            let en = app.cfg.english;
                            let title = i18n::tr(en).lb_dlg_title;
                            drop(b);
                            show_error_box(hwnd_main_safe(), title, &err);
                            return;
                        }
                        app.listenbrainz.set_token(Some(token));
                        app.lb_has_token = true;
                        app.cfg.listenbrainz = true;
                        app.last_lb_now_key = (0, 0, 0);
                        app.lb_play_gen = 0;
                        app.lb_played_ms = 0;
                        app.lb_last_tick = None;
                        config::save_config(&app.cfg);
                        let playing = app.audio.as_ref().is_some_and(|e| {
                            e.state.is_playing.load(Ordering::Relaxed)
                                && !e.state.is_paused.load(Ordering::Relaxed)
                        });
                        app.sync_integrations(playing);
                        let prefix = i18n::tr(app.cfg.english).lb_connected;
                        app.show_toast(format!("{prefix}: {user}"));
                    }
                    LbDlgOutcome::Remove => {
                        config::clear_listenbrainz_token();
                        app.listenbrainz.set_token(None);
                        app.lb_has_token = false;
                        app.cfg.listenbrainz = false;
                        app.last_lb_now_key = (0, 0, 0);
                        app.lb_last_tick = None;
                        config::save_config(&app.cfg);
                        let msg = i18n::tr(app.cfg.english).lb_removed.to_string();
                        app.show_toast(msg);
                    }
                    LbDlgOutcome::Cancel => {}
                }
            }
        }
    });
}

fn hwnd_main_safe() -> HWND {
    THEME.with(|t| t.get().main_hwnd)
}

fn show_error_box(owner: HWND, title: &str, msg: &str) {
    let wt = to_wide(title);
    let wm = to_wide(msg);
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(wm.as_ptr()),
            PCWSTR(wt.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR
                | windows::Win32::UI::WindowsAndMessaging::MB_OK,
        );
    }
}

fn show_listenbrainz_dialog(owner: HWND, english: bool, has_existing: bool) -> LbDlgOutcome {
    LB_DLG_RESULT.with(|r| *r.borrow_mut() = LbDlgOutcome::Cancel);
    LB_DLG_EN.with(|e| e.set(english));
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let cls = w!("VkMusicListenBrainzDlgClass");
    let theme = THEME.with(|t| t.get());
    let s = i18n::tr(english);

    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(lb_dlg_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: theme.brush_bg,
            lpszClassName: cls,
            ..Default::default()
        });

        let dpi = current_dpi();
        let sc = |v: i32| dpi_scale(v, dpi);
        let dlg_w = sc(500);
        let dlg_h = sc(if has_existing { 210 } else { 235 });
        let (dx, dy) = clamp_dialog_pos(owner, dlg_w, dlg_h);

        let w_title = to_wide(s.lb_dlg_title);
        let dlg = match CreateWindowExW(
            Default::default(),
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            dx,
            dy,
            dlg_w,
            dlg_h,
            Some(owner),
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return LbDlgOutcome::Cancel,
        };

        apply_dark_titlebar(dlg);

        let mut cli = RECT::default();
        let _ = GetClientRect(dlg, &mut cli);
        let cw = (cli.right - cli.left).max(sc(420));
        let ch = (cli.bottom - cli.top).max(sc(150));
        let pad = sc(14);
        let inner_w = cw - pad * 2;
        let font = theme.font_normal;
        let help_str = if has_existing {
            s.lb_dlg_help_edit
        } else {
            s.lb_dlg_help_new
        };
        let mut help_txt = to_wide(help_str);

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
        let lbl_h = (text_rc.bottom - text_rc.top + sc(4)).max(sc(44));
        let btn_h = sc(30);
        let btn_y = ch - pad - btn_h;
        let edit_y = sc(12) + lbl_h + sc(10);
        let edit_h = sc(26);

        let lbl = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(help_txt.as_ptr()),
            WS_CHILD | WS_VISIBLE,
            pad,
            sc(12),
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
                | WINDOW_STYLE(0x0080 /* ES_AUTOHSCROLL */ | 0x0020 /* ES_PASSWORD */),
            pad,
            edit_y,
            inner_w,
            edit_h,
            Some(dlg),
            Some(HMENU(ID_DLG_LB_EDIT as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let w_open = to_wide(s.lb_dlg_open);
        let w_ok = to_wide(s.lb_dlg_ok);
        let w_remove = to_wide(s.lb_dlg_remove);
        let w_cancel = to_wide(s.lb_dlg_cancel);

        let btn_open = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_open.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad,
            btn_y,
            sc(136),
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_LB_OPEN as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_cancel_w = sc(86);
        let btn_ok_w = sc(92);
        let btn_cancel_x = cw - pad - btn_cancel_w;
        let btn_ok_x = btn_cancel_x - sc(8) - btn_ok_w;

        let btn_remove = if has_existing {
            CreateWindowExW(
                Default::default(),
                w!("BUTTON"),
                PCWSTR(w_remove.as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                pad + sc(144),
                btn_y,
                sc(84),
                btn_h,
                Some(dlg),
                Some(HMENU(ID_DLG_LB_REMOVE as *mut _)),
                Some(hinst),
                None,
            )
            .unwrap_or_default()
        } else {
            HWND::default()
        };

        let btn_ok = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_ok.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_ok_x,
            btn_y,
            btn_ok_w,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_LB_OK as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_cancel = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_cancel.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            btn_cancel_x,
            btn_y,
            btn_cancel_w,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_DLG_LB_CANCEL as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        for h in [lbl, edit, btn_open, btn_ok, btn_cancel] {
            SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        if !btn_remove.is_invalid() {
            SendMessageW(
                btn_remove,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            let _ = SetWindowTheme(btn_remove, w!("DarkMode_Explorer"), None);
        }
        for h in [edit, btn_open, btn_ok, btn_cancel] {
            let _ = SetWindowTheme(h, w!("DarkMode_Explorer"), None);
        }
        SendMessageW(edit, 0x00C5 /* EM_LIMITTEXT */, Some(WPARAM(128)), Some(LPARAM(0)));

        let _ = EnableWindow(owner, false);
        let _ = SetFocus(Some(edit));
        let mut msg = MSG::default();
        while IsWindow(Some(dlg)).as_bool() {
            let gm = GetMessageW(&mut msg, None, 0, 0);
            if gm.0 <= 0 {
                if msg.message == WM_QUIT {
                    let _ = DestroyWindow(dlg);
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if msg.message == 0x0100 /* WM_KEYDOWN */ && msg.wParam.0 == 0x1B /* VK_ESCAPE */ {
                let _ = DestroyWindow(dlg);
                continue;
            }
            if msg.message == 0x0100 /* WM_KEYDOWN */
                && msg.wParam.0 == 0x0D /* VK_RETURN */
                && msg.hwnd == edit
            {
                let _ = SendMessageW(dlg, WM_COMMAND, Some(WPARAM(ID_DLG_LB_OK)), Some(LPARAM(0)));
                continue;
            }
            if !IsDialogMessageW(dlg, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let _ = EnableWindow(owner, true);
        let _ = SetForegroundWindow(owner);
    }

    LB_DLG_RESULT.with(|r| std::mem::replace(&mut *r.borrow_mut(), LbDlgOutcome::Cancel))
}

unsafe extern "system" fn lb_dlg_proc(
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
            match id {
                ID_DLG_LB_OPEN => {
                    open_in_default_browser("https://listenbrainz.org/settings/");
                }
                ID_DLG_LB_REMOVE => {
                    LB_DLG_RESULT.with(|r| *r.borrow_mut() = LbDlgOutcome::Remove);
                    let _ = DestroyWindow(hwnd);
                }
                ID_DLG_LB_OK => {
                    let raw = GetDlgItem(Some(hwnd), ID_DLG_LB_EDIT as i32)
                        .map(get_text)
                        .unwrap_or_default();
                    let next_gen = LB_DLG_GEN.with(|g| {
                        let n = g.get().wrapping_add(1);
                        g.set(n);
                        n
                    });
                    for cid in [ID_DLG_LB_OK, ID_DLG_LB_REMOVE, ID_DLG_LB_EDIT] {
                        if let Ok(ctl) = GetDlgItem(Some(hwnd), cid as i32) {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(ctl, false);
                        }
                    }
                    let slot: Arc<Mutex<Option<Result<(String, String), String>>>> =
                        Arc::new(Mutex::new(None));
                    LB_DLG_VAL_SLOT.with(|s| *s.borrow_mut() = Some(slot.clone()));
                    let hwnd_raw = hwnd.0 as isize;
                    thread::spawn(move || {
                        let res = listenbrainz::validate_token(&raw);
                        if let Ok(mut g) = slot.lock() {
                            *g = Some(res);
                        }
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut _)),
                            WM_APP_LB_VALIDATED,
                            WPARAM(next_gen as usize),
                            LPARAM(0),
                        );
                    });
                }
                ID_DLG_LB_CANCEL => {
                    LB_DLG_GEN.with(|g| g.set(g.get().wrapping_add(1)));
                    LB_DLG_VAL_SLOT.with(|s| *s.borrow_mut() = None);
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_LB_VALIDATED => {
            let gen = wparam.0 as u64;
            if LB_DLG_GEN.with(|g| g.get()) != gen {
                return LRESULT(0);
            }
            let res_opt = LB_DLG_VAL_SLOT.with(|s| {
                s.borrow_mut()
                    .take()
                    .and_then(|arc| arc.lock().ok().and_then(|mut g| g.take()))
            });
            let Some(res) = res_opt else {
                return LRESULT(0);
            };
            let en = LB_DLG_EN.with(|e| e.get());
            let s = i18n::tr(en);
            match res {
                Ok((token, user)) => {
                    if let Ok(edit) = GetDlgItem(Some(hwnd), ID_DLG_LB_EDIT as i32) {
                        let _ = SetWindowTextW(edit, w!(""));
                    }
                    LB_DLG_RESULT.with(|r| {
                        *r.borrow_mut() = LbDlgOutcome::Save(token, user);
                    });
                    let _ = DestroyWindow(hwnd);
                }
                Err(err) => {
                    for cid in [ID_DLG_LB_OK, ID_DLG_LB_REMOVE, ID_DLG_LB_EDIT] {
                        if let Ok(ctl) = GetDlgItem(Some(hwnd), cid as i32) {
                            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(ctl, true);
                        }
                    }
                    show_error_box(
                        hwnd,
                        s.lb_dlg_title,
                        &format!("{}:\n{err}", s.lb_invalid_err),
                    );
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            LB_DLG_GEN.with(|g| g.set(g.get().wrapping_add(1)));
            LB_DLG_VAL_SLOT.with(|s| *s.borrow_mut() = None);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
