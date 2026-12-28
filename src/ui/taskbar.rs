//! Native Windows taskbar thumbnail toolbar buttons (`ITaskbarList3`: Prev / Play-Pause / Next).
//! Zero external crates, ~0 KB RAM overhead, crisp 16x16 white vector icons.

use super::to_wide;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::CreateBitmap;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TaskbarList, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

pub const THUMB_PREV_ID: u32 = 401;
pub const THUMB_PLAY_PAUSE_ID: u32 = 402;
pub const THUMB_NEXT_ID: u32 = 403;

pub struct TaskbarControls {
    list: Option<ITaskbarList3>,
    icon_prev: HICON,
    icon_play: HICON,
    icon_pause: HICON,
    icon_next: HICON,
    added: bool,
}

impl TaskbarControls {
    pub fn new() -> Self {
        Self {
            list: None,
            icon_prev: make_glyph_icon(Glyph::Prev),
            icon_play: make_glyph_icon(Glyph::Play),
            icon_pause: make_glyph_icon(Glyph::Pause),
            icon_next: make_glyph_icon(Glyph::Next),
            added: false,
        }
    }

    pub fn install(&mut self, hwnd: HWND, playing: bool) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let tbl: ITaskbarList3 = match CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
                Ok(t) => t,
                Err(_) => return,
            };
            if tbl.HrInit().is_err() {
                return;
            }
            let buttons = [
                make_button(THUMB_PREV_ID, self.icon_prev, "Prev"),
                make_button(
                    THUMB_PLAY_PAUSE_ID,
                    if playing { self.icon_pause } else { self.icon_play },
                    if playing { "Pause" } else { "Play" },
                ),
                make_button(THUMB_NEXT_ID, self.icon_next, "Next"),
            ];
            if tbl.ThumbBarAddButtons(hwnd, &buttons).is_ok() {
                self.list = Some(tbl);
                self.added = true;
            }
        }
    }

    pub fn update_playing(&self, hwnd: HWND, playing: bool) {
        if !self.added {
            return;
        }
        let Some(ref tbl) = self.list else {
            return;
        };
        let btn = [make_button(
            THUMB_PLAY_PAUSE_ID,
            if playing { self.icon_pause } else { self.icon_play },
            if playing { "Pause" } else { "Play" },
        )];
        unsafe {
            let _ = tbl.ThumbBarUpdateButtons(hwnd, &btn);
        }
    }
}

impl Drop for TaskbarControls {
    fn drop(&mut self) {
        unsafe {
            for h in [self.icon_prev, self.icon_play, self.icon_pause, self.icon_next] {
                if !h.is_invalid() {
                    let _ = DestroyIcon(h);
                }
            }
        }
    }
}

fn make_button(id: u32, icon: HICON, tip: &str) -> THUMBBUTTON {
    let mut b = THUMBBUTTON {
        dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
        iId: id,
        hIcon: icon,
        dwFlags: THBF_ENABLED,
        ..Default::default()
    };
    let w = to_wide(tip);
    for (i, &c) in w.iter().take(b.szTip.len().saturating_sub(1)).enumerate() {
        b.szTip[i] = c;
    }
    b
}

enum Glyph {
    Prev,
    Play,
    Pause,
    Next,
}

fn make_glyph_icon(glyph: Glyph) -> HICON {
    let w: i32 = 16;
    let h: i32 = 16;
    let mut px = vec![0u32; (w * h) as usize]; // ARGB, transparent background
    let white = 0xFFF2EFEAu32;

    let mut set = |x: i32, y: i32| {
        if (0..w).contains(&x) && (0..h).contains(&y) {
            px[(y * w + x) as usize] = white;
        }
    };

    match glyph {
        Glyph::Pause => {
            for y in 3..=12 {
                for x in 4..=6 {
                    set(x, y);
                }
                for x in 9..=11 {
                    set(x, y);
                }
            }
        }
        Glyph::Play => {
            for y in 3..=12 {
                let half = (y - 3).min(12 - y); // 0..=4
                for x in 4..=(4 + half * 2) {
                    set(x, y);
                }
            }
        }
        Glyph::Prev => {
            for y in 3..=12 {
                set(3, y);
                set(4, y);
                let half = (y - 3).min(12 - y);
                for x in (12 - half * 2)..=12 {
                    if x >= 6 {
                        set(x, y);
                    }
                }
            }
        }
        Glyph::Next => {
            for y in 3..=12 {
                let half = (y - 3).min(12 - y);
                for x in 3..=(3 + half * 2) {
                    if x <= 9 {
                        set(x, y);
                    }
                }
                set(11, y);
                set(12, y);
            }
        }
    }

    let mask = vec![0u8; (w * h / 8) as usize];
    unsafe {
        let hbm_color = CreateBitmap(w, h, 1, 32, Some(px.as_ptr() as *const _));
        let hbm_mask = CreateBitmap(w, h, 1, 1, Some(mask.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(hbm_color.into());
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(hbm_mask.into());
        icon
    }
}
