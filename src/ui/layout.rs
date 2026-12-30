//! Pure responsive 3-panel + split-search + compact-height + mini-mode layout engine
//! using atomic borrow-free `DeferWindowPos`, cached `HRGN` updates, and targeted label repaints.

use super::{get_text, set_text, Controls, INTERACT};
use crate::config::AppConfig;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, DeleteObject, GetDC, GetTextExtentPoint32W, InvalidateRect, ReleaseDC,
    SelectObject, SetWindowRgn,
};
use windows::Win32::UI::Controls::LVM_SETCOLUMNWIDTH;
use windows::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, GetClientRect, GetWindowTextLengthW,
    SendMessageW, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
};

pub struct LayoutPlan {
    entries: Vec<(HWND, i32, i32, i32, i32, bool)>,
    repaint_labels: [HWND; 10],
    search_box_rc: Option<RECT>,
    q_search_box_rc: Option<RECT>,
    q_hdr_div_rc: Option<RECT>,
    player_div_rc: Option<RECT>,
    main_hwnd: HWND,
    pl_col_w: Option<i32>,
    q_col_w: Option<i32>,
    tr_cols: Option<[i32; 4]>,
    col_num_auto: bool,
    vk_cols: Option<[i32; 4]>,
    lv_playlists: HWND,
    lv_tracks: HWND,
    lv_vk_search: HWND,
    lv_queue: HWND,
    hdr_tracks: HWND,
    btn_shuffle_all: HWND,
    shuffle_all_compact: bool,
    english: bool,
}

#[inline]
/// Measures a tight, jitter-free width for `lbl_time` based on its digit bucket
/// (`"8:88 / 8:88"`, `"88:88 / 88:88"`, `"888:88 / 888:88"`) so `slider_seek` stretches cleanly.
fn measure_time_label_w(hwnd: HWND) -> i32 {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    let bucket = if len > 13 { 2 } else if len > 11 { 1 } else { 0 };
    thread_local! {
        static CACHED_TIME_W: std::cell::Cell<[i32; 3]> = const { std::cell::Cell::new([0; 3]) };
    }
    let cached = CACHED_TIME_W.with(|c| c.get());
    if cached[bucket] > 0 {
        return cached[bucket];
    }
    let sample = match bucket {
        2 => "888:88 / 888:88",
        1 => "88:88 / 88:88",
        _ => "8:88 / 8:88",
    };
    let w16: Vec<u16> = sample.encode_utf16().collect();
    let font = super::THEME.with(|t| t.get().font_normal);
    let w = unsafe {
        let hdc = GetDC(Some(hwnd));
        if hdc.is_invalid() {
            return if bucket == 2 { 94 } else if bucket == 1 { 76 } else { 64 };
        }
        let old = SelectObject(hdc, font.into());
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &w16, &mut sz);
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
        (sz.cx + 2).clamp(58, 108)
    };
    CACHED_TIME_W.with(|c| {
        let mut arr = c.get();
        arr[bucket] = w;
        c.set(arr);
    });
    w
}

fn has_text(hwnd: HWND) -> bool {
    unsafe { GetWindowTextLengthW(hwnd) > 0 }
}

/// Measures `lbl_ram_status` width with caching so repeated resize/drag events avoid `GetDC`.
fn measure_ram_label_w(hwnd: HWND, max_w: i32) -> i32 {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return 96;
    }
    thread_local! {
        static RAM_W_CACHE: std::cell::RefCell<(String, i32)> = const { std::cell::RefCell::new((String::new(), 0)) };
    }
    let txt = get_text(hwnd);
    if let Some(w) = RAM_W_CACHE.with(|c| {
        let r = c.borrow();
        (r.0 == txt && r.1 > 0).then_some(r.1)
    }) {
        return w.clamp(84, max_w.max(84));
    }
    let w16: Vec<u16> = txt.encode_utf16().collect();
    let font = super::THEME.with(|t| t.get().font_normal);
    let measured = unsafe {
        let hdc = GetDC(Some(hwnd));
        if hdc.is_invalid() {
            return 104.min(max_w);
        }
        let old = SelectObject(hdc, font.into());
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(hdc, &w16, &mut sz);
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
        sz.cx + 8
    };
    RAM_W_CACHE.with(|c| {
        *c.borrow_mut() = (txt, measured);
    });
    measured.clamp(84, max_w.max(84))
}

/// Pure geometry computation — never invokes Win32 move/redraw while `APP` is borrowed.
pub fn compute(ctrl: &Controls, cfg: &AppConfig, search_active: bool) -> LayoutPlan {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(ctrl.hwnd, &mut rc);
    }
    let w = (rc.right - rc.left).max(240);
    let h = (rc.bottom - rc.top).max(96);
    let pad = 8;

    let mut entries = Vec::with_capacity(32);
    let mut put = |hwnd: HWND, x: i32, y: i32, cw: i32, ch: i32, show: bool| {
        entries.push((hwnd, x, y, cw, ch, show));
    };

    let repaint_labels = [
        ctrl.lbl_now_playing,
        ctrl.lbl_ram_status,
        ctrl.lbl_time,
        ctrl.lbl_q_hdr,
        ctrl.lbl_vk_hdr,
        ctrl.btn_shuffle_all,
        ctrl.edit_search,
        ctrl.edit_queue_search,
        ctrl.btn_clear_search,
        ctrl.btn_clear_queue_search,
    ];
    let mut search_box_rc: Option<RECT> = None;
    let mut q_search_box_rc: Option<RECT> = None;
    let q_hdr_div_rc: Option<RECT>;
    let top_has_text = has_text(ctrl.edit_search);
    let q_has_text = has_text(ctrl.edit_queue_search);

    let time_w = measure_time_label_w(ctrl.lbl_time);

    // Ultra-mini mode (no 48x48 cover, 1-line title, extra room for Queue):
    //   - Two-line lists: switch whenever fewer than 2 full 40px tracks fit in the normal layout (h < 234).
    //     Below 234px, hiding the cover frees enough space for up to 3 full two-line tracks!
    //   - One-line lists: switch whenever fewer than 2 full 23px tracks fit (h < 196).
    //   - h < 130:        compact player WITH 48x48 cover + stacked Title/Artist, NO queue.
    let mini_h_threshold = if cfg.two_line_lists { 234 } else { 196 };
    if h < mini_h_threshold {
        for ctl in [
            ctrl.btn_shuffle_all,
            ctrl.btn_refresh,
            ctrl.lbl_search,
            ctrl.edit_search,
            ctrl.btn_clear_search,
            ctrl.btn_account,
            ctrl.btn_tray,
            ctrl.lv_playlists,
            ctrl.splitter_left,
            ctrl.hdr_tracks,
            ctrl.listview,
            ctrl.lbl_vk_hdr,
            ctrl.lv_vk_search,
            ctrl.splitter_right,
            ctrl.lbl_q_hdr,
            ctrl.edit_queue_search,
            ctrl.btn_clear_queue_search,
            ctrl.lbl_ram_status,
            ctrl.btn_lib_action,
        ] {
            put(ctl, 0, 0, 4, 4, false);
        }

        if h < 130 {
            put(ctrl.lv_queue, 0, 0, 4, 4, false);

            // Stacked mini player (99px tall — matches main bottom bar pixel-for-pixel!):
            //   [48x48 cover] + Title (top, bold) / Artist (bottom, muted)
            //   Full-width seekbar + time
            //   Transport buttons (+ volume slider when widened)
            let py = ((h - 99) / 2).max(4);
            let show_cover = w >= 232;
            let text_x = if show_cover {
                put(ctrl.cover_ctrl, pad, py, 48, 48, true);
                pad + 48 + 8
            } else {
                put(ctrl.cover_ctrl, 0, 0, 4, 4, false);
                pad
            };

            put(
                ctrl.lbl_now_playing,
                text_x,
                py,
                (w - text_x - pad).max(80),
                48,
                true,
            );

            let sy = py + 49;
            put(
                ctrl.slider_seek,
                pad,
                sy,
                (w - pad * 2 - time_w - 2).max(70),
                20,
                true,
            );
            put(ctrl.lbl_time, w - pad - time_w, sy + 1, time_w, 18, true);

            let cy = py + 71;
            let bh = 28;
            let gap = 6;
            let mut cx = pad;
            put(ctrl.btn_prev, cx, cy, 36, bh, true);
            cx += 36 + gap;
            put(ctrl.btn_play_pause, cx, cy, 44, bh, true);
            cx += 44 + gap;
            put(ctrl.btn_next, cx, cy, 36, bh, true);
            cx += 36 + gap + 6;

            if cx + 36 + gap + 36 <= w - pad {
                put(ctrl.btn_shuffle, cx, cy, 36, bh, true);
                cx += 36 + gap;
                put(ctrl.btn_repeat, cx, cy, 36, bh, true);
                cx += 36 + gap;
            } else {
                put(ctrl.btn_shuffle, 0, 0, 4, 4, false);
                put(ctrl.btn_repeat, 0, 0, 4, 4, false);
            }

            let vol_avail = w - pad - cx - 4;
            if vol_avail >= 60 {
                let vol_w = vol_avail.min(138);
                put(ctrl.slider_vol, w - pad - vol_w, cy + 3, vol_w, 22, true);
            } else {
                put(ctrl.slider_vol, 0, 0, 4, 4, false);
            }

            return LayoutPlan {
                entries,
                repaint_labels,
                search_box_rc: None,
                q_search_box_rc: None,
                q_hdr_div_rc: None,
                player_div_rc: None,
                main_hwnd: ctrl.hwnd,
                pl_col_w: None,
                q_col_w: None,
                tr_cols: None,
                col_num_auto: cfg.two_line_lists || cfg.col_num_custom <= 0,
                vk_cols: None,
                lv_playlists: ctrl.lv_playlists,
                lv_tracks: ctrl.listview,
                lv_vk_search: ctrl.lv_vk_search,
                lv_queue: ctrl.lv_queue,
                hdr_tracks: ctrl.hdr_tracks,
                btn_shuffle_all: ctrl.btn_shuffle_all,
                shuffle_all_compact: false,
                english: cfg.english,
            };
        }

        put(ctrl.cover_ctrl, 0, 0, 4, 4, false);

        let y1 = 6;
        put(ctrl.lbl_now_playing, pad, y1, w - pad * 2, 22, true);

        let y2 = y1 + 24;
        put(
            ctrl.slider_seek,
            pad,
            y2,
            (w - pad * 2 - time_w - 2).max(70),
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
            repaint_labels,
            search_box_rc: None,
            q_search_box_rc: None,
            q_hdr_div_rc: None,
            player_div_rc: None,
            main_hwnd: ctrl.hwnd,
            pl_col_w: None,
            q_col_w,
            tr_cols: None,
            col_num_auto: cfg.two_line_lists || cfg.col_num_custom <= 0,
            vk_cols: None,
            lv_playlists: ctrl.lv_playlists,
            lv_tracks: ctrl.listview,
            lv_vk_search: ctrl.lv_vk_search,
            lv_queue: ctrl.lv_queue,
            hdr_tracks: ctrl.hdr_tracks,
            btn_shuffle_all: ctrl.btn_shuffle_all,
            shuffle_all_compact: false,
            english: cfg.english,
        };
    }

    // Compact height: HIDE top bar so Queue gets extra height (2 full two-line tracks before top bar shows!).
    let show_top = if cfg.two_line_lists { h >= 270 } else { h >= 260 };
    let show_tracks = w >= 440;
    let mut shuffle_all_compact = false;
    let hdr_y = if show_top {
        let y0 = pad;
        let bh = 28;
        let tray_w = if w < 380 { 56 } else { 68 };
        let gear_w = 30;
        let right_x = w - pad - tray_w;
        put(ctrl.btn_tray, right_x, y0, tray_w, bh, true);
        let acc_x = right_x - 5 - gear_w;
        put(ctrl.btn_account, acc_x, y0, gear_w, bh, true);

        shuffle_all_compact = w < 420;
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
        let (active_edit, active_clear, inactive_edit, inactive_clear, has_txt) = if show_tracks {
            (
                ctrl.edit_search,
                ctrl.btn_clear_search,
                ctrl.edit_queue_search,
                ctrl.btn_clear_queue_search,
                top_has_text,
            )
        } else {
            (
                ctrl.edit_queue_search,
                ctrl.btn_clear_queue_search,
                ctrl.edit_search,
                ctrl.btn_clear_search,
                q_has_text,
            )
        };
        if !show_tracks {
            put(inactive_edit, 0, 0, 4, 4, false);
            put(inactive_clear, 0, 0, 4, 4, false);
        }
        if search_w >= 40 {
            let box_rc = RECT {
                left: x,
                top: y0 + 1,
                right: x + search_w,
                bottom: y0 + bh - 1,
            };
            search_box_rc = Some(box_rc);
            let clear_w = if has_txt { 20 } else { 0 };
            let edit_h = 18;
            let edit_y = box_rc.top + ((box_rc.bottom - box_rc.top) - edit_h) / 2;
            put(
                active_edit,
                box_rc.left + 8,
                edit_y,
                (search_w - 14 - clear_w).max(16),
                edit_h,
                true,
            );
            if has_txt {
                put(
                    active_clear,
                    box_rc.right - 22,
                    box_rc.top + ((box_rc.bottom - box_rc.top) - 18) / 2,
                    18,
                    18,
                    true,
                );
            } else {
                put(active_clear, 0, 0, 4, 4, false);
            }
        } else {
            put(active_edit, 0, 0, 4, 4, false);
            put(active_clear, 0, 0, 4, 4, false);
        }
        y0 + bh + 8
    } else {
        for ctl in [
            ctrl.btn_shuffle_all,
            ctrl.btn_refresh,
            ctrl.lbl_search,
            ctrl.edit_search,
            ctrl.btn_clear_search,
            ctrl.btn_account,
            ctrl.btn_tray,
        ] {
            put(ctl, 0, 0, 4, 4, false);
        }
        pad
    };

    // Middle area:
    //   w >= 680: [Playlists] | [Tracks (+ optional VK Search split)] | [Queue]
    //   w >= 440: [Tracks (+ optional VK Search split)] | [Queue]
    //   w <  440: [Queue] ONLY
    let bottom_h = 110;
    let hdr_h = 24;
    let mid_y = hdr_y + hdr_h;
    let mid_h = (h - mid_y - bottom_h - pad).max(40);

    let py = mid_y + mid_h + 10;
    let div_y = py - 5;
    let v_div_h = (div_y - hdr_y).max(40);
    let split_w = 2;
    let show_pl = w >= 680;
    let mut pl_col_w = None;
    let mut tr_cols = None;
    let col_num_auto = cfg.two_line_lists || cfg.col_num_custom <= 0;
    let mut vk_cols = None;
    let q_col_w;

    if show_tracks {
        let mut tracks_x = pad;
        let tracks_right;

        if show_pl {
            let pl_w = cfg.playlist_width.clamp(100, (w - 440).max(110));
            let pl_list_w = (pl_w - 6).max(80);
            put(ctrl.lv_playlists, pad, hdr_y, pl_list_w, mid_h + hdr_h, true);
            put(ctrl.splitter_left, pad + pl_w - 1, hdr_y, split_w, v_div_h, true);
            pl_col_w = Some(pl_list_w.max(70));
            tracks_x = pad + pl_w + 1;
        } else {
            put(ctrl.lv_playlists, 0, 0, 4, 4, false);
            put(ctrl.splitter_left, 0, 0, 4, 4, false);
        }

        let min_tracks = if show_pl { 220 } else { 190 };
        let max_q = (w - pad - tracks_x - min_tracks - 10).max(110);
        let q_w = cfg.queue_width.clamp(110, max_q);
        let q_x = w - pad - q_w;
        put(ctrl.splitter_right, q_x - 5, hdr_y, split_w, v_div_h, true);
        if q_w >= 190 {
            let q_search_w = (q_w / 2 - 4).clamp(70, 118);
            let q_hdr_w = (q_w - q_search_w - 14).max(56);
            put(ctrl.lbl_q_hdr, q_x + 8, hdr_y + 3, q_hdr_w, hdr_h - 6, true);
            let q_box = RECT {
                left: q_x + q_w - q_search_w - 3,
                top: hdr_y + 2,
                right: q_x + q_w - 3,
                bottom: hdr_y + hdr_h - 2,
            };
            q_search_box_rc = Some(q_box);
            let clear_w = if q_has_text { 16 } else { 0 };
            let edit_h = 16;
            let edit_y = q_box.top + ((q_box.bottom - q_box.top) - edit_h) / 2;
            put(
                ctrl.edit_queue_search,
                q_box.left + 6,
                edit_y,
                (q_search_w - 10 - clear_w).max(20),
                edit_h,
                true,
            );
            if q_has_text {
                put(
                    ctrl.btn_clear_queue_search,
                    q_box.right - 18,
                    q_box.top + ((q_box.bottom - q_box.top) - 16) / 2,
                    16,
                    16,
                    true,
                );
            } else {
                put(ctrl.btn_clear_queue_search, 0, 0, 4, 4, false);
            }
        } else {
            put(ctrl.lbl_q_hdr, q_x + 8, hdr_y + 3, (q_w - 14).max(40), hdr_h - 6, true);
            put(ctrl.edit_queue_search, 0, 0, 4, 4, false);
            put(ctrl.btn_clear_queue_search, 0, 0, 4, 4, false);
        }
        put(ctrl.lv_queue, q_x + 2, mid_y + 1, (q_w - 2).max(80), (mid_h - 1).max(30), true);
        q_hdr_div_rc = Some(RECT {
            left: q_x + 2,
            top: hdr_y,
            right: q_x + q_w,
            bottom: hdr_y + hdr_h,
        });
        q_col_w = Some((q_w - 19).max(70));
        tracks_right = q_x - 9;

        let tracks_w = (tracks_right - tracks_x).max(160);
        put(ctrl.hdr_tracks, tracks_x, hdr_y, tracks_w, hdr_h, true);

        let inner_w = (tracks_w - 17).max(120);
        // Automatic tight `#` column:
        //   - 30 px whenever all visible rows are <= 999 (minimal neat width for 1..999, no wasted side space!)
        //   - 42 px ONLY when track 1000+ is actually on screen (one single threshold, zero scroll jitter!)
        // Compact `Время`: 38 px row cell; header label borrows the scrollbar strip above it.
        let row_count = unsafe { SendMessageW(ctrl.listview, 0x1004 /* LVM_GETITEMCOUNT */, None, None).0.max(0) };
        let top_idx = unsafe { SendMessageW(ctrl.listview, 0x1027 /* LVM_GETTOPINDEX */, None, None).0.max(0) };
        let page = unsafe { SendMessageW(ctrl.listview, 0x1028 /* LVM_GETCOUNTPERPAGE */, None, None).0.max(1) };
        let max_vis_num = (top_idx + page).min(row_count);
        let auto_num_w = if max_vis_num >= 1000 { 42 } else { 30 };
        let col_num = if cfg.show_col_num {
            let want = if !cfg.two_line_lists && cfg.col_num_custom > 0 {
                cfg.col_num_custom
            } else {
                auto_num_w
            };
            want.clamp(24, (inner_w / 4).max(24))
        } else {
            0
        };
        let col_time = if cfg.show_col_time {
            let want = if !cfg.two_line_lists && cfg.col_time_custom > 0 {
                cfg.col_time_custom
            } else {
                38
            };
            want.clamp(24, (inner_w / 3).max(24))
        } else {
            0
        };
        // Strict invariant: `col_num + col_artist + col_title + col_time == inner_w`
        // so the Time column can NEVER be pushed off-screen at any window width!
        let rem = (inner_w - col_num - col_time).max(40);
        let min_each = (rem / 2).min(56);
        let col_artist = cfg.col_artist_w.clamp(min_each, (rem - min_each).max(min_each));
        let col_title = (rem - col_artist).max(0);
        let cols = [col_num, col_artist, col_title, col_time];
        tr_cols = Some(cols);

        if search_active && mid_h >= 120 {
            let vk_hdr_h = 20;
            let local_h = (mid_h - vk_hdr_h) / 2;
            let vk_hdr_y = mid_y + local_h + 2;
            let vk_y = vk_hdr_y + vk_hdr_h;
            let vk_h = (mid_y + mid_h - vk_y).max(30);

            put(ctrl.listview, tracks_x, mid_y, tracks_w, local_h, true);
            put(
                ctrl.lbl_vk_hdr,
                tracks_x + 2,
                vk_hdr_y,
                tracks_w - 4,
                vk_hdr_h - 2,
                true,
            );
            put(ctrl.lv_vk_search, tracks_x, vk_y, tracks_w, vk_h, true);
            vk_cols = Some(cols);
        } else {
            put(ctrl.listview, tracks_x, mid_y, tracks_w, mid_h, true);
            put(ctrl.lbl_vk_hdr, 0, 0, 4, 4, false);
            put(ctrl.lv_vk_search, 0, 0, 4, 4, false);
        }
    } else {
        for ctl in [
            ctrl.lv_playlists,
            ctrl.splitter_left,
            ctrl.hdr_tracks,
            ctrl.listview,
            ctrl.lbl_vk_hdr,
            ctrl.lv_vk_search,
            ctrl.splitter_right,
        ] {
            put(ctl, 0, 0, 4, 4, false);
        }
        let full_w = w - pad * 2;
        put(ctrl.lbl_q_hdr, pad + 8, hdr_y + 3, (full_w - 16).max(40), hdr_h - 6, true);
        if !show_top {
            put(ctrl.edit_queue_search, 0, 0, 4, 4, false);
            put(ctrl.btn_clear_queue_search, 0, 0, 4, 4, false);
        }
        put(ctrl.lv_queue, pad, mid_y + 1, full_w, (mid_h - 1).max(30), true);
        q_hdr_div_rc = Some(RECT {
            left: pad,
            top: hdr_y,
            right: pad + full_w,
            bottom: hdr_y + hdr_h,
        });
        q_col_w = Some((full_w - 17).max(70));
    }

    // Bottom bar (99px content, pixel-aligned with ultra-mini):
    //   [48x48 cover] + Stacked Title (top, bold) / Artist (bottom, muted) + optional temp status
    //   Full-width seekbar + tight measured time
    //   Transport buttons + volume slider
    let player_div_rc = Some(RECT {
        left: 0,
        top: div_y,
        right: w,
        bottom: div_y + 1,
    });
    let show_cover = w >= 232;
    let text_x = if show_cover {
        put(ctrl.cover_ctrl, pad, py, 48, 48, true);
        pad + 48 + 8
    } else {
        put(ctrl.cover_ctrl, 0, 0, 4, 4, false);
        pad
    };

    let show_status = w >= 580 && has_text(ctrl.lbl_ram_status);
    if show_status {
        let avail_after_cover = (w - text_x - pad - 10).max(160);
        let max_ram = (avail_after_cover * 40 / 100).clamp(110, 280);
        let ram_w = measure_ram_label_w(ctrl.lbl_ram_status, max_ram);
        put(
            ctrl.lbl_now_playing,
            text_x,
            py,
            (w - text_x - pad - ram_w - 8).max(80),
            48,
            true,
        );
        put(ctrl.lbl_ram_status, w - pad - ram_w, py + 4, ram_w, 20, true);
    } else {
        put(
            ctrl.lbl_now_playing,
            text_x,
            py,
            (w - text_x - pad).max(80),
            48,
            true,
        );
        put(ctrl.lbl_ram_status, 0, 0, 4, 4, false);
    }

    let sy = py + 49;
    put(
        ctrl.slider_seek,
        pad,
        sy,
        (w - pad * 2 - time_w - 2).max(70),
        20,
        true,
    );
    put(ctrl.lbl_time, w - pad - time_w, sy + 1, time_w, 18, true);

    let cy = py + 71;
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

    if cx + 32 <= w - pad {
        put(ctrl.btn_lib_action, cx, cy, 32, 28, true);
        cx += 32 + gap;
    } else {
        put(ctrl.btn_lib_action, 0, 0, 4, 4, false);
    }

    let vol_avail = w - pad - cx - 4;
    if vol_avail >= 60 {
        let vol_w = vol_avail.min(138);
        put(ctrl.slider_vol, w - pad - vol_w, cy + 3, vol_w, 22, true);
    } else {
        put(ctrl.slider_vol, 0, 0, 4, 4, false);
    }

    LayoutPlan {
        entries,
        repaint_labels,
        search_box_rc,
        q_search_box_rc,
        q_hdr_div_rc,
        player_div_rc,
        main_hwnd: ctrl.hwnd,
        pl_col_w,
        q_col_w,
        tr_cols,
        col_num_auto,
        vk_cols,
        lv_playlists: ctrl.lv_playlists,
        lv_tracks: ctrl.listview,
        lv_vk_search: ctrl.lv_vk_search,
        lv_queue: ctrl.lv_queue,
        hdr_tracks: ctrl.hdr_tracks,
        btn_shuffle_all: ctrl.btn_shuffle_all,
        shuffle_all_compact,
        english: cfg.english,
    }
}

/// Applies the precomputed plan atomically with ZERO `APP` RefCell borrow held,
/// caching `HRGN` dimensions so keystrokes & unchanged panels cause zero GDI region churn.
pub fn apply(plan: &LayoutPlan) {
    unsafe {
        // Update `INTERACT.col_widths` BEFORE `EndDeferWindowPos` so any synchronous WM_PAINT
        // fired by Windows during window resizing already renders with the NEW column geometry!
        let cols_changed = INTERACT.with(|s| {
            let mut st = s.get();
            st.col_num_auto = plan.col_num_auto;
            let ch = if let Some(cols) = plan.tr_cols {
                let c = st.col_widths != cols;
                st.col_widths = cols;
                c
            } else {
                false
            };
            s.set(st);
            ch
        });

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

        // Update rounded regions AND remember which ListViews changed size so we fully repaint them
        // (prevents partial stale-column slices like missing Time column after resizing!).
        let mut rgn_changed = [false; 4];
        for &(hwnd, _, _, cw, ch, show) in &plan.entries {
            let slot = if hwnd == plan.lv_playlists {
                Some(0)
            } else if hwnd == plan.lv_tracks {
                Some(1)
            } else if hwnd == plan.lv_vk_search {
                Some(2)
            } else if hwnd == plan.lv_queue {
                Some(3)
            } else {
                None
            };
            if let Some(idx) = slot {
                if show && cw > 24 && ch > 24 {
                    let changed = INTERACT.with(|s| {
                        let mut st = s.get();
                        if st.lv_rgn_sizes[idx] != (cw, ch) {
                            st.lv_rgn_sizes[idx] = (cw, ch);
                            s.set(st);
                            true
                        } else {
                            false
                        }
                    });
                    if changed {
                        rgn_changed[idx] = true;
                        let rgn = CreateRoundRectRgn(0, 0, cw + 1, ch + 1, 8, 8);
                        if SetWindowRgn(hwnd, Some(rgn), true) == 0 {
                            let _ = DeleteObject(rgn.into());
                        }
                    }
                }
            }
        }

        thread_local! {
            static LAST_APPLIED: std::cell::RefCell<LastApplied> = std::cell::RefCell::new(LastApplied::default());
        }
        #[derive(Default)]
        struct LastApplied {
            pl_col: i32,
            q_col: i32,
            tr_cols: [i32; 4],
            vk_cols: [i32; 4],
            shuffle_compact: Option<(bool, bool)>, // (compact, english)
        }

        LAST_APPLIED.with(|la| {
            let mut last = la.borrow_mut();
            if let Some(w) = plan.pl_col_w {
                if last.pl_col != w {
                    last.pl_col = w;
                    SendMessageW(
                        plan.lv_playlists,
                        LVM_SETCOLUMNWIDTH,
                        Some(WPARAM(0)),
                        Some(LPARAM(w as isize)),
                    );
                }
                if rgn_changed[0] {
                    let _ = InvalidateRect(Some(plan.lv_playlists), None, false);
                }
            }
            if let Some(w) = plan.q_col_w {
                if last.q_col != w {
                    last.q_col = w;
                    SendMessageW(
                        plan.lv_queue,
                        LVM_SETCOLUMNWIDTH,
                        Some(WPARAM(0)),
                        Some(LPARAM(w as isize)),
                    );
                }
                if rgn_changed[3] {
                    let _ = InvalidateRect(Some(plan.lv_queue), None, false);
                }
            }
            if let Some(cols) = plan.tr_cols {
                if last.tr_cols != cols {
                    last.tr_cols = cols;
                    for (idx, &cw) in cols.iter().enumerate() {
                        SendMessageW(
                            plan.lv_tracks,
                            LVM_SETCOLUMNWIDTH,
                            Some(WPARAM(idx)),
                            Some(LPARAM(cw as isize)),
                        );
                    }
                }
                if cols_changed || rgn_changed[1] {
                    let _ = InvalidateRect(Some(plan.hdr_tracks), None, false);
                    let _ = InvalidateRect(Some(plan.lv_tracks), None, false);
                }
            }
            if let Some(cols) = plan.vk_cols {
                if last.vk_cols != cols {
                    last.vk_cols = cols;
                    for (idx, &cw) in cols.iter().enumerate() {
                        SendMessageW(
                            plan.lv_vk_search,
                            LVM_SETCOLUMNWIDTH,
                            Some(WPARAM(idx)),
                            Some(LPARAM(cw as isize)),
                        );
                    }
                }
                if cols_changed || rgn_changed[2] {
                    let _ = InvalidateRect(Some(plan.lv_vk_search), None, false);
                }
            }

            let skey = (plan.shuffle_all_compact, plan.english);
            if last.shuffle_compact != Some(skey) {
                last.shuffle_compact = Some(skey);
                let t = super::i18n::tr(plan.english);
                let want = if plan.shuffle_all_compact {
                    t.mix_short
                } else {
                    t.shuffle_all
                };
                set_text(plan.btn_shuffle_all, want);
            }
        });

        let (old_s, old_q, old_qh, old_p) = INTERACT.with(|s| {
            let mut st = s.get();
            let prev = (
                st.search_box_rc,
                st.q_search_box_rc,
                st.q_hdr_div_rc,
                st.player_div_rc,
            );
            st.search_box_rc = plan.search_box_rc.unwrap_or_default();
            st.q_search_box_rc = plan.q_search_box_rc.unwrap_or_default();
            st.q_hdr_div_rc = plan.q_hdr_div_rc.unwrap_or_default();
            st.player_div_rc = plan.player_div_rc.unwrap_or_default();
            s.set(st);
            prev
        });
        let new_s = plan.search_box_rc.unwrap_or_default();
        let new_q = plan.q_search_box_rc.unwrap_or_default();
        let new_qh = plan.q_hdr_div_rc.unwrap_or_default();
        let new_p = plan.player_div_rc.unwrap_or_default();
        let any_rect_changed = old_s != new_s || old_q != new_q || old_qh != new_qh || old_p != new_p;
        if any_rect_changed {
            for (old, new) in [(old_s, new_s), (old_q, new_q), (old_qh, new_qh), (old_p, new_p)] {
                if old != new {
                    for rc in [old, new] {
                        if rc.right > rc.left && rc.bottom > rc.top {
                            let _ = InvalidateRect(Some(plan.main_hwnd), Some(&rc), true);
                        }
                    }
                }
            }
        }

        if any_rect_changed || cols_changed || rgn_changed.iter().any(|&b| b) {
            for &lbl in &plan.repaint_labels {
                let _ = InvalidateRect(Some(lbl), None, true);
            }
        }
    }
}
