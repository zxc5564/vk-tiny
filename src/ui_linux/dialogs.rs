//! Native dark GTK4 modal dialogs: QR login (with 6-digit code), cookie fallback, and ListenBrainz token.

use crate::config::SessionData;
use crate::i18n;
use crate::listenbrainz;
use crate::vk_qr::{self, QrChallenge, QrPollState};
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Box as GtkBox, Button, Entry, Label, Orientation, Picture, ScrolledWindow, TextView,
    Window,
};
use qrcodegen::{QrCode, QrCodeEcc};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

pub fn open_uri(url: &str) {
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = gtk4::gio::AppInfo::launch_default_for_uri(url, gtk4::gio::AppLaunchContext::NONE);
    }
}

pub fn show_message(parent: &impl IsA<Window>, title: &str, body: &str) {
    let dlg = gtk4::AlertDialog::builder()
        .message(title)
        .detail(body)
        .buttons(["OK"])
        .modal(true)
        .build();
    dlg.show(Some(parent));
}

pub fn confirm_yes_no(
    parent: &impl IsA<Window>,
    title: &str,
    body: &str,
    on_yes: impl Fn() + 'static,
) {
    let dlg = gtk4::AlertDialog::builder()
        .message(title)
        .detail(body)
        .buttons(["Cancel", "OK"])
        .cancel_button(0)
        .default_button(1)
        .modal(true)
        .build();
    let parent_cl: Window = (*parent.as_ref()).clone();
    dlg.choose(
        Some(&parent_cl),
        gtk4::gio::Cancellable::NONE,
        move |res| {
            if res == Ok(1) {
                on_yes();
            }
        },
    );
}

fn render_qr_texture(url: &str, target_px: i32) -> Option<gdk::MemoryTexture> {
    let qr = QrCode::encode_text(url, QrCodeEcc::Medium).ok()?;
    let size = qr.size();
    let border = 2;
    let total = size + border * 2;
    let scale = (target_px / total).max(3);
    let px = total * scale;
    let mut buf = vec![255u8; (px * px * 4) as usize];
    for qy in 0..size {
        for qx in 0..size {
            if qr.get_module(qx, qy) {
                let x0 = (qx + border) * scale;
                let y0 = (qy + border) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        let idx = (((y0 + dy) * px + (x0 + dx)) * 4) as usize;
                        buf[idx] = 0;
                        buf[idx + 1] = 0;
                        buf[idx + 2] = 0;
                        buf[idx + 3] = 255;
                    }
                }
            }
        }
    }
    let bytes = glib::Bytes::from_owned(buf);
    Some(gdk::MemoryTexture::new(
        px,
        px,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        (px * 4) as usize,
    ))
}

enum QrWorkerMsg {
    Ready(QrChallenge),
    Status(String),
    VerifyUrl(String),
    NeedCode(String),
    LoggedIn(SessionData),
    Error(String),
}

pub fn show_qr_login_dialog(
    parent: &impl IsA<Window>,
    english: bool,
    on_session: Rc<dyn Fn(SessionData)>,
) {
    let parent = parent.as_ref();
    let dlg = Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(if english {
            "Sign in to VK Tiny"
        } else {
            "Вход в VK Tiny"
        })
        .default_width(380)
        .default_height(460)
        .resizable(false)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);

    let title_lbl = Label::new(Some(if english {
        "Scan QR code with the VK mobile app"
    } else {
        "Отсканируйте QR-код в приложении VK"
    }));
    title_lbl.add_css_class("vk-now-title");
    title_lbl.set_wrap(true);
    title_lbl.set_halign(Align::Center);

    let qr_frame = GtkBox::new(Orientation::Vertical, 0);
    qr_frame.add_css_class("vk-qr-frame");
    qr_frame.set_halign(Align::Center);
    let qr_pic = Picture::new();
    qr_pic.set_size_request(220, 220);
    qr_pic.set_can_shrink(true);
    qr_frame.append(&qr_pic);

    let status_lbl = Label::new(Some(if english {
        "Generating QR code..."
    } else {
        "Создаю QR-код..."
    }));
    status_lbl.add_css_class("vk-muted");
    status_lbl.set_wrap(true);
    status_lbl.set_halign(Align::Center);

    // Hidden until VK returns `status: 5` (6-digit anti-phishing confirmation code)
    let code_row = GtkBox::new(Orientation::Horizontal, 6);
    code_row.set_halign(Align::Center);
    code_row.set_visible(false);
    let code_entry = Entry::builder()
        .placeholder_text(if english { "6-digit code" } else { "6 цифр" })
        .max_length(6)
        .width_chars(10)
        .build();
    code_entry.add_css_class("vk-entry");
    let code_btn = Button::with_label(if english { "Confirm" } else { "Подтвердить" });
    code_btn.add_css_class("vk-btn");
    code_btn.add_css_class("vk-btn-accent");
    code_row.append(&code_entry);
    code_row.append(&code_btn);

    let verify_url: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let verify_btn = Button::with_label(if english {
        "Open verification in browser"
    } else {
        "Открыть проверку в браузере"
    });
    verify_btn.add_css_class("vk-btn");
    verify_btn.set_visible(false);
    {
        let vu = verify_url.clone();
        verify_btn.connect_clicked(move |_| {
            if let Some(u) = vu.borrow().as_deref() {
                open_uri(u);
            }
        });
    }

    let btn_row = GtkBox::new(Orientation::Horizontal, 8);
    btn_row.set_halign(Align::Center);
    let refresh_btn = Button::with_label(if english { "Refresh QR" } else { "Обновить QR" });
    refresh_btn.add_css_class("vk-btn");
    let cookie_btn = Button::with_label(if english { "No phone" } else { "Нет телефона" });
    cookie_btn.add_css_class("vk-btn");
    btn_row.append(&refresh_btn);
    btn_row.append(&cookie_btn);

    root.append(&title_lbl);
    root.append(&qr_frame);
    root.append(&status_lbl);
    root.append(&code_row);
    root.append(&verify_btn);
    root.append(&btn_row);
    dlg.set_child(Some(&root));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let refresh_req = Arc::new(AtomicBool::new(true));
    let pending_code: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let msgs: Arc<Mutex<Vec<QrWorkerMsg>>> = Arc::new(Mutex::new(Vec::new()));
    let finished = Rc::new(Cell::new(false));

    {
        let stop = stop_flag.clone();
        let req = refresh_req.clone();
        let pcode = pending_code.clone();
        let out = msgs.clone();
        thread::spawn(move || {
            let push = |m: QrWorkerMsg| {
                if let Ok(mut g) = out.lock() {
                    g.push(m);
                }
            };
            while !stop.load(Ordering::Relaxed) {
                if !req.swap(false, Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(120));
                    continue;
                }
                let qr = match vk_qr::start_qr_session() {
                    Ok(q) => q,
                    Err(e) => {
                        push(QrWorkerMsg::Error(e));
                        continue;
                    }
                };
                push(QrWorkerMsg::Ready(qr.clone()));
                let mut shown_code_prompt = false;
                while !stop.load(Ordering::Relaxed) && !req.load(Ordering::Relaxed) {
                    if let Some(code) = pcode.lock().ok().and_then(|mut g| g.take()) {
                        match vk_qr::submit_validation_code(&qr, &code) {
                            Ok(true) => push(QrWorkerMsg::Status(if english {
                                "Code accepted, completing sign-in...".into()
                            } else {
                                "Код принят, завершаю вход...".into()
                            })),
                            Ok(false) => push(QrWorkerMsg::NeedCode(if english {
                                "Invalid code, try again".into()
                            } else {
                                "Неверный код, попробуйте ещё раз".into()
                            })),
                            Err(e) => push(QrWorkerMsg::NeedCode(e)),
                        }
                    }
                    match vk_qr::poll_qr_status(&qr) {
                        QrPollState::Waiting => {}
                        QrPollState::Scanned => {
                            push(QrWorkerMsg::Status(if english {
                                "Scanned — confirm in the VK app".into()
                            } else {
                                "Код отсканирован — подтвердите в VK".into()
                            }));
                        }
                        QrPollState::PendingConfirm(app_id) => {
                            if !shown_code_prompt {
                                shown_code_prompt = true;
                                let msg = if let Some(id) = app_id {
                                    if english {
                                        format!("Enter 6-digit code from VK (app={id})")
                                    } else {
                                        format!("Введите 6 цифр из приложения VK (app={id})")
                                    }
                                } else if english {
                                    "Enter 6-digit code from VK".into()
                                } else {
                                    "Введите 6 цифр из приложения VK".into()
                                };
                                push(QrWorkerMsg::NeedCode(msg));
                            }
                        }
                        QrPollState::Confirmed {
                            access_token,
                            user_id,
                        } => {
                            match vk_qr::finalize_token_session(access_token, user_id) {
                                Ok(sess) => {
                                    push(QrWorkerMsg::LoggedIn(sess));
                                    return;
                                }
                                Err(e) => {
                                    push(QrWorkerMsg::Error(e));
                                    break;
                                }
                            }
                        }
                        QrPollState::Expired => {
                            push(QrWorkerMsg::Error(if english {
                                "QR code expired — click Refresh".into()
                            } else {
                                "QR-код устарел — нажмите «Обновить QR»".into()
                            }));
                            break;
                        }
                        QrPollState::Declined => {
                            push(QrWorkerMsg::Error(if english {
                                "Sign-in declined — click Refresh".into()
                            } else {
                                "Вход отклонён — нажмите «Обновить QR»".into()
                            }));
                            break;
                        }
                        QrPollState::NeedVerification { message, url } => {
                            if let Some(u) = url {
                                push(QrWorkerMsg::VerifyUrl(u));
                            } else {
                                push(QrWorkerMsg::Error(message));
                            }
                            break;
                        }
                        QrPollState::Error(e) => {
                            push(QrWorkerMsg::Error(e));
                            break;
                        }
                    }
                    for _ in 0..16 {
                        if stop.load(Ordering::Relaxed)
                            || req.load(Ordering::Relaxed)
                            || pcode.lock().ok().is_some_and(|g| g.is_some())
                        {
                            break;
                        }
                        thread::sleep(Duration::from_millis(120));
                    }
                }
            }
        });
    }

    {
        let req = refresh_req.clone();
        let st = status_lbl.clone();
        let cr = code_row.clone();
        let vb = verify_btn.clone();
        let pc = pending_code.clone();
        let ce = code_entry.clone();
        refresh_btn.connect_clicked(move |_| {
            if let Ok(mut g) = pc.lock() {
                *g = None;
            }
            ce.set_text("");
            cr.set_visible(false);
            vb.set_visible(false);
            st.set_text(if english {
                "Generating QR code..."
            } else {
                "Создаю QR-код..."
            });
            req.store(true, Ordering::Relaxed);
        });
    }

    {
        let pc = pending_code.clone();
        let ce = code_entry.clone();
        let send_code = Rc::new(move || {
            let txt: String = ce.text().chars().filter(|c| c.is_ascii_digit()).collect();
            if txt.len() >= 4 {
                if let Ok(mut g) = pc.lock() {
                    *g = Some(txt);
                }
            }
        });
        let sc1 = send_code.clone();
        code_btn.connect_clicked(move |_| sc1());
        code_entry.connect_activate(move |_| send_code());
    }

    {
        let dlg_cl = dlg.clone();
        let parent_cl: Window = (*parent).clone();
        let cb = on_session.clone();
        let stop = stop_flag.clone();
        let fin = finished.clone();
        cookie_btn.connect_clicked(move |_| {
            stop.store(true, Ordering::Relaxed);
            fin.set(true);
            dlg_cl.close();
            show_cookie_login_dialog(&parent_cl, english, cb.clone());
        });
    }

    {
        let stop = stop_flag.clone();
        let fin = finished.clone();
        dlg.connect_close_request(move |_| {
            stop.store(true, Ordering::Relaxed);
            fin.set(true);
            glib::Propagation::Proceed
        });
    }

    let dlg_poll = dlg.clone();
    let qp = qr_pic.clone();
    let sl = status_lbl.clone();
    let cr = code_row.clone();
    let ce = code_entry.clone();
    let vb = verify_btn.clone();
    let vu = verify_url.clone();
    let fin = finished.clone();
    let stop = stop_flag.clone();
    let cb = on_session;
    glib::timeout_add_local(Duration::from_millis(120), move || {
        if fin.get() {
            return glib::ControlFlow::Break;
        }
        let batch: Vec<QrWorkerMsg> = msgs
            .lock()
            .ok()
            .map(|mut g| g.drain(..).collect())
            .unwrap_or_default();
        for m in batch {
            match m {
                QrWorkerMsg::Ready(q) => {
                    if let Some(tex) = render_qr_texture(&q.auth_url, 220) {
                        qp.set_paintable(Some(&tex));
                    }
                    sl.set_text(if english {
                        "Waiting for scan..."
                    } else {
                        "Ожидаю сканирования..."
                    });
                }
                QrWorkerMsg::Status(s) => sl.set_text(&s),
                QrWorkerMsg::NeedCode(s) => {
                    sl.set_text(&s);
                    cr.set_visible(true);
                    ce.grab_focus();
                }
                QrWorkerMsg::VerifyUrl(url) => {
                    *vu.borrow_mut() = Some(url);
                    vb.set_visible(true);
                    sl.set_text(if english {
                        "VK requested extra verification in browser"
                    } else {
                        "VK запросил дополнительную проверку в браузере"
                    });
                }
                QrWorkerMsg::Error(e) => sl.set_text(&e),
                QrWorkerMsg::LoggedIn(sess) => {
                    stop.store(true, Ordering::Relaxed);
                    fin.set(true);
                    cb(sess);
                    dlg_poll.close();
                    return glib::ControlFlow::Break;
                }
            }
        }
        glib::ControlFlow::Continue
    });

    dlg.present();
}

pub fn show_cookie_login_dialog(
    parent: &impl IsA<Window>,
    english: bool,
    on_session: Rc<dyn Fn(SessionData)>,
) {
    let parent = parent.as_ref();
    let s = i18n::tr(english);
    let dlg = Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(s.cookie_dlg_title)
        .default_width(540)
        .default_height(300)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);

    let help = Label::new(Some(s.cookie_dlg_help));
    help.set_wrap(true);
    help.set_xalign(0.0);

    let tv = TextView::new();
    tv.set_wrap_mode(gtk4::WrapMode::Char);
    let sw = ScrolledWindow::builder()
        .vexpand(true)
        .child(&tv)
        .build();
    sw.add_css_class("vk-entry");

    let row = GtkBox::new(Orientation::Horizontal, 8);
    let open_btn = Button::with_label(s.cookie_dlg_open_vk);
    open_btn.add_css_class("vk-btn");
    open_btn.connect_clicked(|_| open_uri("https://vk.ru/audio"));

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);

    let ok_btn = Button::with_label(s.cookie_dlg_ok);
    ok_btn.add_css_class("vk-btn");
    ok_btn.add_css_class("vk-btn-accent");
    let cancel_btn = Button::with_label(s.cookie_dlg_cancel);
    cancel_btn.add_css_class("vk-btn");

    row.append(&open_btn);
    row.append(&spacer);
    row.append(&ok_btn);
    row.append(&cancel_btn);

    root.append(&help);
    root.append(&sw);
    root.append(&row);
    dlg.set_child(Some(&root));

    {
        let dlg_cl = dlg.clone();
        cancel_btn.connect_clicked(move |_| dlg_cl.close());
    }
    {
        let dlg_cl = dlg.clone();
        let buf = tv.buffer();
        ok_btn.connect_clicked(move |_| {
            let (a, b) = buf.bounds();
            let raw = buf.text(&a, &b, false);
            let sess = SessionData::from_raw_cookie_input(raw.as_str());
            if !sess.is_valid() {
                show_message(&dlg_cl, s.cookie_dlg_title, s.bad_cookie_err);
                return;
            }
            on_session(sess);
            dlg_cl.close();
        });
    }
    dlg.present();
}

pub enum LbAction {
    Save(String, String),
    Remove,
}

pub fn show_listenbrainz_dialog(
    parent: &impl IsA<Window>,
    english: bool,
    has_existing: bool,
    on_done: Rc<dyn Fn(LbAction)>,
) {
    let parent = parent.as_ref();
    let s = i18n::tr(english);
    let dlg = Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(s.lb_dlg_title)
        .default_width(480)
        .resizable(false)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(14);
    root.set_margin_bottom(14);
    root.set_margin_start(14);
    root.set_margin_end(14);

    let help = Label::new(Some(if has_existing {
        s.lb_dlg_help_edit
    } else {
        s.lb_dlg_help_new
    }));
    help.set_wrap(true);
    help.set_xalign(0.0);

    let entry = Entry::builder()
        .visibility(false)
        .max_length(128)
        .build();
    entry.add_css_class("vk-entry");

    let row = GtkBox::new(Orientation::Horizontal, 8);
    let open_btn = Button::with_label(s.lb_dlg_open);
    open_btn.add_css_class("vk-btn");
    open_btn.connect_clicked(|_| open_uri("https://listenbrainz.org/settings/"));
    row.append(&open_btn);

    let cancelled = Rc::new(Cell::new(false));
    {
        let c = cancelled.clone();
        dlg.connect_close_request(move |_| {
            c.set(true);
            glib::Propagation::Proceed
        });
    }

    if has_existing {
        let rm_btn = Button::with_label(s.lb_dlg_remove);
        rm_btn.add_css_class("vk-btn");
        let dlg_cl = dlg.clone();
        let cb = on_done.clone();
        let c = cancelled.clone();
        rm_btn.connect_clicked(move |_| {
            c.set(true);
            cb(LbAction::Remove);
            dlg_cl.close();
        });
        row.append(&rm_btn);
    }

    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    row.append(&spacer);

    let ok_btn = Button::with_label(s.lb_dlg_ok);
    ok_btn.add_css_class("vk-btn");
    ok_btn.add_css_class("vk-btn-accent");
    let cancel_btn = Button::with_label(s.lb_dlg_cancel);
    cancel_btn.add_css_class("vk-btn");
    row.append(&ok_btn);
    row.append(&cancel_btn);

    root.append(&help);
    root.append(&entry);
    root.append(&row);
    dlg.set_child(Some(&root));

    {
        let dlg_cl = dlg.clone();
        let c = cancelled.clone();
        cancel_btn.connect_clicked(move |_| {
            c.set(true);
            dlg_cl.close();
        });
    }

    let validating = Rc::new(Cell::new(false));
    let submit = {
        let dlg_cl = dlg.clone();
        let en_cl = entry.clone();
        let ok_cl = ok_btn.clone();
        let cb = on_done;
        let c = cancelled;
        let v = validating;
        Rc::new(move || {
            if v.get() || c.get() {
                return;
            }
            let raw = en_cl.text().to_string();
            v.set(true);
            ok_cl.set_sensitive(false);
            en_cl.set_sensitive(false);
            let res_slot: Arc<Mutex<Option<Result<(String, String), String>>>> =
                Arc::new(Mutex::new(None));
            let res_bg = res_slot.clone();
            thread::spawn(move || {
                let r = listenbrainz::validate_token(&raw);
                if let Ok(mut g) = res_bg.lock() {
                    *g = Some(r);
                }
            });
            let dlg_t = dlg_cl.clone();
            let en_t = en_cl.clone();
            let ok_t = ok_cl.clone();
            let cb_t = cb.clone();
            let c_t = c.clone();
            let v_t = v.clone();
            glib::timeout_add_local(Duration::from_millis(80), move || {
                if c_t.get() {
                    return glib::ControlFlow::Break;
                }
                let opt = res_slot.lock().ok().and_then(|mut g| g.take());
                let Some(res) = opt else {
                    return glib::ControlFlow::Continue;
                };
                v_t.set(false);
                ok_t.set_sensitive(true);
                en_t.set_sensitive(true);
                match res {
                    Ok((tok, user)) => {
                        en_t.set_text("");
                        c_t.set(true);
                        cb_t(LbAction::Save(tok, user));
                        dlg_t.close();
                    }
                    Err(e) => {
                        show_message(
                            &dlg_t,
                            s.lb_dlg_title,
                            &format!("{}:\n{e}", s.lb_invalid_err),
                        );
                    }
                }
                glib::ControlFlow::Break
            });
        })
    };

    {
        let s1 = submit.clone();
        ok_btn.connect_clicked(move |_| s1());
    }
    entry.connect_activate(move |_| submit());
    dlg.present();
}
