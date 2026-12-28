//! Pure responsive 3-panel + mini-mode layout engine using atomic borrow-free `DeferWindowPos`.

use super::{get_text, set_text, Controls, INTERACT};
use crate::config::AppConfig;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::UI::Controls::LVM_SETCOLUMNWIDTH;
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetClientRect, SendMessageW,
    SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
};

pub struct LayoutPlan {
    entries: Vec<(HWND, i32, i32, i32, i32, bool)>,
    pl_col_w: Option<i32>,
    q_col_w: Option<i32>,
    tr_cols: Option<[i32; 4]>,
    lv_playlists: HWND,
    lv_tracks: HWND,
    lv_queue: HWND,
    hdr_tracks: HWND,
    btn_shuffle_all: HWND,
    shuffle_all_compact: bool,
}

/// Pure geometry computation — never invokes Win32 move/redraw while `APP` is borrowed.
pub fn compute(ctrl: &Controls, cfg: &AppConfig) -> LayoutPlan {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(ctrl.hwnd, &mut rc);
    }
    let w = (rc.right - rc.left).max(240);
    let h = (rc.bottom - rc.top).max(96);
    let pad = 8;

    let mut entries = Vec::with_capacity(28);
    let mut put = |hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32, show: bool| {
        entries.push((hwnd, x, y, cw, ch, show));
    };

    // Mini-mode activates on short height (< 220px). If there is room below the controls,
    // fill it with the Queue list so there is NEVER a blank empty void like in a tall mini box!
    if h < 220 {
        for ctl in [
            ctrl.btn_shuffle_all,
            ctrl.btn_refresh,
            ctrl.lbl_search,
            ctrl.edit_search,
            ctrl.btn_account,
            ctrl.btn_tray,
            ctrl.lbl_pl_hdr,
            ctrl.lv_playlists,
            ctrl.splitter_left,
            ctrl.hdr_tracks,
            ctrl.listview,
            ctrl.splitter_right,
            ctrl.lbl_q_hdr,
            ctrl.lbl_ram_status,
        ] {
            put(ctl, 0, 0, 4, 4, false);
        }

        let y1 = 6;
        put(ctrl.lbl_now_playing, pad, y1, w - pad * 2, 22, true);

        let y2 = y1 + 24;
        let time_w = 78;
        put(
            ctrl.slider_seek,
            pad,
            y2,
            (w - pad * 2 - time_w - 4).max(70),
            22,
            true,
        );
        put(ctrl.lbl_time, w - pad - time_w, y2 + 2, time_w, 18, true);

        let y3 = y2 + 26;
        let bh = 28;
        let gap = 5;
        let mut cx = pad;
        put(ctrl.btn_prev, cx, y3, 34, bh, true);
        cx += 34 + gap;
        put(ctrl.btn_play_pause, cx, y3, 42, bh, true);
        cx += 42 + gap;
        put(ctrl.btn_next, cx, y3, 34, bh, true);
        cx += 34 + gap;

        if w >= 295 {
            put(ctrl.btn_shuffle, cx, y3, 34, bh, true);
            cx += 34 + gap;
            put(ctrl.btn_repeat, cx, y3, 34, bh, true);
            cx += 34 + gap;
        } else {
            put(ctrl.btn_shuffle, 0, 0, 4, 4, false);
            put(ctrl.btn_repeat, 0, 0, 4, 4, false);
        }

        let vol_avail = w - pad - cx - 4;
        if vol_avail >= 64 {
            let vol_w = vol_avail.min(110);
            put(ctrl.slider_vol, w - pad - vol_w, y3 + 3, vol_w, 22, true);
        } else {
            put(ctrl.slider_vol, 0, 0, 4, 4, false);
        }

        let q_y = y3 + bh + 6;
        let q_h = h - q_y - 6;
        let mut q_col_w = None;
        if q_h >= 34 {
            put(ctrl.lv_queue, pad, q_y, w - pad * 2, q_h, true);
            q_col_w = Some((w - pad * 2 - 18).max(70));
        } else {
            put(ctrl.lv_queue, 0, 0, 4, 4, false);
        }

        return LayoutPlan {
            entries,
            pl_col_w: None,
            q_col_w,
            tr_cols: None,
            lv_playlists: ctrl.lv_playlists,
            lv_tracks: ctrl.listview,
            lv_queue: ctrl.lv_queue,
            hdr_tracks: ctrl.hdr_tracks,
            btn_shuffle_all: ctrl.btn_shuffle_all,
            shuffle_all_compact: false,
        };
    }

    // Top bar
    let y0 = pad;
    let bh = 28;
    let tray_w = if w < 380 { 56 } else { 68 };
    let acc_w = if w < 380 { 72 } else { 82 };
    let right_x = w - pad - tray_w;
    put(ctrl.btn_tray, right_x, y0, tray_w, bh, true);
    let acc_x = right_x - 5 - acc_w;
    put(ctrl.btn_account, acc_x, y0, acc_w, bh, true);

    let shuffle_all_compact = w < 420;
    let shuf_all_w = if shuffle_all_compact { 54 } else { 126 };
    let mut x = pad;
    put(ctrl.btn_shuffle_all, x, y0, shuf_all_w, bh, true);
    x += shuf_all_w + 5;
    put(ctrl.btn_refresh, x, y0, 30, bh, true);
    x += 30 + 8;

    if w >= 450 {
        put(ctrl.lbl_search, x, y0 + 5, 44, 20, true);
        x += 46;
    } else {
        put(ctrl.lbl_search, 0, 0, 4, 4, false);
    }

    let search_w = acc_x - 8 - x;
    if search_w >= 36 {
        put(ctrl.edit_search, x, y0 + 2, search_w, bh - 4, true);
    } else {
        put(ctrl.edit_search, 0, 0, 4, 4, false);
    }

    // Middle area: [Playlists] | [Tracks + Dark Header] | [Queue]
    let bottom_h = 94;
    let hdr_y = y0 + bh + 8;
    let hdr_h = 22;
    let mid_y = hdr_y + hdr_h;
    let mid_h = (h - mid_y - bottom_h - pad).max(60);

    let split_w = 7;
    // Narrow-window collapse priority:
    //   w >= 680: [Playlists] | [Tracks] | [Queue]
    //   w >= 440: [Tracks] | [Queue]
    //   w <  440: [Queue] ONLY (never falls back to "all tracks" at minimum width!)
    let show_pl = w >= 680;
    let show_tracks = w >= 440;
    let mut pl_col_w = None;
    let mut tr_cols = None;
    let q_col_w;

    if show_tracks {
        let mut tracks_x = pad;
        let tracks_right;

        if show_pl {
            let pl_w = cfg.playlist_width.clamp(100, (w - 440).max(110));
            put(ctrl.lbl_pl_hdr, pad + 2, hdr_y + 2, pl_w - 4, hdr_h - 2, true);
            put(ctrl.lv_playlists, pad, mid_y, pl_w, mid_h, true);
            put(ctrl.splitter_left, pad + pl_w, mid_y, split_w, mid_h, true);
            pl_col_w = Some((pl_w - 18).max(70));
            tracks_x = pad + pl_w + split_w;
        } else {
            put(ctrl.lbl_pl_hdr, 0, 0, 4, 4, false);
            put(ctrl.lv_playlists, 0, 0, 4, 4, false);
            put(ctrl.splitter_left, 0, 0, 4, 4, false);
        }

        let min_tracks = if show_pl { 220 } else { 190 };
        let max_q = (w - pad - tracks_x - min_tracks - split_w).max(110);
        let q_w = cfg.queue_width.clamp(110, max_q);
        let q_x = w - pad - q_w;
        put(ctrl.splitter_right, q_x - split_w, mid_y, split_w, mid_h, true);
        put(ctrl.lbl_q_hdr, q_x + 2, hdr_y + 2, q_w - 4, hdr_h - 2, true);
        put(ctrl.lv_queue, q_x, mid_y, q_w, mid_h, true);
        q_col_w = Some((q_w - 18).max(70));
        tracks_right = q_x - split_w;

        let tracks_w = (tracks_right - tracks_x).max(160);
        put(ctrl.hdr_tracks, tracks_x, hdr_y, tracks_w, hdr_h, true);
        put(ctrl.listview, tracks_x, mid_y, tracks_w, mid_h, true);

        let inner_w = (tracks_w - 18).max(140);
        let col_num = cfg.col_num_w.clamp(32, (inner_w / 3).max(36));
        let col_time = cfg.col_time_w.clamp(46, (inner_w / 3).max(50));
        let rem = (inner_w - col_num - col_time).max(80);
        let col_artist = cfg.col_artist_w.clamp(56, (rem - 56).max(56));
        let col_title = (rem - col_artist).max(56);
        tr_cols = Some([col_num, col_artist, col_title, col_time]);
    } else {
        for ctl in [
            ctrl.lbl_pl_hdr,
            ctrl.lv_playlists,
            ctrl.splitter_left,
            ctrl.hdr_tracks,
            ctrl.listview,
            ctrl.splitter_right,
        ] {
            put(ctl, 0, 0, 4, 4, false);
        }
        let full_w = w - pad * 2;
        put(ctrl.lbl_q_hdr, pad + 2, hdr_y + 2, full_w - 4, hdr_h - 2, true);
        put(ctrl.lv_queue, pad, mid_y, full_w, mid_h, true);
        q_col_w = Some((full_w - 18).max(70));
    }

    // Bottom bar
    let py = mid_y + mid_h + pad;
    if w >= 380 {
        let ram_w = (w / 3).clamp(155, 255);
        put(
            ctrl.lbl_now_playing,
            pad,
            py,
            (w - pad * 2 - ram_w - 8).max(90),
            22,
            true,
        );
        put(ctrl.lbl_ram_status, w - pad - ram_w, py + 2, ram_w, 20, true);
    } else {
        put(ctrl.lbl_now_playing, pad, py, w - pad * 2, 22, true);
        put(ctrl.lbl_ram_status, 0, 0, 4, 4, false);
    }

    let sy = py + 24;
    let time_w = 84;
    put(
        ctrl.slider_seek,
        pad,
        sy,
        (w - pad * 2 - time_w - 6).max(80),
        24,
        true,
    );
    put(ctrl.lbl_time, w - pad - time_w, sy + 3, time_w, 20, true);

    let cy = sy + 28;
    let gap = 6;
    let mut cx = pad;
    put(ctrl.btn_prev, cx, cy, 36, 28, true);
    cx += 36 + gap;
    put(ctrl.btn_play_pause, cx, cy, 44, 28, true);
    cx += 44 + gap;
    put(ctrl.btn_next, cx, cy, 36, 28, true);
    cx += 36 + gap + 6;
    put(ctrl.btn_shuffle, cx, cy, 36, 28, true);
    cx += 36 + gap;
    put(ctrl.btn_repeat, cx, cy, 36, 28, true);
    cx += 36 + gap;

    let vol_avail = w - pad - cx - 4;
    if vol_avail >= 60 {
        let vol_w = vol_avail.min(138);
        put(ctrl.slider_vol, w - pad - vol_w, cy + 2, vol_w, 24, true);
    } else {
        put(ctrl.slider_vol, 0, 0, 4, 4, false);
    }

    LayoutPlan {
        entries,
        pl_col_w,
        q_col_w,
        tr_cols,
        lv_playlists: ctrl.lv_playlists,
        lv_tracks: ctrl.listview,
        lv_queue: ctrl.lv_queue,
        hdr_tracks: ctrl.hdr_tracks,
        btn_shuffle_all: ctrl.btn_shuffle_all,
        shuffle_all_compact,
    }
}

/// Applies the precomputed plan atomically with ZERO `APP` RefCell borrow held.
pub fn apply(plan: &LayoutPlan) {
    unsafe {
        if let Ok(mut hdwp) = BeginDeferWindowPos(plan.entries.len() as i32) {
            for &(hwnd, x, y, cw, ch, show) in &plan.entries {
                let flags = SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
                if let Ok(next) = DeferWindowPos(hdwp, hwnd, None, x, y, cw.max(4), ch.max(4), flags)
                {
                    hdwp = next;
                }
            }
            let _ = EndDeferWindowPos(hdwp);
        }

        if let Some(w) = plan.pl_col_w {
            SendMessageW(
                plan.lv_playlists,
                LVM_SETCOLUMNWIDTH,
                Some(WPARAM(0)),
                Some(LPARAM(w as isize)),
            );
        }
        if let Some(w) = plan.q_col_w {
            SendMessageW(
                plan.lv_queue,
                LVM_SETCOLUMNWIDTH,
                Some(WPARAM(0)),
                Some(LPARAM(w as isize)),
            );
        }
        if let Some(cols) = plan.tr_cols {
            INTERACT.with(|s| {
                let mut st = s.get();
                st.col_widths = cols;
                s.set(st);
            });
            for (idx, &cw) in cols.iter().enumerate() {
                SendMessageW(
                    plan.lv_tracks,
                    LVM_SETCOLUMNWIDTH,
                    Some(WPARAM(idx)),
                    Some(LPARAM(cw as isize)),
                );
            }
            let _ = InvalidateRect(Some(plan.hdr_tracks), None, false);
        }

        let want = if plan.shuffle_all_compact {
            "Микс"
        } else {
            "Перемешать всё"
        };
        if get_text(plan.btn_shuffle_all) != want {
            set_text(plan.btn_shuffle_all, want);
        }
    }
}
