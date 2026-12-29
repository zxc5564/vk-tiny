//! Native Windows System Media Transport Controls (SMTC) integration.
//! - Powers the Windows 10/11 volume/media overlay with track title, artist, album cover, and buttons.
//! - Automatically feeds free scrobblers like **Pano Scrobbler for Windows** (SMTC -> Last.fm -> AyuGram!),
//!   Bluetooth headsets, hardware media keys, Rainmeter, and Wallpaper Engine.
//! - Zero external crates, zero API keys, ~0 MB extra RAM.

use crate::cover;
use crate::vk_api::Track;
use windows::core::{factory, HSTRING};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{
    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_COMMAND};

/// `WM_COMMAND` IDs posted safely from WinRT MTA button callbacks onto the UI thread.
pub const IDM_SMTC_PLAY: usize = 226;
pub const IDM_SMTC_PAUSE: usize = 227;
pub const IDM_SMTC_STOP: usize = 228;

pub struct SmtcController {
    controls: Option<SystemMediaTransportControls>,
    token: i64,
    last_meta_key: (i64, i64),
    last_status: Option<bool>, // None = stopped, Some(true) = playing, Some(false) = paused
}

impl SmtcController {
    pub fn new() -> Self {
        Self {
            controls: None,
            token: 0,
            last_meta_key: (0, 0),
            last_status: None,
        }
    }

    /// Binds SMTC to the main Win32 `HWND` and routes shell/headset buttons via `WM_COMMAND`.
    /// Fails silently on older Windows builds so playback is never affected.
    pub fn install(&mut self, hwnd: HWND, cmd_next: usize, cmd_prev: usize) {
        if self.controls.is_some() {
            return;
        }
        let Ok(interop) = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>() else {
            return;
        };
        let Ok(smtc) = (unsafe { interop.GetForWindow::<SystemMediaTransportControls>(hwnd) }) else {
            return;
        };
        let _ = smtc.SetIsEnabled(true);
        let _ = smtc.SetIsPlayEnabled(true);
        let _ = smtc.SetIsPauseEnabled(true);
        let _ = smtc.SetIsNextEnabled(true);
        let _ = smtc.SetIsPreviousEnabled(true);
        let _ = smtc.SetIsStopEnabled(true);
        let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped);

        let hwnd_raw = hwnd.0 as isize;
        let handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            let btn = args.Button()?;
            let cmd = match btn {
                SystemMediaTransportControlsButton::Play => IDM_SMTC_PLAY,
                SystemMediaTransportControlsButton::Pause => IDM_SMTC_PAUSE,
                SystemMediaTransportControlsButton::Stop => IDM_SMTC_STOP,
                SystemMediaTransportControlsButton::Next => cmd_next,
                SystemMediaTransportControlsButton::Previous => cmd_prev,
                _ => return Ok(()),
            };
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(hwnd_raw as *mut _)),
                    WM_COMMAND,
                    WPARAM(cmd),
                    LPARAM(0),
                );
            }
            Ok(())
        });
        if let Ok(token) = smtc.ButtonPressed(&handler) {
            self.token = token;
        }
        self.controls = Some(smtc);
    }

    /// Updates SMTC metadata, playback state, and timeline (for overlay & scrobblers).
    pub fn update(
        &mut self,
        track: Option<&Track>,
        active: bool,
        playing: bool,
        pos_ms: u64,
        dur_ms: u64,
    ) {
        let Some(ref smtc) = self.controls else {
            return;
        };
        let Some(t) = track else {
            if self.last_status.is_some() || self.last_meta_key != (0, 0) {
                self.last_status = None;
                self.last_meta_key = (0, 0);
                let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
                if let Ok(updater) = smtc.DisplayUpdater() {
                    let _ = updater.ClearAll();
                    let _ = updater.Update();
                }
            }
            return;
        };

        let key = (t.owner_id, t.id);
        let meta_changed = key != self.last_meta_key;
        if meta_changed {
            self.last_meta_key = key;
            if let Ok(updater) = smtc.DisplayUpdater() {
                let _ = updater.SetType(MediaPlaybackType::Music);
                if let Ok(music) = updater.MusicProperties() {
                    let _ = music.SetTitle(&HSTRING::from(t.title.as_ref()));
                    let _ = music.SetArtist(&HSTRING::from(t.artist.as_ref()));
                }
                let _ = updater.Update();
            }
        }

        let new_status = if !active {
            None
        } else {
            Some(playing)
        };
        if new_status != self.last_status || meta_changed {
            self.last_status = new_status;
            let status = match new_status {
                Some(true) => MediaPlaybackStatus::Playing,
                Some(false) => MediaPlaybackStatus::Paused,
                None => MediaPlaybackStatus::Stopped,
            };
            let _ = smtc.SetPlaybackStatus(status);
        }

        if meta_changed || dur_ms > 0 {
            self.update_timeline(pos_ms, dur_ms);
        }
    }

    /// Updates the timeline position/duration shown in Windows 11 media controls and scrobblers.
    pub fn update_timeline(&self, pos_ms: u64, dur_ms: u64) {
        let Some(ref smtc) = self.controls else {
            return;
        };
        let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() else {
            return;
        };
        // WinRT TimeSpan uses 100-nanosecond ticks (1 ms = 10,000 ticks).
        let to_ticks = |ms: u64| TimeSpan {
            Duration: ms.min((i64::MAX / 10_000) as u64) as i64 * 10_000,
        };
        let _ = tl.SetStartTime(to_ticks(0));
        let _ = tl.SetMinSeekTime(to_ticks(0));
        let _ = tl.SetEndTime(to_ticks(dur_ms));
        let _ = tl.SetMaxSeekTime(to_ticks(dur_ms));
        let _ = tl.SetPosition(to_ticks(pos_ms.min(dur_ms.max(pos_ms))));
        let _ = smtc.UpdateTimelineProperties(&tl);
    }

    /// Attaches the current track's `48x48` cover (as a tiny 9.2 KB uncompressed BMP stream).
    pub fn set_cover_bgra(&self, key: (i64, i64), bgra: &[u8]) {
        let Some(ref smtc) = self.controls else {
            return;
        };
        if key != self.last_meta_key || bgra.len() != cover::THUMB_BYTES {
            return;
        }
        let bmp = encode_bgra_bmp(bgra, cover::THUMB_PX);
        let Ok(stream) = InMemoryRandomAccessStream::new() else {
            return;
        };
        let Ok(out) = stream.GetOutputStreamAt(0) else {
            return;
        };
        let Ok(writer) = DataWriter::CreateDataWriter(&out) else {
            return;
        };
        if writer.WriteBytes(&bmp).is_err() {
            return;
        }
        if let Ok(op) = writer.StoreAsync() {
            let _ = op.join();
        }
        let _ = writer.DetachStream();
        if let Ok(thumb) = RandomAccessStreamReference::CreateFromStream(&stream) {
            if let Ok(updater) = smtc.DisplayUpdater() {
                let _ = updater.SetThumbnail(&thumb);
                let _ = updater.Update();
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(smtc) = self.controls.take() {
            if self.token != 0 {
                let _ = smtc.RemoveButtonPressed(self.token);
                self.token = 0;
            }
            let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Closed);
            let _ = smtc.SetIsEnabled(false);
        }
        self.last_meta_key = (0, 0);
        self.last_status = None;
    }
}

impl Drop for SmtcController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Encodes premultiplied BGRA pixels into a tiny standard 32-bit top-down BMP
/// (54-byte header + pixel data) with zero external codecs.
fn encode_bgra_bmp(bgra: &[u8], px: u32) -> Vec<u8> {
    let data_len = bgra.len() as u32;
    let file_size = 54u32 + data_len;
    let mut out = Vec::with_capacity(file_size as usize);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(px as i32).to_le_bytes());
    out.extend_from_slice(&(-(px as i32)).to_le_bytes()); // top-down
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // Flatten transparent rounded corners onto dark theme bg (#111116) so overlays without alpha look crisp.
    for p in bgra.chunks_exact(4) {
        let a = p[3] as u32;
        let inv = 255 - a;
        let b = (p[0] as u32 + (0x16 * inv + 127) / 255).min(255) as u8;
        let g = (p[1] as u32 + (0x11 * inv + 127) / 255).min(255) as u8;
        let r = (p[2] as u32 + (0x11 * inv + 127) / 255).min(255) as u8;
        out.extend_from_slice(&[b, g, r, 255]);
    }
    out
}
