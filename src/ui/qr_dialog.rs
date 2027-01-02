//! Pure Win32 GDI QR login dialog (no WebView2, no browser, zero PNG/image deps).
//! Uses `qrcodegen` (~15 KB) to draw crisp black-on-white modules via `FillRect`.

use super::{get_text, set_text, to_wide, THEME};
use crate::config::SessionData;
use crate::vk_qr::{self, QrChallenge, QrPollState};
use qrcodegen::{QrCode, QrCodeEcc};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, FillRect, GetStockObject, InvalidateRect, SetBkColor, SetBkMode,
    SetTextColor, BLACK_BRUSH, HBRUSH, HDC, OPAQUE, PAINTSTRUCT, WHITE_BRUSH,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, IsDialogMessageW, IsWindow, IsWindowVisible, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, ShowWindow,
    TranslateMessage, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, ES_AUTOHSCROLL, ES_CENTER,
    ES_NUMBER, HMENU, IDC_ARROW, MSG, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DESTROY,
    WM_ERASEBKGND, WM_PAINT, WM_QUIT, WM_SETFONT, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD,
    WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};

const ID_QR_CANVAS: usize = 501;
const ID_QR_STATUS: usize = 502;
const ID_QR_BTN_REFRESH: usize = 503;
const ID_QR_BTN_COOKIES: usize = 504;
const ID_QR_BTN_CANCEL: usize = 505;
const ID_QR_BTN_VERIFY: usize = 506;
const ID_QR_EDIT_CODE: usize = 507;
const ID_QR_BTN_SUBMIT_CODE: usize = 508;
const WM_QR_EVENT: u32 = WM_APP + 10;

pub enum QrDialogOutcome {
    Session(SessionData),
    UseCookies,
    Cancelled,
}

enum QrWorkerMsg {
    Ready(QrChallenge),
    Status(String),
    NeedCode,
    CodeResult { ok: bool, message: String },
    Success(SessionData),
    Error {
        message: String,
        verify_url: Option<String>,
    },
}

struct QrDlgState {
    outcome: QrDialogOutcome,
    status_hwnd: HWND,
    canvas_hwnd: HWND,
    btn_refresh: HWND,
    btn_verify: HWND,
    edit_code: HWND,
    btn_submit_code: HWND,
    verify_url: Option<String>,
    modules: Option<(usize, Vec<bool>)>,
    inbox: Arc<Mutex<VecDeque<QrWorkerMsg>>>,
    pending_code: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    refresh_req: Arc<AtomicBool>,
    worker_alive: Arc<AtomicBool>,
    english: bool,
}

thread_local! {
    static QR_STATE: RefCell<Option<QrDlgState>> = const { RefCell::new(None) };
}

fn encode_qr(url: &str) -> Option<(usize, Vec<bool>)> {
    let qr = QrCode::encode_text(url, QrCodeEcc::Medium).ok()?;
    let sz = qr.size() as usize;
    let mut mods = Vec::with_capacity(sz * sz);
    for y in 0..sz {
        for x in 0..sz {
            mods.push(qr.get_module(x as i32, y as i32));
        }
    }
    Some((sz, mods))
}

fn spawn_qr_worker(
    hwnd: HWND,
    english: bool,
) -> (
    Arc<Mutex<VecDeque<QrWorkerMsg>>>,
    Arc<Mutex<Option<String>>>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
) {
    let inbox = Arc::new(Mutex::new(VecDeque::new()));
    let pending_code: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let stop = Arc::new(AtomicBool::new(false));
    let refresh_req = Arc::new(AtomicBool::new(false));
    let worker_alive = Arc::new(AtomicBool::new(true));
    let inbox_w = inbox.clone();
    let code_w = pending_code.clone();
    let stop_w = stop.clone();
    let stop_send = stop.clone();
    let refresh_w = refresh_req.clone();
    let alive_w = worker_alive.clone();
    let hwnd_raw = hwnd.0 as isize;

    let send = move |msg: QrWorkerMsg| {
        if stop_send.load(Ordering::Relaxed) {
            return;
        }
        if let Ok(mut q) = inbox_w.lock() {
            q.push_back(msg);
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd_raw as *mut _)), WM_QR_EVENT, WPARAM(0), LPARAM(0));
        }
    };

    thread::spawn(move || {
        struct AliveGuard(Arc<AtomicBool>);
        impl Drop for AliveGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _alive_guard = AliveGuard(alive_w);

        'outer: while !stop_w.load(Ordering::Relaxed) {
            refresh_w.store(false, Ordering::Relaxed);
            if let Ok(mut pc) = code_w.lock() {
                *pc = None;
            }
            send(QrWorkerMsg::Status(
                if english {
                    "Requesting QR code from VK...".into()
                } else {
                    "Запрашиваю QR-код у VK...".into()
                },
            ));
            let ch = match vk_qr::start_qr_session() {
                Ok(c) => c,
                Err(e) => {
                    if refresh_w.swap(false, Ordering::Relaxed) && !stop_w.load(Ordering::Relaxed) {
                        continue 'outer;
                    }
                    if !stop_w.load(Ordering::Relaxed) {
                        send(QrWorkerMsg::Error {
                            message: e,
                            verify_url: None,
                        });
                    }
                    return;
                }
            };
            if stop_w.load(Ordering::Relaxed) {
                return;
            }
            if refresh_w.swap(false, Ordering::Relaxed) {
                continue 'outer;
            }
            send(QrWorkerMsg::Ready(ch.clone()));

            let mut scanned_shown = false;
            let mut status5_shown = false;
            loop {
                for _ in 0..15 {
                    if stop_w.load(Ordering::Relaxed) {
                        return;
                    }
                    if refresh_w.load(Ordering::Relaxed) {
                        continue 'outer;
                    }
                    let submitted = code_w.lock().ok().and_then(|mut g| g.take());
                    if let Some(code_txt) = submitted {
                        match vk_qr::submit_validation_code(&ch, &code_txt) {
                            Ok(true) => {
                                send(QrWorkerMsg::CodeResult {
                                    ok: true,
                                    message: if english {
                                        "Code accepted — signing in...".into()
                                    } else {
                                        "Код принят — завершаю вход...".into()
                                    },
                                });
                                break;
                            }
                            Ok(false) => {
                                send(QrWorkerMsg::CodeResult {
                                    ok: false,
                                    message: if english {
                                        "Wrong code — check the 6 digits on your phone and try again.".into()
                                    } else {
                                        "Неверный код — проверьте 6 цифр на телефоне и введите снова.".into()
                                    },
                                });
                            }
                            Err(e) => {
                                send(QrWorkerMsg::CodeResult {
                                    ok: false,
                                    message: e,
                                });
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(100));
                }
                let poll = vk_qr::poll_qr_status(&ch);
                if stop_w.load(Ordering::Relaxed) {
                    return;
                }
                if refresh_w.load(Ordering::Relaxed) {
                    continue 'outer;
                }
                match poll {
                    QrPollState::Waiting => {}
                    QrPollState::Scanned => {
                        if !scanned_shown {
                            scanned_shown = true;
                            send(QrWorkerMsg::Status(
                                if english {
                                    "Scanned — confirm login in the VK app".into()
                                } else {
                                    "Отсканировано — подтвердите вход в приложении VK".into()
                                },
                            ));
                        }
                    }
                    QrPollState::PendingConfirm(_app_id) => {
                        if !status5_shown {
                            status5_shown = true;
                            send(QrWorkerMsg::NeedCode);
                        }
                    }
                    QrPollState::Confirmed {
                        access_token,
                        user_id,
                    } => {
                        send(QrWorkerMsg::Status(
                            if english {
                                "Verifying VK Music access...".into()
                            } else {
                                "Проверяю доступ к музыке...".into()
                            },
                        ));
                        let fin = vk_qr::finalize_token_session(access_token, user_id);
                        if stop_w.load(Ordering::Relaxed) {
                            return;
                        }
                        match fin {
                            Ok(sess) => {
                                send(QrWorkerMsg::Success(sess));
                                return;
                            }
                            Err(e) => {
                                send(QrWorkerMsg::Error {
                                    message: e,
                                    verify_url: None,
                                });
                                return;
                            }
                        }
                    }
                    QrPollState::Expired => {
                        // Automatically regenerate a fresh QR code right inside the window!
                        break;
                    }
                    QrPollState::Declined => {
                        send(QrWorkerMsg::Error {
                            message: if english {
                                "Login declined on phone. Click Refresh QR.".into()
                            } else {
                                "Вход отклонён на телефоне. Нажмите «Обновить QR».".into()
                            },
                            verify_url: None,
                        });
                        return;
                    }
                    QrPollState::Error(e) => {
                        send(QrWorkerMsg::Error {
                            message: e,
                            verify_url: None,
                        });
                        return;
                    }
                    QrPollState::NeedVerification { message, url } => {
                        send(QrWorkerMsg::Error {
                            message,
                            verify_url: url,
                        });
                        return;
                    }
                }
            }
        }
    });

    (inbox, pending_code, stop, refresh_req, worker_alive)
}

pub fn show_qr_login_dialog(owner: HWND, english: bool) -> QrDialogOutcome {
    let hinst: HINSTANCE = unsafe { GetModuleHandleW(None).unwrap_or_default().into() };
    let cls = w!("VkTinyQrLoginDlg");
    let canvas_cls = w!("VkTinyQrCanvas");
    let theme = THEME.with(|t| t.get());

    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(qr_dlg_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: theme.brush_bg,
            lpszClassName: cls,
            ..Default::default()
        });
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(qr_canvas_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: theme.brush_bg,
            lpszClassName: canvas_cls,
            ..Default::default()
        });

        let dpi = super::current_dpi();
        let sc = |v: i32| super::dpi_scale(v, dpi);
        let dlg_w = sc(410);
        let dlg_h = sc(524);
        let (dx, dy) = super::clamp_dialog_pos(owner, dlg_w, dlg_h);

        let title = to_wide(if english {
            "Sign in with VK QR"
        } else {
            "Вход в VK по QR-коду"
        });
        let Ok(dlg) = CreateWindowExW(
            Default::default(),
            cls,
            PCWSTR(title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            dx,
            dy,
            dlg_w,
            dlg_h,
            Some(owner),
            None,
            Some(hinst),
            None,
        ) else {
            return QrDialogOutcome::UseCookies;
        };

        super::apply_dark_titlebar(dlg);

        let mut cli = RECT::default();
        let _ = GetClientRect(dlg, &mut cli);
        let cw = (cli.right - cli.left).max(sc(340));
        let ch = (cli.bottom - cli.top).max(sc(360));

        let qr_box = sc(264);
        let qr_x = (cw - qr_box) / 2;
        let qr_y = sc(18);
        let canvas = CreateWindowExW(
            Default::default(),
            canvas_cls,
            w!(""),
            WS_CHILD | WS_VISIBLE,
            qr_x,
            qr_y,
            qr_box,
            qr_box,
            Some(dlg),
            Some(HMENU(ID_QR_CANVAS as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let status_txt = to_wide(if english {
            "Scan this QR code with the VK app"
        } else {
            "Отсканируйте QR-код в приложении VK"
        });
        let status = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            PCWSTR(status_txt.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x0001 /* SS_CENTER */),
            sc(16),
            qr_y + qr_box + sc(10),
            cw - sc(32),
            sc(96),
            Some(dlg),
            Some(HMENU(ID_QR_STATUS as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_y = ch - sc(44);
        let btn_h = sc(30);
        let pad = sc(14);
        let sub_w = sc(118);
        let edit_code = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_TABSTOP
                | WS_BORDER
                | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | ES_CENTER as u32 | ES_NUMBER as u32),
            pad,
            btn_y - sc(38),
            cw - pad * 2 - sub_w - sc(8),
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_EDIT_CODE as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let w_sub = to_wide(if english { "Confirm" } else { "Подтвердить" });
        let btn_submit_code = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_sub.as_ptr()),
            WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            cw - pad - sub_w,
            btn_y - sc(38),
            sub_w,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_BTN_SUBMIT_CODE as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let w_ver = to_wide(if english {
            "Open verification in browser"
        } else {
            "Открыть проверку в браузере"
        });
        let b_ver = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_ver.as_ptr()),
            WS_CHILD | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad,
            btn_y - sc(36),
            cw - pad * 2,
            sc(28),
            Some(dlg),
            Some(HMENU(ID_QR_BTN_VERIFY as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let w_ref = to_wide(if english { "Refresh QR" } else { "Обновить QR" });
        let w_cook = to_wide(if english { "No phone" } else { "Нет телефона" });
        let w_can = to_wide(if english { "Cancel" } else { "Отмена" });

        let b_ref = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_ref.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad,
            btn_y,
            sc(116),
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_BTN_REFRESH as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let b_cook = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_cook.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            pad + sc(124),
            btn_y,
            sc(110),
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_BTN_COOKIES as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let b_can_w = sc(86);
        let b_can = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_can.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            cw - pad - b_can_w,
            btn_y,
            b_can_w,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_BTN_CANCEL as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        for h in [status, edit_code, btn_submit_code, b_ver, b_ref, b_cook, b_can] {
            SendMessageW(
                h,
                WM_SETFONT,
                Some(WPARAM(theme.font_normal.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        for h in [edit_code, btn_submit_code, b_ver, b_ref, b_cook, b_can] {
            let _ = SetWindowTheme(h, w!("DarkMode_Explorer"), None);
        }

        let (inbox, pending_code, stop, refresh_req, worker_alive) = spawn_qr_worker(dlg, english);
        QR_STATE.with(|s| {
            *s.borrow_mut() = Some(QrDlgState {
                outcome: QrDialogOutcome::Cancelled,
                status_hwnd: status,
                canvas_hwnd: canvas,
                btn_refresh: b_ref,
                btn_verify: b_ver,
                edit_code,
                btn_submit_code,
                verify_url: None,
                modules: None,
                inbox,
                pending_code,
                stop,
                refresh_req,
                worker_alive,
                english,
            });
        });

        let _ = EnableWindow(owner, false);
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

    QR_STATE
        .with(|s| s.borrow_mut().take())
        .map(|st| {
            st.stop.store(true, Ordering::Relaxed);
            st.outcome
        })
        .unwrap_or(QrDialogOutcome::Cancelled)
}

unsafe extern "system" fn qr_canvas_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc: HDC = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;

            let br_white = HBRUSH(GetStockObject(WHITE_BRUSH).0);
            let br_black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
            FillRect(hdc, &rc, br_white);

            QR_STATE.with(|s| {
                if let Some(ref st) = *s.borrow() {
                    if let Some((sz, ref mods)) = st.modules {
                        let quiet = 3usize;
                        let total = sz + quiet * 2;
                        let cell = (w.min(h) / total as i32).max(2);
                        let draw_sz = cell * total as i32;
                        let ox = (w - draw_sz) / 2;
                        let oy = (h - draw_sz) / 2;
                        // Merge horizontal dark runs to emit far fewer GDI FillRect calls.
                        for y in 0..sz {
                            let top = oy + (y + quiet) as i32 * cell;
                            let bottom = top + cell;
                            let mut x = 0usize;
                            while x < sz {
                                if mods[y * sz + x] {
                                    let run_start = x;
                                    while x < sz && mods[y * sz + x] {
                                        x += 1;
                                    }
                                    let mr = RECT {
                                        left: ox + (run_start + quiet) as i32 * cell,
                                        top,
                                        right: ox + (x + quiet) as i32 * cell,
                                        bottom,
                                    };
                                    FillRect(hdc, &mr, br_black);
                                } else {
                                    x += 1;
                                }
                            }
                        }
                    }
                }
            });

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn qr_dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetBkColor(hdc, COLORREF(super::theme::CLR_EDIT_BG));
            SetTextColor(hdc, COLORREF(super::theme::CLR_TEXT));
            LRESULT(t.brush_edit.0 as isize)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut _);
            let t = THEME.with(|th| th.get());
            SetBkMode(hdc, OPAQUE);
            SetBkColor(hdc, COLORREF(super::theme::CLR_BG));
            SetTextColor(hdc, COLORREF(super::theme::CLR_TEXT));
            LRESULT(t.brush_bg.0 as isize)
        }
        WM_QR_EVENT => {
            let events: Vec<QrWorkerMsg> = QR_STATE.with(|s| {
                let mut out = Vec::new();
                if let Some(ref st) = *s.borrow() {
                    if let Ok(mut q) = st.inbox.lock() {
                        while let Some(ev) = q.pop_front() {
                            out.push(ev);
                        }
                    }
                }
                out
            });
            let mut finish = false;
            let mut canvas_to_paint = HWND::default();
            for ev in events {
                enum UiAct {
                    None,
                    Ready {
                        btn_verify: HWND,
                        edit_code: HWND,
                        btn_submit_code: HWND,
                        btn_refresh: HWND,
                        status_hwnd: HWND,
                        txt: &'static str,
                    },
                    Status {
                        status_hwnd: HWND,
                        txt: String,
                    },
                    NeedCode {
                        btn_verify: HWND,
                        edit_code: HWND,
                        btn_submit_code: HWND,
                        status_hwnd: HWND,
                        txt: &'static str,
                    },
                    CodeResult {
                        edit_code: HWND,
                        btn_submit_code: HWND,
                        status_hwnd: HWND,
                        ok: bool,
                        message: String,
                    },
                    Error {
                        btn_refresh: HWND,
                        edit_code: HWND,
                        btn_submit_code: HWND,
                        btn_verify: HWND,
                        status_hwnd: HWND,
                        show_ver: bool,
                        message: String,
                    },
                }
                // Release `QR_STATE` borrow BEFORE calling synchronous Win32 UI APIs!
                let act = QR_STATE.with(|s| {
                    let mut guard = s.borrow_mut();
                    let Some(ref mut st) = *guard else {
                        return UiAct::None;
                    };
                    match ev {
                        QrWorkerMsg::Ready(ch) => {
                            st.modules = encode_qr(&ch.auth_url);
                            st.verify_url = None;
                            canvas_to_paint = st.canvas_hwnd;
                            UiAct::Ready {
                                btn_verify: st.btn_verify,
                                edit_code: st.edit_code,
                                btn_submit_code: st.btn_submit_code,
                                btn_refresh: st.btn_refresh,
                                status_hwnd: st.status_hwnd,
                                txt: if st.english {
                                    "Scan this QR code with the VK app"
                                } else {
                                    "Отсканируйте QR-код в приложении VK"
                                },
                            }
                        }
                        QrWorkerMsg::Status(txt) => UiAct::Status {
                            status_hwnd: st.status_hwnd,
                            txt,
                        },
                        QrWorkerMsg::NeedCode => UiAct::NeedCode {
                            btn_verify: st.btn_verify,
                            edit_code: st.edit_code,
                            btn_submit_code: st.btn_submit_code,
                            status_hwnd: st.status_hwnd,
                            txt: if st.english {
                                "Enter the 6-digit code shown in the VK app:"
                            } else {
                                "Введите 6-значный код из приложения VK на телефоне:"
                            },
                        },
                        QrWorkerMsg::CodeResult { ok, message } => UiAct::CodeResult {
                            edit_code: st.edit_code,
                            btn_submit_code: st.btn_submit_code,
                            status_hwnd: st.status_hwnd,
                            ok,
                            message,
                        },
                        QrWorkerMsg::Error { message, verify_url } => {
                            let show_ver = verify_url.is_some();
                            st.verify_url = verify_url;
                            UiAct::Error {
                                btn_refresh: st.btn_refresh,
                                edit_code: st.edit_code,
                                btn_submit_code: st.btn_submit_code,
                                btn_verify: st.btn_verify,
                                status_hwnd: st.status_hwnd,
                                show_ver,
                                message,
                            }
                        }
                        QrWorkerMsg::Success(sess) => {
                            st.outcome = QrDialogOutcome::Session(sess);
                            st.stop.store(true, Ordering::Relaxed);
                            finish = true;
                            UiAct::None
                        }
                    }
                });
                match act {
                    UiAct::None => {}
                    UiAct::Ready {
                        btn_verify,
                        edit_code,
                        btn_submit_code,
                        btn_refresh,
                        status_hwnd,
                        txt,
                    } => {
                        let _ = ShowWindow(btn_verify, SW_HIDE);
                        let _ = ShowWindow(edit_code, SW_HIDE);
                        let _ = ShowWindow(btn_submit_code, SW_HIDE);
                        set_text(edit_code, "");
                        let _ = EnableWindow(btn_refresh, true);
                        set_text(status_hwnd, txt);
                    }
                    UiAct::Status { status_hwnd, txt } => set_text(status_hwnd, &txt),
                    UiAct::NeedCode {
                        btn_verify,
                        edit_code,
                        btn_submit_code,
                        status_hwnd,
                        txt,
                    } => {
                        let _ = ShowWindow(btn_verify, SW_HIDE);
                        let _ = ShowWindow(edit_code, SW_SHOW);
                        let _ = ShowWindow(btn_submit_code, SW_SHOW);
                        let _ = EnableWindow(edit_code, true);
                        let _ = EnableWindow(btn_submit_code, true);
                        set_text(status_hwnd, txt);
                        let _ = SetFocus(Some(edit_code));
                    }
                    UiAct::CodeResult {
                        edit_code,
                        btn_submit_code,
                        status_hwnd,
                        ok,
                        message,
                    } => {
                        set_text(status_hwnd, &message);
                        if ok {
                            let _ = EnableWindow(edit_code, false);
                            let _ = EnableWindow(btn_submit_code, false);
                        } else {
                            let _ = EnableWindow(edit_code, true);
                            let _ = EnableWindow(btn_submit_code, true);
                            set_text(edit_code, "");
                            let _ = SetFocus(Some(edit_code));
                        }
                    }
                    UiAct::Error {
                        btn_refresh,
                        edit_code,
                        btn_submit_code,
                        btn_verify,
                        status_hwnd,
                        show_ver,
                        message,
                    } => {
                        let _ = EnableWindow(btn_refresh, true);
                        let _ = ShowWindow(edit_code, SW_HIDE);
                        let _ = ShowWindow(btn_submit_code, SW_HIDE);
                        let _ = ShowWindow(btn_verify, if show_ver { SW_SHOW } else { SW_HIDE });
                        set_text(status_hwnd, &message);
                    }
                }
            }
            if !canvas_to_paint.is_invalid() {
                let _ = InvalidateRect(Some(canvas_to_paint), None, false);
            }
            if finish {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            match id {
                ID_QR_BTN_SUBMIT_CODE | 1 /* IDOK (Enter) */ => {
                    let info = QR_STATE.with(|s| {
                        let g = s.borrow();
                        let st = g.as_ref()?;
                        Some((
                            st.edit_code,
                            st.btn_submit_code,
                            st.status_hwnd,
                            st.english,
                            st.pending_code.clone(),
                        ))
                    });
                    if let Some((edit_code, btn_submit_code, status_hwnd, english, pending_code)) = info {
                        if IsWindowVisible(edit_code).as_bool() && IsWindowEnabled(edit_code).as_bool() {
                            let code = get_text(edit_code).trim().to_string();
                            if (4..=8).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_digit()) {
                                let _ = EnableWindow(edit_code, false);
                                let _ = EnableWindow(btn_submit_code, false);
                                set_text(
                                    status_hwnd,
                                    if english {
                                        "Checking code..."
                                    } else {
                                        "Проверяю код..."
                                    },
                                );
                                if let Ok(mut pc) = pending_code.lock() {
                                    *pc = Some(code);
                                }
                            } else {
                                set_text(
                                    status_hwnd,
                                    if english {
                                        "Enter the 6-digit code from your phone."
                                    } else {
                                        "Введите 6 цифр с экрана телефона."
                                    },
                                );
                                let _ = SetFocus(Some(edit_code));
                            }
                        }
                    }
                }
                ID_QR_BTN_VERIFY => {
                    let url_opt = QR_STATE.with(|s| {
                        s.borrow().as_ref().and_then(|st| st.verify_url.clone())
                    });
                    if let Some(url) = url_opt {
                        let w_url = to_wide(&url);
                        let _ = ShellExecuteW(
                            Some(hwnd),
                            w!("open"),
                            PCWSTR(w_url.as_ptr()),
                            PCWSTR::null(),
                            PCWSTR::null(),
                            SW_SHOW,
                        );
                    }
                }
                ID_QR_BTN_REFRESH => {
                    let ui = QR_STATE.with(|s| {
                        if let Some(ref mut st) = *s.borrow_mut() {
                            st.modules = None;
                            st.verify_url = None;
                            if let Ok(mut pc) = st.pending_code.lock() {
                                *pc = None;
                            }
                            if let Ok(mut q) = st.inbox.lock() {
                                q.clear();
                            }
                            // Stop the old worker unconditionally and spawn a fresh one so Refresh
                            // can never hang disabled if the old thread was exiting on an error path.
                            st.stop.store(true, Ordering::Relaxed);
                            let (inbox, pending_code, stop, refresh_req, worker_alive) =
                                spawn_qr_worker(hwnd, st.english);
                            st.inbox = inbox;
                            st.pending_code = pending_code;
                            st.stop = stop;
                            st.refresh_req = refresh_req;
                            st.worker_alive = worker_alive;
                            return Some((
                                st.btn_verify,
                                st.edit_code,
                                st.btn_submit_code,
                                st.canvas_hwnd,
                                st.btn_refresh,
                            ));
                        }
                        None
                    });
                    if let Some((btn_verify, edit_code, btn_submit_code, c, b)) = ui {
                        let _ = ShowWindow(btn_verify, SW_HIDE);
                        let _ = ShowWindow(edit_code, SW_HIDE);
                        let _ = ShowWindow(btn_submit_code, SW_HIDE);
                        set_text(edit_code, "");
                        let _ = EnableWindow(b, false);
                        let _ = InvalidateRect(Some(c), None, false);
                    }
                }
                ID_QR_BTN_COOKIES => {
                    QR_STATE.with(|s| {
                        if let Some(ref mut st) = *s.borrow_mut() {
                            st.stop.store(true, Ordering::Relaxed);
                            st.outcome = QrDialogOutcome::UseCookies;
                        }
                    });
                    let _ = DestroyWindow(hwnd);
                }
                ID_QR_BTN_CANCEL | 2 /* IDCANCEL (Esc) */ => {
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
        WM_DESTROY => {
            QR_STATE.with(|s| {
                if let Some(ref st) = *s.borrow() {
                    st.stop.store(true, Ordering::Relaxed);
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
