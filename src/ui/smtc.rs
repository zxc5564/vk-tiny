//! Native Windows System Media Transport Controls (SMTC) integration.
//! - Powers the Windows 10/11 volume/media overlay with track title, artist, album cover, and buttons.
//! - Works with Bluetooth headsets, hardware media keys, Rainmeter, and Wallpaper Engine.
//! - Zero external crates, zero API keys, ~0 MB extra RAM.

use crate::cover;
use crate::vk_api::Track;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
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

struct CoverWorkerState {
    pending: Option<((i64, i64), Box<[u8]>)>,
    active_key: (i64, i64),
    stopped: bool,
}

pub struct SmtcController {
    controls: Option<SystemMediaTransportControls>,
    token: i64,
    last_meta_key: (i64, i64),
    last_status: Option<bool>, // None = stopped, Some(true) = playing, Some(false) = paused
    last_dur_ms: u64,
    pending_cover: Option<((i64, i64), Box<[u8]>)>,
    cover_worker: Option<Arc<(Mutex<CoverWorkerState>, Condvar)>>,
    cover_handle: Option<thread::JoinHandle<()>>,
    updater_lock: Arc<Mutex<()>>,
}

impl SmtcController {
    pub fn new() -> Self {
        Self {
            controls: None,
            token: 0,
            last_meta_key: (0, 0),
            last_status: None,
            last_dur_ms: 0,
            pending_cover: None,
            cover_worker: None,
            cover_handle: None,
            updater_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn is_active(&self) -> bool {
        self.controls.is_some()
    }

    pub fn last_dur_ms(&self) -> u64 {
        self.last_dur_ms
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

    /// Updates SMTC metadata, playback state, and timeline for the Windows media overlay.
    pub fn update(
        &mut self,
        track: Option<&Track>,
        active: bool,
        playing: bool,
        pos_ms: u64,
        dur_ms: u64,
    ) {
        let Some(smtc) = self.controls.clone() else {
            return;
        };
        let Some(t) = track else {
            if self.last_status.is_some() || self.last_meta_key != (0, 0) {
                self.last_status = None;
                self.last_meta_key = (0, 0);
                self.last_dur_ms = 0;
                self.pending_cover = None;
                if let Some(ref w) = self.cover_worker {
                    if let Ok(mut st) = w.0.lock() {
                        st.active_key = (0, 0);
                        st.pending = None;
                    }
                }
                let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
                if let Ok(_u_guard) = self.updater_lock.lock() {
                    if let Ok(updater) = smtc.DisplayUpdater() {
                        let _ = updater.ClearAll();
                        let _ = updater.Update();
                    }
                }
            }
            return;
        };

        let key = (t.owner_id, t.id);
        let meta_changed = key != self.last_meta_key;
        if meta_changed {
            self.last_meta_key = key;
            if let Some(ref w) = self.cover_worker {
                if let Ok(mut st) = w.0.lock() {
                    st.active_key = key;
                    st.pending = None;
                }
            }
            // Push timeline BEFORE `updater.Update()` so listeners never read
            // the previous track's duration when `MediaPropertiesChanged` fires.
            self.update_timeline(pos_ms, dur_ms);
            if let Ok(_u_guard) = self.updater_lock.lock() {
                if let Ok(updater) = smtc.DisplayUpdater() {
                    // Clear old thumbnail & properties so previous track art never lingers.
                    let _ = updater.ClearAll();
                    let _ = updater.SetType(MediaPlaybackType::Music);
                    if let Ok(music) = updater.MusicProperties() {
                        let _ = music.SetTitle(&HSTRING::from(t.title.as_ref()));
                        let _ = music.SetArtist(&HSTRING::from(t.artist.as_ref()));
                    }
                    let _ = updater.Update();
                }
            }
            // Apply stashed cover immediately if `CoverLoaded` arrived before `UrlResolved`.
            if let Some((pk, bytes)) = self.pending_cover.take() {
                if pk == key {
                    self.enqueue_cover_bytes(&smtc, key, bytes);
                }
            }
        } else if dur_ms > 0 && dur_ms != self.last_dur_ms {
            self.update_timeline(pos_ms, dur_ms);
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
    }

    /// Updates the timeline position/duration shown in Windows 11 media controls.
    pub fn update_timeline(&mut self, pos_ms: u64, dur_ms: u64) {
        let Some(smtc) = self.controls.clone() else {
            return;
        };
        let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() else {
            return;
        };
        self.last_dur_ms = dur_ms;
        // WinRT TimeSpan uses 100-nanosecond ticks (1 ms = 10,000 ticks).
        let to_ticks = |ms: u64| TimeSpan {
            Duration: ms.min((i64::MAX / 10_000) as u64) as i64 * 10_000,
        };
        let clamped_pos = if dur_ms > 0 { pos_ms.min(dur_ms) } else { pos_ms };
        let _ = tl.SetStartTime(to_ticks(0));
        let _ = tl.SetMinSeekTime(to_ticks(0));
        let _ = tl.SetEndTime(to_ticks(dur_ms));
        let _ = tl.SetMaxSeekTime(to_ticks(dur_ms));
        let _ = tl.SetPosition(to_ticks(clamped_pos));
        let _ = smtc.UpdateTimelineProperties(&tl);
    }

    /// Attaches the current track's `48x48` cover (as a tiny 9.2 KB uncompressed BMP stream).
    /// If metadata hasn't switched to `key` yet (e.g. disk-cache cover beat `UrlResolved`),
    /// stashes it until `update()` switches to `key` so the cover is never dropped.
    pub fn set_cover_bgra(&mut self, key: (i64, i64), bgra: &[u8]) {
        if self.controls.is_none() || bgra.len() != cover::THUMB_BYTES {
            return;
        }
        if key != self.last_meta_key {
            self.pending_cover = Some((key, bgra.to_vec().into_boxed_slice()));
            return;
        }
        self.pending_cover = None;
        if let Some(ref smtc) = self.controls {
            let smtc_cl = smtc.clone();
            self.enqueue_cover_bytes(&smtc_cl, key, Box::from(bgra));
        }
    }

    fn enqueue_cover_bytes(
        &mut self,
        smtc: &SystemMediaTransportControls,
        key: (i64, i64),
        bgra: Box<[u8]>,
    ) {
        if self.cover_worker.is_none() {
            let shared = Arc::new((
                Mutex::new(CoverWorkerState {
                    pending: None,
                    active_key: self.last_meta_key,
                    stopped: false,
                }),
                Condvar::new(),
            ));
            let w_shared = shared.clone();
            let smtc_w = smtc.clone();
            let upd_lock = self.updater_lock.clone();
            let spawned = thread::Builder::new()
                .name("vk-smtc".into())
                .spawn(move || {
                    loop {
                        let (item_key, bytes) = {
                            let (lock, cv) = &*w_shared;
                            let Ok(mut st) = lock.lock() else {
                                return;
                            };
                            while st.pending.is_none() && !st.stopped {
                                let Ok(next) = cv.wait(st) else {
                                    return;
                                };
                                st = next;
                            }
                            if st.stopped {
                                return;
                            }
                            let Some(pair) = st.pending.take() else {
                                continue;
                            };
                            if pair.0 != st.active_key {
                                continue;
                            }
                            pair
                        };
                        let mut bmp = [0u8; 54 + cover::THUMB_BYTES];
                        encode_bgra_bmp_into(&bytes, cover::THUMB_PX, &mut bmp);
                        let Ok(stream) = InMemoryRandomAccessStream::new() else {
                            continue;
                        };
                        let Ok(out) = stream.GetOutputStreamAt(0) else {
                            continue;
                        };
                        let Ok(writer) = DataWriter::CreateDataWriter(&out) else {
                            continue;
                        };
                        if writer.WriteBytes(&bmp).is_err() {
                            continue;
                        }
                        if let Ok(op) = writer.StoreAsync() {
                            let _ = op.join();
                        }
                        let _ = writer.DetachStream();
                        if let Ok(thumb) = RandomAccessStreamReference::CreateFromStream(&stream) {
                            let Ok(_u_guard) = upd_lock.lock() else {
                                continue;
                            };
                            let still_active = w_shared
                                .0
                                .lock()
                                .is_ok_and(|st| !st.stopped && st.active_key == item_key);
                            if !still_active {
                                continue;
                            }
                            if let Ok(updater) = smtc_w.DisplayUpdater() {
                                let _ = updater.SetThumbnail(&thumb);
                                let _ = updater.Update();
                            }
                        }
                    }
                });
            if let Ok(handle) = spawned {
                self.cover_worker = Some(shared);
                self.cover_handle = Some(handle);
            }
        }
        if let Some(ref w) = self.cover_worker {
            if let Ok(mut st) = w.0.lock() {
                st.active_key = self.last_meta_key;
                st.pending = Some((key, bgra));
                w.1.notify_one();
            }
        }
    }

    pub fn shutdown(&mut self) {
        if let Some(w) = self.cover_worker.take() {
            if let Ok(mut st) = w.0.lock() {
                st.stopped = true;
                st.pending = None;
                w.1.notify_all();
            }
        }
        if let Some(handle) = self.cover_handle.take() {
            let _ = handle.join();
        }
        let _u_guard = self.updater_lock.lock();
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
        self.last_dur_ms = 0;
        self.pending_cover = None;
    }
}

impl Drop for SmtcController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Encodes premultiplied BGRA pixels into a tiny standard 32-bit top-down BMP
/// (54-byte header + pixel data) into a caller-supplied stack buffer (zero heap alloc).
fn encode_bgra_bmp_into(bgra: &[u8], px: u32, out: &mut [u8; 54 + cover::THUMB_BYTES]) {
    let data_len = bgra.len() as u32;
    let file_size = 54u32 + data_len;
    // BITMAPFILEHEADER (14 bytes)
    out[0..2].copy_from_slice(b"BM");
    out[2..6].copy_from_slice(&file_size.to_le_bytes());
    out[6..10].copy_from_slice(&0u32.to_le_bytes());
    out[10..14].copy_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER (40 bytes)
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&(px as i32).to_le_bytes());
    out[22..26].copy_from_slice(&(-(px as i32)).to_le_bytes()); // top-down
    out[26..28].copy_from_slice(&1u16.to_le_bytes()); // planes
    out[28..30].copy_from_slice(&32u16.to_le_bytes()); // bpp
    out[30..34].copy_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out[34..38].copy_from_slice(&data_len.to_le_bytes());
    out[38..54].fill(0);
    // Flatten transparent rounded corners onto dark theme bg (#0D0E11) so overlays without alpha look crisp.
    for (p, dst) in bgra.chunks_exact(4).zip(out[54..].chunks_exact_mut(4)) {
        let a = p[3] as u32;
        let inv = 255 - a;
        dst[0] = (p[0] as u32 + (0x11 * inv + 127) / 255).min(255) as u8;
        dst[1] = (p[1] as u32 + (0x0E * inv + 127) / 255).min(255) as u8;
        dst[2] = (p[2] as u32 + (0x0D * inv + 127) / 255).min(255) as u8;
        dst[3] = 255;
    }
}
