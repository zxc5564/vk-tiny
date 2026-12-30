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
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, SetBkMode,
    SetTextColor, SetBkColor, HDC, OPAQUE, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::SetWindowTheme;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetWindowRect, IsDialogMessageW, IsWindow, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow, ShowWindow,
    TranslateMessage, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CW_USEDEFAULT, ES_AUTOHSCROLL, ES_CENTER,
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

        let dlg_w = 410;
        let dlg_h = 524;
        let mut orc = RECT::default();
        let (dx, dy) = if GetWindowRect(owner, &mut orc).is_ok() {
            (
                orc.left + ((orc.right - orc.left - dlg_w) / 2).max(0),
                orc.top + ((orc.bottom - orc.top - dlg_h) / 2).max(0),
            )
        } else {
            (CW_USEDEFAULT, CW_USEDEFAULT)
        };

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

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            dlg,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
        let cap_color: u32 = super::theme::CLR_BG;
        let _ = DwmSetWindowAttribute(
            dlg,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(35 /* DWMWA_CAPTION_COLOR */),
            &cap_color as *const u32 as _,
            std::mem::size_of::<u32>() as u32,
        );

        let mut cli = RECT::default();
        let _ = GetClientRect(dlg, &mut cli);
        let cw = (cli.right - cli.left).max(340);
        let ch = (cli.bottom - cli.top).max(360);

        let qr_box = 264;
        let qr_x = (cw - qr_box) / 2;
        let qr_y = 18;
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
            16,
            qr_y + qr_box + 10,
            cw - 32,
            96,
            Some(dlg),
            Some(HMENU(ID_QR_STATUS as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();

        let btn_y = ch - 44;
        let btn_h = 30;
        let pad = 14;
        let edit_code = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_TABSTOP
                | WS_BORDER
                | WINDOW_STYLE(ES_AUTOHSCROLL as u32 | ES_CENTER as u32 | ES_NUMBER as u32),
            pad,
            btn_y - 38,
            cw - pad * 2 - 126,
            30,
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
            cw - pad - 118,
            btn_y - 38,
            118,
            30,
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
            btn_y - 36,
            cw - pad * 2,
            28,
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
            116,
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
            pad + 124,
            btn_y,
            110,
            btn_h,
            Some(dlg),
            Some(HMENU(ID_QR_BTN_COOKIES as *mut _)),
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        let b_can = CreateWindowExW(
            Default::default(),
            w!("BUTTON"),
            PCWSTR(w_can.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            cw - pad - 86,
            btn_y,
            86,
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

            let br_white = CreateSolidBrush(COLORREF(0x00FFFFFF));
            let br_black = CreateSolidBrush(COLORREF(0x00000000));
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
                        for y in 0..sz {
                            for x in 0..sz {
                                if mods[y * sz + x] {
                                    let mr = RECT {
                                        left: ox + (x + quiet) as i32 * cell,
                                        top: oy + (y + quiet) as i32 * cell,
                                        right: ox + (x + quiet + 1) as i32 * cell,
                                        bottom: oy + (y + quiet + 1) as i32 * cell,
                                    };
                                    FillRect(hdc, &mr, br_black);
                                }
                            }
                        }
                    }
                }
            });

            let _ = DeleteObject(br_white.into());
            let _ = DeleteObject(br_black.into());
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
                QR_STATE.with(|s| {
                    if let Some(ref mut st) = *s.borrow_mut() {
                        match ev {
                            QrWorkerMsg::Ready(ch) => {
                                st.modules = encode_qr(&ch.auth_url);
                                st.verify_url = None;
                                let _ = ShowWindow(st.btn_verify, SW_HIDE);
                                let _ = ShowWindow(st.edit_code, SW_HIDE);
                                let _ = ShowWindow(st.btn_submit_code, SW_HIDE);
                                set_text(st.edit_code, "");
                                canvas_to_paint = st.canvas_hwnd;
                                let _ = EnableWindow(st.btn_refresh, true);
                                set_text(
                                    st.status_hwnd,
                                    if st.english {
                                        "Scan this QR code with the VK app"
                                    } else {
                                        "Отсканируйте QR-код в приложении VK"
                                    },
                                );
                            }
                            QrWorkerMsg::Status(txt) => set_text(st.status_hwnd, &txt),
                            QrWorkerMsg::NeedCode => {
                                let _ = ShowWindow(st.btn_verify, SW_HIDE);
                                let _ = ShowWindow(st.edit_code, SW_SHOW);
                                let _ = ShowWindow(st.btn_submit_code, SW_SHOW);
                                let _ = EnableWindow(st.edit_code, true);
                                let _ = EnableWindow(st.btn_submit_code, true);
                                set_text(
                                    st.status_hwnd,
                                    if st.english {
                                        "Enter the 6-digit code shown in the VK app:"
                                    } else {
                                        "Введите 6-значный код из приложения VK на телефоне:"
                                    },
                                );
                                let _ = SetFocus(Some(st.edit_code));
                            }
                            QrWorkerMsg::CodeResult { ok, message } => {
                                set_text(st.status_hwnd, &message);
                                if ok {
                                    let _ = EnableWindow(st.edit_code, false);
                                    let _ = EnableWindow(st.btn_submit_code, false);
                                } else {
                                    let _ = EnableWindow(st.edit_code, true);
                                    let _ = EnableWindow(st.btn_submit_code, true);
                                    set_text(st.edit_code, "");
                                    let _ = SetFocus(Some(st.edit_code));
                                }
                            }
                            QrWorkerMsg::Error { message, verify_url } => {
                                let _ = EnableWindow(st.btn_refresh, true);
                                let _ = ShowWindow(st.edit_code, SW_HIDE);
                                let _ = ShowWindow(st.btn_submit_code, SW_HIDE);
                                let show_ver = verify_url.is_some();
                                st.verify_url = verify_url;
                                let _ = ShowWindow(
                                    st.btn_verify,
                                    if show_ver { SW_SHOW } else { SW_HIDE },
                                );
                                set_text(st.status_hwnd, &message);
                            }
                            QrWorkerMsg::Success(sess) => {
                                st.outcome = QrDialogOutcome::Session(sess);
                                st.stop.store(true, Ordering::Relaxed);
                                finish = true;
                            }
                        }
                    }
                });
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
                    QR_STATE.with(|s| {
                        if let Some(ref st) = *s.borrow() {
                            let code = get_text(st.edit_code).trim().to_string();
                            if code.len() >= 4 {
                                let _ = EnableWindow(st.edit_code, false);
                                let _ = EnableWindow(st.btn_submit_code, false);
                                set_text(
                                    st.status_hwnd,
                                    if st.english {
                                        "Checking code..."
                                    } else {
                                        "Проверяю код..."
                                    },
                                );
                                if let Ok(mut pc) = st.pending_code.lock() {
                                    *pc = Some(code);
                                }
                            } else {
                                set_text(
                                    st.status_hwnd,
                                    if st.english {
                                        "Enter the 6-digit code from your phone."
                                    } else {
                                        "Введите 6 цифр с экрана телефона."
                                    },
                                );
                                let _ = SetFocus(Some(st.edit_code));
                            }
                        }
                    });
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
                            let _ = ShowWindow(st.btn_verify, SW_HIDE);
                            let _ = ShowWindow(st.edit_code, SW_HIDE);
                            let _ = ShowWindow(st.btn_submit_code, SW_HIDE);
                            set_text(st.edit_code, "");
                            if let Ok(mut pc) = st.pending_code.lock() {
                                *pc = None;
                            }
                            if st.worker_alive.load(Ordering::Acquire)
                                && !st.stop.load(Ordering::Relaxed)
                            {
                                st.refresh_req.store(true, Ordering::Relaxed);
                            } else {
                                let (inbox, pending_code, stop, refresh_req, worker_alive) =
                                    spawn_qr_worker(hwnd, st.english);
                                st.inbox = inbox;
                                st.pending_code = pending_code;
                                st.stop = stop;
                                st.refresh_req = refresh_req;
                                st.worker_alive = worker_alive;
                            }
                            return Some((st.canvas_hwnd, st.btn_refresh));
                        }
                        None
                    });
                    if let Some((c, b)) = ui {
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
                ID_QR_BTN_CANCEL => {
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
