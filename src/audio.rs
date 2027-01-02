//! Minimal-RAM native audio engine (`symphonia` MP3/AAC + direct WASAPI on Windows / `cpal` on Linux).
//! - Shared keep-alive HTTP connection pools (reuses TLS sessions across tracks for instant start)
//! - Generation + seek-epoch guarded fixed-cap PCM queue (~1.0 MB max in RAM, 0 bytes on disk)
//! - Bounded 256 KB sliding HTTP Range source for direct MP3/AAC streams (never caches full file in RAM)
//! - Condvar-driven backpressure (zero idle busy-polling, <1 ms seek wakeup even while paused)
//! - In-loop `stream_eof` drain (seeking during the final 3 seconds works seamlessly without skipping)

use crate::hls::{decrypt_aes128_cbc_smart, demux_ts_audio, parse_m3u8, AudioCodecHint, HlsPlaylist};
use crate::http::Agent as HttpAgent;
use crate::vk_api::{
    build_segment_http_agent, build_streaming_http_agent, vk_url_allows_cookie, DESKTOP_UA,
};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const BUFFER_SECONDS: usize = 3;
/// Exact power-of-2 cap: 262,144 f32s = 1.0 MB flat (never doubles to 2-8 MB on 48/96/192 kHz DACs!).
const MAX_PCM_CAPACITY: usize = 262_144;
const DIRECT_WINDOW_MAX: usize = 256 * 1024;
const DIRECT_LOOKBACK_KEEP: usize = 64 * 1024;
const MAX_M3U8_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SEG_BYTES: u64 = 16 * 1024 * 1024;
const MAX_KEY_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    TrackEnded(u64),
    TrackError(u64, String),
}

enum PrefetchedAudio {
    Hls {
        url: String,
        playlist: HlsPlaylist,
        first_seg_bytes: Vec<u8>,
        keys: HashMap<Arc<str>, [u8; 16]>,
    },
    DirectPrefix {
        url: String,
        prefix_bytes: Vec<u8>,
        total_len: Option<u64>,
    },
}

#[derive(Default)]
struct PrefetchSlot {
    item: Option<PrefetchedAudio>,
    in_flight: Option<(String, u64)>,
}

pub struct AudioSharedState {
    pub is_playing: AtomicBool,
    pub is_paused: AtomicBool,
    pub volume_bits: AtomicU32,
    pub position_ms: AtomicU64,
    pub duration_ms: AtomicU64,
    pub generation: AtomicU64,
    pub seek_epoch: AtomicU64,
    pub device_lost: AtomicBool,
    pub stream_gen: AtomicU64,
    pub device_sr: AtomicU32,
    pub eq: Arc<crate::eq::EqSharedState>,
}

impl AudioSharedState {
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

fn take_seek(pcm: &Mutex<PcmQueue>) -> Option<(f64, u64)> {
    let mut q = pcm.lock().ok()?;
    let (ms, epoch) = q.pending_seek.take()?;
    Some((ms as f64 / 1000.0, epoch))
}

struct PcmQueue {
    generation: u64,
    seek_epoch: u64,
    pending_seek: Option<(u64, u64)>,
    samples: VecDeque<f32>,
    played_frames: u64,
    base_ms: u64,
    pre_seek_ms: u64,
    priming: bool,
    stream_eof: bool,
    fade_in: f32,
    last_l: f32,
    last_r: f32,
}

#[inline]
fn max_buffered_samples(device_sr: u32) -> usize {
    // Leave 32k f32 headroom for high-rate (96/192 kHz) HE-AAC frames so push never reallocates under lock.
    ((device_sr as usize) * 2 * BUFFER_SECONDS).min(MAX_PCM_CAPACITY - 32_768)
}

/// Bounded 256 KB sliding-window HTTP source with HTTP `Range` seeking.
/// Keeps RAM usage strictly ≤256 KB even for 15 MB MP3s or 200 MB 1-hour mixes.
struct BoundedHttpSource {
    reader: Option<Box<dyn Read + Send + Sync>>,
    window: Vec<u8>,
    win_start: u64,
    pos: u64,
    eof: bool,
    content_len: Option<u64>,
    state: Arc<AudioSharedState>,
    generation: u64,
    source_info: (HttpAgent, String, String, String),
    reconnects_left: u8,
    bytes_since_reconnect: u64,
}

impl BoundedHttpSource {
    fn from_reader(
        reader: Box<dyn Read + Send + Sync>,
        content_len: Option<u64>,
        agent: HttpAgent,
        url: String,
        cookie_header: String,
        ua: String,
        state: Arc<AudioSharedState>,
        generation: u64,
    ) -> Self {
        Self {
            reader: Some(reader),
            window: Vec::with_capacity(64 * 1024),
            win_start: 0,
            pos: 0,
            eof: false,
            content_len,
            state,
            generation,
            source_info: (agent, url, cookie_header, ua),
            reconnects_left: 3,
            bytes_since_reconnect: 0,
        }
    }

    fn from_prefetched_prefix(
        prefix: Vec<u8>,
        total_len: Option<u64>,
        agent: HttpAgent,
        url: String,
        cookie_header: String,
        ua: String,
        state: Arc<AudioSharedState>,
        generation: u64,
    ) -> Self {
        let complete = total_len.is_some_and(|t| prefix.len() as u64 >= t);
        Self {
            reader: None,
            window: prefix,
            win_start: 0,
            pos: 0,
            eof: complete,
            content_len: total_len,
            state,
            generation,
            source_info: (agent, url, cookie_header, ua),
            reconnects_left: 3,
            bytes_since_reconnect: 0,
        }
    }

    #[inline]
    fn win_end(&self) -> u64 {
        self.win_start + self.window.len() as u64
    }

    fn compact_window(&mut self) {
        let consumed = self.pos.saturating_sub(self.win_start) as usize;
        if self.window.len() > DIRECT_WINDOW_MAX && consumed > DIRECT_LOOKBACK_KEEP {
            let drop_n = consumed - DIRECT_LOOKBACK_KEEP;
            self.window.drain(..drop_n);
            self.win_start += drop_n as u64;
        }
    }

    fn open_at(&mut self, offset: u64) -> io::Result<()> {
        self.bytes_since_reconnect = 0;
        let (ref agent, ref url, ref cookie, ref ua) = self.source_info;
        let mut req = agent
            .get(url)
            .header("User-Agent", ua)
            .header("Referer", "https://vk.ru/")
            .header("Origin", "https://vk.ru");
        if offset > 0 {
            req = req.header("Range", &format!("bytes={offset}-"));
        }
        if !cookie.is_empty() && vk_url_allows_cookie(url) {
            req = req.header("Cookie", cookie);
        }
        let resp = req
            .call()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Range GET: {e}")))?;
        match resp.status() {
            206 => {
                self.reader = Some(resp.into_reader());
                self.eof = false;
                Ok(())
            }
            200 => {
                let mut r = resp.into_reader();
                if offset > 2 * 1024 * 1024 {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "Server does not support HTTP Range seek",
                    ));
                }
                let mut skip = offset as usize;
                let mut discard = [0u8; 16384];
                while skip > 0 {
                    if self.state.generation.load(Ordering::Relaxed) != self.generation {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    let to_read = skip.min(discard.len());
                    let n = r.read(&mut discard[..to_read])?;
                    if n == 0 {
                        self.eof = true;
                        self.reader = None;
                        return Ok(());
                    }
                    skip -= n;
                }
                self.reader = Some(Box::new(r));
                self.eof = false;
                Ok(())
            }
            416 => {
                self.eof = true;
                self.reader = None;
                Ok(())
            }
            status => Err(io::Error::new(
                io::ErrorKind::Other,
                format!("HTTP {status} on stream continuation"),
            )),
        }
    }

    fn ensure_reader(&mut self) -> io::Result<()> {
        if self.reader.is_some() || self.eof {
            return Ok(());
        }
        let next_off = self.win_end();
        self.open_at(next_off)
    }

    fn fill_more(&mut self, want_bytes: usize) -> io::Result<()> {
        if self.eof {
            return Ok(());
        }
        self.ensure_reader()?;
        let target_end = self.pos + want_bytes as u64;
        let mut chunk = [0u8; 16384];
        while self.win_end() < target_end && !self.eof {
            if self.state.generation.load(Ordering::Relaxed) != self.generation {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let read_res = match self.reader.as_mut() {
                Some(r) => r.read(&mut chunk),
                None => {
                    self.eof = true;
                    break;
                }
            };
            match read_res {
                Ok(0) => {
                    let premature = self
                        .content_len
                        .is_some_and(|tot| self.win_end() + 1024 < tot);
                    if premature && self.reconnects_left > 0 {
                        self.reconnects_left -= 1;
                        self.reader = None;
                        for _ in 0..6 {
                            if self.state.generation.load(Ordering::Relaxed) != self.generation {
                                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                        self.ensure_reader()?;
                        continue;
                    }
                    self.eof = true;
                    break;
                }
                Ok(n) => {
                    self.window.extend_from_slice(&chunk[..n]);
                    self.bytes_since_reconnect = self.bytes_since_reconnect.saturating_add(n as u64);
                    if self.reconnects_left < 3 && self.bytes_since_reconnect >= 64 * 1024 {
                        self.reconnects_left = 3;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if self.reconnects_left > 0 && self.win_end() > 0 {
                        self.reconnects_left -= 1;
                        self.reader = None;
                        for _ in 0..7 {
                            if self.state.generation.load(Ordering::Relaxed) != self.generation {
                                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                            }
                            thread::sleep(Duration::from_millis(50));
                        }
                        if self.ensure_reader().is_ok() {
                            continue;
                        }
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

impl Read for BoundedHttpSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.win_end() && !self.eof {
            self.fill_more(out.len().min(32768))?;
        }
        let off = self.pos.saturating_sub(self.win_start) as usize;
        let avail = self.window.len().saturating_sub(off);
        if avail == 0 {
            return Ok(0);
        }
        let n = avail.min(out.len());
        out[..n].copy_from_slice(&self.window[off..off + n]);
        self.pos += n as u64;
        self.compact_window();
        Ok(n)
    }
}

impl Seek for BoundedHttpSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i128 = match pos {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(d) => (self.pos as i128).saturating_add(d as i128),
            SeekFrom::End(d) => {
                if let Some(len) = self.content_len {
                    (len as i128).saturating_add(d as i128)
                } else {
                    // Never download an unknown-length stream to EOF just to probe ID3v1!
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        "SeekFrom::End unavailable without Content-Length",
                    ));
                }
            }
        };

        if target < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        let mut target_u64 = target.min(u64::MAX as i128) as u64;
        if let Some(len) = self.content_len {
            target_u64 = target_u64.min(len);
        }

        // Fast path: target is already inside our sliding window
        if target_u64 >= self.win_start && target_u64 <= self.win_end() {
            self.pos = target_u64;
            return Ok(self.pos);
        }

        // Small forward skip (<= 64 KB): just read forward instead of opening a new TCP/TLS request
        if target_u64 > self.win_end() && target_u64 - self.win_end() <= 64 * 1024 && !self.eof {
            let need = (target_u64 - self.pos).min(usize::MAX as u64) as usize;
            self.fill_more(need)?;
            self.pos = target_u64.min(self.win_end());
            self.compact_window();
            return Ok(self.pos);
        }

        // Open the Range reader BEFORE discarding the existing window so a transient failure
        // leaves the source intact instead of dead/empty.
        let prev_reader = self.reader.take();
        let prev_eof = self.eof;
        match self.open_at(target_u64) {
            Ok(()) => {
                self.window.clear();
                self.win_start = target_u64;
                self.pos = target_u64;
                Ok(self.pos)
            }
            Err(e) => {
                self.reader = prev_reader;
                self.eof = prev_eof;
                Err(e)
            }
        }
    }
}

impl symphonia::core::io::MediaSource for BoundedHttpSource {
    fn is_seekable(&self) -> bool {
        self.content_len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.content_len
    }
}

/// Reusable interleaved `f32` scratch buffer for Symphonia 0.6 `GenericAudioBufferRef`.
struct SafeSampleBuf {
    buf: Vec<f32>,
}

impl SafeSampleBuf {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn copy_from(
        &mut self,
        decoded: symphonia::core::audio::GenericAudioBufferRef<'_>,
    ) -> (&[f32], usize, u32) {
        let spec = decoded.spec();
        let ch = spec.channels().count().max(1);
        let rate = spec.rate();
        self.buf.clear();
        decoded.copy_to_vec_interleaved(&mut self.buf);
        (&self.buf, ch, rate)
    }
}

struct StereoResampler {
    src_sr: u32,
    dst_sr: u32,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
    initialized: bool,
    scratch: Vec<f32>,
}

impl StereoResampler {
    fn new(dst_sr: u32) -> Self {
        Self {
            src_sr: 0,
            dst_sr: dst_sr.max(8000),
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            initialized: false,
            scratch: Vec::with_capacity(4096),
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.initialized = false;
        self.scratch.clear();
    }

    #[inline]
    fn sanitize(v: f32) -> f32 {
        if v.is_finite() {
            v.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    }

    /// Pushes resampled stereo samples into `pcm`, guarding both `generation` AND `seek_epoch`
    /// so stale pre-seek packets can never leak after a user seeks.
    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        src_sr: u32,
        generation: u64,
        seek_epoch: u64,
        state: &AudioSharedState,
        pcm: &Mutex<PcmQueue>,
        wake: &Condvar,
    ) -> PushResult {
        let frames = interleaved.len() / channels.max(1);
        if frames == 0 || src_sr == 0 {
            return PushResult::Ok;
        }
        if self.src_sr != src_sr {
            self.src_sr = src_sr;
            self.phase = 0.0;
            self.initialized = false;
        }

        self.scratch.clear();
        if src_sr == self.dst_sr {
            self.scratch.reserve(frames * 2);
            for f in 0..frames {
                let b = f * channels;
                let l = Self::sanitize(interleaved[b]);
                let r = if channels >= 2 {
                    Self::sanitize(interleaved[b + 1])
                } else {
                    l
                };
                self.scratch.push(l);
                self.scratch.push(r);
            }
        } else {
            let step = src_sr as f64 / self.dst_sr as f64;
            if !self.initialized {
                self.prev_l = Self::sanitize(interleaved[0]);
                self.prev_r = if channels >= 2 {
                    Self::sanitize(interleaved[1])
                } else {
                    self.prev_l
                };
                self.phase = 0.0;
                self.initialized = true;
            }

            let total = frames as f64;
            let est_out = (total / step).ceil() as usize + 2;
            self.scratch.reserve(est_out * 2);
            let mut prev_idx: Option<usize> = None;
            let mut cached_l0 = 0.0f32;
            let mut cached_r0 = 0.0f32;
            let mut prev_i1: Option<usize> = None;
            let mut cached_l1 = 0.0f32;
            let mut cached_r1 = 0.0f32;
            while self.phase < total {
                let idx = self.phase.floor() as usize;
                let frac = (self.phase - idx as f64) as f32;
                let (l0, r0) = if idx == 0 {
                    (self.prev_l, self.prev_r)
                } else if prev_idx == Some(idx) {
                    (cached_l0, cached_r0)
                } else {
                    let b = (idx - 1) * channels;
                    let l = Self::sanitize(interleaved[b]);
                    let r = if channels >= 2 {
                        Self::sanitize(interleaved[b + 1])
                    } else {
                        l
                    };
                    prev_idx = Some(idx);
                    cached_l0 = l;
                    cached_r0 = r;
                    (l, r)
                };
                let i1 = idx.min(frames - 1) * channels;
                let (l1, r1) = if prev_i1 == Some(i1) {
                    (cached_l1, cached_r1)
                } else {
                    let l = Self::sanitize(interleaved[i1]);
                    let r = if channels >= 2 {
                        Self::sanitize(interleaved[i1 + 1])
                    } else {
                        l
                    };
                    prev_i1 = Some(i1);
                    cached_l1 = l;
                    cached_r1 = r;
                    (l, r)
                };
                self.scratch.push((l0 + (l1 - l0) * frac).clamp(-1.0, 1.0));
                self.scratch.push((r0 + (r1 - r0) * frac).clamp(-1.0, 1.0));
                self.phase += step;
            }
            self.phase -= total;
            let last = (frames - 1) * channels;
            self.prev_l = Self::sanitize(interleaved[last]);
            self.prev_r = if channels >= 2 {
                Self::sanitize(interleaved[last + 1])
            } else {
                self.prev_l
            };
        }

        let mut offset = 0usize;
        let total_samples = self.scratch.len() & !1;
        while offset < total_samples {
            let Ok(mut q) = pcm.lock() else {
                return PushResult::Cancelled;
            };
            if q.generation != generation || state.generation.load(Ordering::SeqCst) != generation {
                return PushResult::Cancelled;
            }
            if q.seek_epoch != seek_epoch {
                return PushResult::StaleSeek;
            }
            // Keep push count strictly even so stereo L/R alignment can never invert.
            let free = q.samples.capacity().saturating_sub(q.samples.len()) & !1;
            if free >= 2 {
                let take = free.min(total_samples - offset);
                q.samples
                    .extend(self.scratch[offset..offset + take].iter().copied());
                offset += take;
                if offset >= total_samples {
                    break;
                }
            }
            if state.is_paused.load(Ordering::Relaxed) {
                drop(wake.wait(q));
            } else {
                let _ = wake.wait_timeout(q, Duration::from_millis(50));
            }
        }
        PushResult::Ok
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PushResult {
    Ok,
    StaleSeek,
    Cancelled,
}

struct PlayJob {
    url: String,
    cookie_header: String,
    user_agent: String,
    duration_hint_sec: u32,
    gen: u64,
    epoch: u64,
}

#[derive(Default)]
struct PlayWorkerSlot {
    pending: Option<PlayJob>,
    stopped: bool,
    started: bool,
}

#[derive(Clone)]
pub struct AudioPrefetcher {
    state: Arc<AudioSharedState>,
    slot: Arc<Mutex<PrefetchSlot>>,
    agent: HttpAgent,
}

impl AudioPrefetcher {
    pub fn prefetch_for_gen(&self, gen: u64, url: String, cookie_header: String, user_agent: String) {
        if self.state.generation.load(Ordering::Relaxed) != gen {
            return;
        }
        {
            let Ok(mut guard) = self.slot.lock() else {
                return;
            };
            let already_ready = guard.item.as_ref().is_some_and(|p| match p {
                PrefetchedAudio::Hls { url: u, .. }
                | PrefetchedAudio::DirectPrefix { url: u, .. } => u == &url,
            });
            if already_ready
                || guard.in_flight.as_ref().is_some_and(|(_, g)| *g == gen)
            {
                return;
            }
            guard.in_flight = Some((url.clone(), gen));
        }

        let fetched = if self.state.generation.load(Ordering::Relaxed) == gen {
            let ua = if user_agent.is_empty() {
                DESKTOP_UA
            } else {
                user_agent.as_str()
            };
            if url.contains(".m3u8") {
                prefetch_hls_first_segment(&self.agent, &url, &cookie_header, ua, &self.state, gen)
            } else {
                prefetch_direct_prefix(&self.agent, &url, &cookie_header, ua, &self.state, gen)
            }
        } else {
            None
        };

        if let Ok(mut guard) = self.slot.lock() {
            let still_wanted = guard
                .in_flight
                .as_ref()
                .is_some_and(|(u, g)| u == &url && *g == gen);
            if still_wanted {
                guard.in_flight = None;
            }
            if still_wanted && self.state.generation.load(Ordering::Relaxed) == gen {
                if let Some(item) = fetched {
                    guard.item = Some(item);
                }
            }
        }
    }
}

pub struct AudioEngine {
    pub state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    wake: Arc<Condvar>,
    prefetch: Arc<Mutex<PrefetchSlot>>,
    worker_slot: Arc<(Mutex<PlayWorkerSlot>, Condvar)>,
    stream_agent: HttpAgent,
    segment_agent: HttpAgent,
    device_sr: u32,
    device_name: String,
    last_device_retry: Instant,
    on_event: Arc<dyn Fn(PlayerEvent) + Send + Sync>,
    stream: Option<OutputStream>,
}

impl AudioEngine {
    pub fn new(
        initial_volume: f32,
        on_event: Arc<dyn Fn(PlayerEvent) + Send + Sync>,
    ) -> Result<Self, String> {
        let state = Arc::new(AudioSharedState {
            is_playing: AtomicBool::new(false),
            is_paused: AtomicBool::new(false),
            volume_bits: AtomicU32::new(initial_volume.clamp(0.0, 1.0).to_bits()),
            position_ms: AtomicU64::new(0),
            duration_ms: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            seek_epoch: AtomicU64::new(0),
            device_lost: AtomicBool::new(false),
            stream_gen: AtomicU64::new(1),
            device_sr: AtomicU32::new(48_000),
            eq: Arc::new(crate::eq::EqSharedState::new()),
        });

        let pcm = Arc::new(Mutex::new(PcmQueue {
            generation: 0,
            seek_epoch: 0,
            pending_seek: None,
            samples: VecDeque::new(),
            played_frames: 0,
            base_ms: 0,
            pre_seek_ms: 0,
            priming: true,
            stream_eof: false,
            fade_in: 0.0,
            last_l: 0.0,
            last_r: 0.0,
        }));
        let wake = Arc::new(Condvar::new());

        let (stream, device_sr, device_name) =
            start_output_stream(state.clone(), pcm.clone(), wake.clone(), 1)?;
        state.device_sr.store(device_sr, Ordering::Relaxed);

        Ok(Self {
            state,
            pcm,
            wake,
            prefetch: Arc::new(Mutex::new(PrefetchSlot::default())),
            worker_slot: Arc::new((Mutex::new(PlayWorkerSlot::default()), Condvar::new())),
            stream_agent: build_streaming_http_agent(),
            segment_agent: build_segment_http_agent(),
            device_sr,
            device_name,
            last_device_retry: Instant::now(),
            on_event,
            stream: Some(stream),
        })
    }

    /// Returns `(device_id, friendly_name)` for the currently active output endpoint.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn current_device_info(&self) -> (String, String) {
        let id = self.device_name.clone();
        let name = device_friendly_name(&id);
        (id, name)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set_eq_profile(&self, profile: &crate::eq::EqProfile) {
        self.state.eq.set_profile(profile.clone());
    }

    /// Checks whether the Windows default audio output device changed (or was lost/unplugged)
    /// and hot-swaps the WASAPI output stream seamlessly without losing playback position.
    /// Returns `Some((new_device_id, new_friendly_name))` when the active device ID changed.
    pub fn poll_output_device(&mut self) -> Option<(String, String)> {
        let lost = self.state.device_lost.load(Ordering::Relaxed);
        if lost && self.last_device_retry.elapsed() < Duration::from_secs(2) {
            return None;
        }
        let current_name = current_default_device_id();
        if !lost && self.stream.is_some() {
            let Some(ref name) = current_name else {
                return None;
            };
            if name == &self.device_name {
                return None;
            }
        } else if lost && current_name.is_none() {
            self.last_device_retry = Instant::now();
            return None;
        }

        // Bump stream_gen so error callbacks from the dying stream can never mark the new one lost.
        let sgen = self.state.stream_gen.fetch_add(1, Ordering::SeqCst) + 1;
        // Release old WASAPI endpoint before opening the new default device.
        self.stream = None;
        self.last_device_retry = Instant::now();
        let Ok((new_stream, new_sr, new_name)) =
            start_output_stream(self.state.clone(), self.pcm.clone(), self.wake.clone(), sgen)
        else {
            self.state.device_lost.store(true, Ordering::Relaxed);
            return None;
        };

        let old_sr = self.device_sr;
        let changed = new_name != self.device_name;
        self.device_sr = new_sr;
        self.device_name = new_name.clone();
        self.state.device_sr.store(new_sr, Ordering::Relaxed);
        self.state.device_lost.store(false, Ordering::Relaxed);
        self.state.eq.request_reset();

        if new_sr != old_sr && self.state.is_playing.load(Ordering::Relaxed) {
            // Flush buffered old-rate PCM and queue seek BEFORE starting the new stream.
            let pos_ms = self.state.position_ms.load(Ordering::Relaxed);
            self.seek(pos_ms as f64 / 1000.0);
        } else {
            self.wake.notify_all();
        }
        let playing_now = self.state.is_playing.load(Ordering::Relaxed)
            && !self.state.is_paused.load(Ordering::Relaxed);
        if playing_now {
            if let Err(_) = new_stream.play() {
                self.state.device_lost.store(true, Ordering::Relaxed);
                return None;
            }
        }
        self.stream = Some(new_stream);
        if changed {
            let friendly = device_friendly_name(&new_name);
            Some((new_name, friendly))
        } else {
            None
        }
    }

    pub fn play(
        &self,
        url: String,
        cookie_header: String,
        user_agent: String,
        duration_hint_sec: u32,
    ) -> u64 {
        let gen = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let epoch = self.state.seek_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.is_playing.store(true, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        self.state
            .duration_ms
            .store(duration_hint_sec as u64 * 1000, Ordering::SeqCst);
        self.state.eq.request_reset();

        // Pre-allocate outside `pcm.lock()` so the real-time audio callback never stalls on 1 MB alloc.
        let mut replacement = VecDeque::with_capacity(MAX_PCM_CAPACITY - 1);
        let old_buf = if let Ok(mut q) = self.pcm.lock() {
            let need_swap = q.samples.capacity() < MAX_PCM_CAPACITY - 1;
            q.generation = gen;
            q.seek_epoch = epoch;
            q.pending_seek = None;
            let old = if need_swap {
                Some(std::mem::replace(&mut q.samples, std::mem::take(&mut replacement)))
            } else {
                q.samples.clear();
                None
            };
            q.played_frames = 0;
            q.base_ms = 0;
            q.pre_seek_ms = 0;
            q.priming = true;
            q.stream_eof = false;
            q.fade_in = 0.0;
            old
        } else {
            None
        };
        drop(old_buf);
        drop(replacement);
        if let Ok(mut pre) = self.prefetch.lock() {
            pre.in_flight = None;
        }
        if let Some(ref s) = self.stream {
            s.mark_reset();
            let _ = s.play();
        }
        self.wake.notify_all();

        let job = PlayJob {
            url,
            cookie_header,
            user_agent,
            duration_hint_sec,
            gen,
            epoch,
        };
        let need_spawn = {
            let Ok(mut ws) = self.worker_slot.0.lock() else {
                self.state.is_playing.store(false, Ordering::SeqCst);
                return gen;
            };
            if ws.stopped {
                return gen;
            }
            ws.pending = Some(job);
            let s = !ws.started;
            if s {
                ws.started = true;
            }
            self.worker_slot.1.notify_one();
            s
        };

        if need_spawn {
            let slot = self.worker_slot.clone();
            let state = self.state.clone();
            let pcm = self.pcm.clone();
            let wake = self.wake.clone();
            let prefetch = self.prefetch.clone();
            let stream_agent = self.stream_agent.clone();
            let segment_agent = self.segment_agent.clone();
            let on_event = self.on_event.clone();
            let on_err = self.on_event.clone();
            let slot_rollback = self.worker_slot.clone();

            if let Err(e) = thread::Builder::new()
                .name("vk-audio-worker".into())
                .spawn(move || loop {
                    let next_job = {
                        let Ok(mut ws) = slot.0.lock() else {
                            return;
                        };
                        while ws.pending.is_none() && !ws.stopped {
                            ws = match slot.1.wait(ws) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if ws.stopped {
                            return;
                        }
                        ws.pending.take()
                    };
                    let Some(j) = next_job else {
                        continue;
                    };
                    if state.generation.load(Ordering::SeqCst) != j.gen {
                        continue;
                    }
                    let device_sr = state.device_sr.load(Ordering::Relaxed).max(8_000);
                    run_single_track(
                        j.url,
                        j.cookie_header,
                        j.user_agent,
                        j.duration_hint_sec,
                        j.gen,
                        j.epoch,
                        state.clone(),
                        pcm.clone(),
                        wake.clone(),
                        prefetch.clone(),
                        stream_agent.clone(),
                        segment_agent.clone(),
                        device_sr,
                        on_event.clone(),
                    );
                })
            {
                if let Ok(mut ws) = slot_rollback.0.lock() {
                    ws.started = false;
                    ws.pending = None;
                }
                self.state.is_playing.store(false, Ordering::SeqCst);
                on_err(PlayerEvent::TrackError(gen, format!("Thread spawn: {e}")));
            }
        }

        gen
    }

    pub fn prefetcher(&self) -> AudioPrefetcher {
        AudioPrefetcher {
            state: self.state.clone(),
            slot: self.prefetch.clone(),
            agent: self.segment_agent.clone(),
        }
    }

    pub fn prefetch_next(&self, url: String, cookie_header: String, user_agent: String) {
        let gen = self.state.generation.load(Ordering::Relaxed);
        let prefetcher = self.prefetcher();
        thread::spawn(move || {
            prefetcher.prefetch_for_gen(gen, url, cookie_header, user_agent);
        });
    }

    pub fn toggle_pause(&self) -> bool {
        if !self.state.is_playing.load(Ordering::Relaxed) {
            return false;
        }
        let was_paused = self.state.is_paused.fetch_xor(true, Ordering::SeqCst);
        if was_paused {
            if let Ok(mut q) = self.pcm.lock() {
                q.fade_in = 0.0;
            }
            if let Some(ref s) = self.stream {
                let _ = s.play();
            }
        } else if let Some(ref s) = self.stream {
            let _ = s.pause();
        }
        self.wake.notify_all();
        !was_paused
    }

    pub fn seek(&self, seconds: f64) {
        if !self.state.is_playing.load(Ordering::Relaxed) || !seconds.is_finite() {
            return;
        }
        let ms = (seconds.max(0.0) * 1000.0).min((u64::MAX - 1) as f64) as u64;
        if let Ok(mut q) = self.pcm.lock() {
            let epoch = self.state.seek_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            q.pre_seek_ms = self.state.position_ms.load(Ordering::SeqCst);
            self.state.position_ms.store(ms, Ordering::SeqCst);
            q.seek_epoch = epoch;
            q.pending_seek = Some((ms, epoch));
            q.samples.clear();
            q.played_frames = 0;
            q.base_ms = ms;
            q.priming = true;
            q.stream_eof = false;
            q.fade_in = 0.0;
        }
        if let Some(ref s) = self.stream {
            s.mark_reset();
        }
        self.state.eq.request_reset();
        self.wake.notify_all();
    }

    pub fn stop(&self) {
        let gen = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let epoch = self.state.seek_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.is_playing.store(false, Ordering::SeqCst);
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        self.state.duration_ms.store(0, Ordering::SeqCst);
        self.state.eq.request_reset();
        // Drop the 1 MB PCM ring outside `pcm.lock()` so the audio callback never waits on free().
        let old_buf = if let Ok(mut q) = self.pcm.lock() {
            q.generation = gen;
            q.seek_epoch = epoch;
            q.pending_seek = None;
            q.played_frames = 0;
            q.base_ms = 0;
            q.pre_seek_ms = 0;
            q.priming = true;
            q.stream_eof = false;
            q.fade_in = 0.0;
            Some(std::mem::take(&mut q.samples))
        } else {
            None
        };
        drop(old_buf);
        if let Ok(mut pre) = self.prefetch.lock() {
            pre.item = None;
            pre.in_flight = None;
        }
        if let Ok(mut ws) = self.worker_slot.0.lock() {
            ws.pending = None;
        }
        if let Some(ref s) = self.stream {
            s.mark_reset();
            let _ = s.pause();
        }
        self.wake.notify_all();
    }

    pub fn set_volume(&self, v: f32) {
        self.state.set_volume(v);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Ok(mut ws) = self.worker_slot.0.lock() {
            ws.stopped = true;
            ws.pending = None;
            self.worker_slot.1.notify_all();
        }
        self.state.generation.fetch_add(1, Ordering::SeqCst);
        self.wake.notify_all();
    }
}

#[allow(clippy::too_many_arguments)]
fn run_single_track(
    url: String,
    cookie_header: String,
    user_agent: String,
    duration_hint_sec: u32,
    generation: u64,
    initial_epoch: u64,
    state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    wake: Arc<Condvar>,
    prefetch: Arc<Mutex<PrefetchSlot>>,
    stream_agent: HttpAgent,
    segment_agent: HttpAgent,
    device_sr: u32,
    on_event: Arc<dyn Fn(PlayerEvent) + Send + Sync>,
) {
    if state.generation.load(Ordering::SeqCst) != generation {
        return;
    }

    let ua = if user_agent.is_empty() {
        DESKTOP_UA
    } else {
        user_agent.as_str()
    };

    // Always drop mismatched prefetched audio immediately instead of leaking 200-500 KB in RAM
    let pre = prefetch.lock().ok().and_then(|mut g| {
        let taken = g.item.take()?;
        let matches = match &taken {
            PrefetchedAudio::Hls { url: u, .. }
            | PrefetchedAudio::DirectPrefix { url: u, .. } => u == &url,
        };
        matches.then_some(taken)
    });

    let res = if url.contains(".m3u8") {
        play_hls_track(
            &segment_agent,
            &url,
            &cookie_header,
            ua,
            duration_hint_sec,
            generation,
            initial_epoch,
            pre,
            &state,
            &pcm,
            &wake,
            device_sr,
        )
    } else {
        play_direct_audio_streaming(
            &stream_agent,
            &url,
            &cookie_header,
            ua,
            duration_hint_sec,
            generation,
            initial_epoch,
            pre,
            &state,
            &pcm,
            &wake,
            device_sr,
        )
    };

    match res {
        Ok(true) => {
            if state.generation.load(Ordering::SeqCst) == generation {
                if let Ok(mut q) = pcm.lock() {
                    if q.generation == generation {
                        q.samples.clear();
                        q.samples.shrink_to(0);
                    }
                }
                state.is_playing.store(false, Ordering::SeqCst);
                on_event(PlayerEvent::TrackEnded(generation));
            }
        }
        Ok(false) => {}
        Err(err) => {
            if state.generation.load(Ordering::SeqCst) == generation {
                if let Ok(mut q) = pcm.lock() {
                    if q.generation == generation {
                        q.samples.clear();
                        q.samples.shrink_to(0);
                    }
                }
                state.is_playing.store(false, Ordering::SeqCst);
                on_event(PlayerEvent::TrackError(generation, err));
            }
        }
    }
}

/// Waits cleanly for `PcmQueue` to drain at track end while remaining 100% responsive to late seeks!
enum DrainOutcome {
    Finished,
    Cancelled,
    Seeked(f64, u64),
}

fn drain_pcm_or_seek(
    generation: u64,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
) -> Result<DrainOutcome, String> {
    if let Ok(mut q) = pcm.lock() {
        if q.generation == generation {
            q.stream_eof = true;
            q.priming = false;
        }
    }
    let mut lost_since: Option<Instant> = None;
    while state.generation.load(Ordering::SeqCst) == generation {
        let Ok(mut guard) = pcm.lock() else {
            return Ok(DrainOutcome::Cancelled);
        };
        if guard.generation != generation {
            return Ok(DrainOutcome::Cancelled);
        }
        if let Some((ms, epoch)) = guard.pending_seek.take() {
            return Ok(DrainOutcome::Seeked(ms as f64 / 1000.0, epoch));
        }
        if guard.samples.len() < 2 {
            return Ok(DrainOutcome::Finished);
        }
        if state.device_lost.load(Ordering::Relaxed) && !state.is_paused.load(Ordering::Relaxed) {
            let start = *lost_since.get_or_insert_with(Instant::now);
            if start.elapsed() > Duration::from_secs(30) {
                return Err("Аудиоустройство вывода недоступно.".to_string());
            }
        } else {
            lost_since = None;
        }
        if state.is_paused.load(Ordering::Relaxed) {
            drop(wake.wait(guard));
        } else {
            let _ = wake.wait_timeout(guard, Duration::from_millis(80));
        }
    }
    Ok(DrainOutcome::Cancelled)
}

fn prefetch_hls_first_segment(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    state: &AudioSharedState,
    gen: u64,
) -> Option<PrefetchedAudio> {
    let mut pl_url = url.to_string();
    let text = fetch_text_with_retry(agent, &pl_url, cookie, ua, state, gen).ok()?;
    let mut playlist = parse_m3u8(&pl_url, &text).ok()?;
    if let Some(variant) = playlist.variant_url.take() {
        pl_url = variant;
        let text2 = fetch_text_with_retry(agent, &pl_url, cookie, ua, state, gen).ok()?;
        playlist = parse_m3u8(&pl_url, &text2).ok()?;
    }
    let first = playlist.segments.first()?;
    let seg_bytes =
        fetch_bytes_with_retry(agent, &first.url, cookie, ua, MAX_SEG_BYTES, state, gen).ok()?;
    let mut keys: HashMap<Arc<str>, [u8; 16]> = HashMap::new();
    if let Some(ref key_uri) = first.key_uri {
        if let Ok(k) =
            fetch_bytes_with_retry(agent, key_uri, cookie, ua, MAX_KEY_BYTES, state, gen)
        {
            if let Ok(k16) = crate::hls::normalize_aes_key(&k) {
                keys.insert(key_uri.clone(), k16);
            }
        }
    }
    Some(PrefetchedAudio::Hls {
        url: url.to_string(),
        playlist,
        first_seg_bytes: seg_bytes,
        keys,
    })
}

fn prefetch_direct_prefix(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    state: &AudioSharedState,
    gen: u64,
) -> Option<PrefetchedAudio> {
    if state.generation.load(Ordering::Relaxed) != gen {
        return None;
    }
    let mut req = agent
        .get(url)
        .header("User-Agent", ua)
        .header("Referer", "https://vk.ru/")
        .header("Origin", "https://vk.ru")
        .header("Range", "bytes=0-196607");
    if !cookie.is_empty() && vk_url_allows_cookie(url) {
        req = req.header("Cookie", cookie);
    }
    let resp = req.call().ok()?;
    let status = resp.status();
    if status != 206 && status != 200 {
        return None;
    }

    let total_len = resp
        .header("content-range")
        .and_then(|cr| cr.rsplit_once('/'))
        .and_then(|(_, tot)| tot.parse::<u64>().ok())
        .or_else(|| {
            (status == 200)
                .then(|| {
                    resp.header("content-length")
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .flatten()
        });

    let mut reader = resp.into_reader().take(196_608);
    let mut prefix = Vec::with_capacity(64 * 1024);
    let mut chunk = [0u8; 16_384];
    loop {
        if state.generation.load(Ordering::Relaxed) != gen {
            return None;
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => prefix.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    (prefix.len() >= 4096).then(|| PrefetchedAudio::DirectPrefix {
        url: url.to_string(),
        prefix_bytes: prefix,
        total_len,
    })
}

#[cfg(windows)]
mod backend {
    use super::{fill_output, AudioSharedState, PcmQueue};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use windows::core::{GUID, HRESULT, Interface};
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::Media::Audio::{
        eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
        MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentThread, SetEvent, SetThreadPriority, WaitForMultipleObjects,
        WaitForSingleObject, INFINITE, THREAD_PRIORITY_HIGHEST,
    };

    const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const KSDATAFORMAT_SUBTYPE_PCM: GUID =
        GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
        GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct CoTaskMemGuard(*mut c_void);
    impl Drop for CoTaskMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(Some(self.0)) };
            }
        }
    }

    struct HandleGuard(HANDLE);
    unsafe impl Send for HandleGuard {}
    unsafe impl Sync for HandleGuard {}
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    #[derive(Clone, Copy)]
    enum OutFmt {
        F32,
        I16,
        I32,
    }

    struct Ctrl {
        playing: AtomicBool,
        stop: AtomicBool,
        reset_pending: AtomicBool,
        ctrl_event: HandleGuard,
    }

    pub struct OutputStream {
        ctrl: Arc<Ctrl>,
        thread: Option<JoinHandle<()>>,
    }

    impl OutputStream {
        pub fn play(&self) -> Result<(), ()> {
            self.ctrl.playing.store(true, Ordering::SeqCst);
            unsafe { SetEvent(self.ctrl.ctrl_event.0).map_err(|_| ()) }
        }

        pub fn pause(&self) -> Result<(), ()> {
            self.ctrl.playing.store(false, Ordering::SeqCst);
            unsafe { SetEvent(self.ctrl.ctrl_event.0).map_err(|_| ()) }
        }

        pub fn mark_reset(&self) {
            self.ctrl.reset_pending.store(true, Ordering::SeqCst);
        }
    }

    impl Drop for OutputStream {
        fn drop(&mut self) {
            self.ctrl.stop.store(true, Ordering::SeqCst);
            self.ctrl.playing.store(false, Ordering::SeqCst);
            unsafe {
                let _ = SetEvent(self.ctrl.ctrl_event.0);
            }
            if let Some(h) = self.thread.take() {
                let _ = h.join();
            }
        }
    }

    unsafe fn pwstr_to_string_and_free(p: windows::core::PWSTR) -> String {
        if p.0.is_null() {
            return String::new();
        }
        let _mem = CoTaskMemGuard(p.0 as *mut c_void);
        let mut len = 0usize;
        while *p.0.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len))
    }

    pub fn current_default_device_id() -> Option<String> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _com = ComGuard(hr.is_ok());
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let dev = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .ok()?;
            let id = dev.GetId().ok()?;
            Some(pwstr_to_string_and_free(id))
        }
    }

    // Registry access via `advapi32.dll` (zero extra `windows` Cargo features).
    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            subkey: *const u16,
            options: u32,
            sam_desired: u32,
            result: *mut isize,
        ) -> i32;
        fn RegEnumKeyExW(
            hkey: isize,
            index: u32,
            name: *mut u16,
            cch_name: *mut u32,
            reserved: *const u32,
            class: *mut u16,
            cch_class: *mut u32,
            last_write: *mut u64,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            value_name: *const u16,
            reserved: *const u32,
            val_type: *mut u32,
            data: *mut u8,
            cb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    pub fn device_friendly_name(device_id: &str) -> String {
        const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
        const KEY_READ: u32 = 0x0002_0019;
        const REG_SZ: u32 = 1;

        fn read_reg_sz(hkey: isize, name: &str) -> Option<String> {
            let wname: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mut val_type = 0u32;
            let mut buf = [0u16; 256];
            let mut cb = (buf.len() * 2) as u32;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    ptr::null(),
                    &mut val_type,
                    buf.as_mut_ptr() as *mut u8,
                    &mut cb,
                )
            };
            if rc != 0 || val_type != REG_SZ || cb < 2 {
                return None;
            }
            let len = (cb as usize / 2).min(buf.len());
            let trimmed = buf[..len]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(len);
            let s = String::from_utf16_lossy(&buf[..trimmed]).trim().to_string();
            (!s.is_empty()).then_some(s)
        }

        let guid = device_id
            .rsplit_once('.')
            .map(|(_, g)| g)
            .filter(|g| g.starts_with('{') && g.ends_with('}'));
        let Some(guid) = guid else {
            return device_id.to_string();
        };
        let subkey = format!(
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{guid}\\Properties"
        );
        let wsub: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let mut hkey: isize = 0;
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wsub.as_ptr(), 0, KEY_READ, &mut hkey) } != 0
            || hkey == 0
        {
            return device_id.to_string();
        }
        let dev_desc = read_reg_sz(hkey, "{a45c254e-df1c-4efd-8020-67d146a850e0},2");
        let iface = read_reg_sz(hkey, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6");
        unsafe {
            RegCloseKey(hkey);
        }
        match (dev_desc, iface) {
            (Some(d), Some(i)) if !d.contains(&i) => format!("{d} ({i})"),
            (Some(d), _) => d,
            (None, Some(i)) => i,
            (None, None) => device_id.to_string(),
        }
    }

    pub fn list_active_render_devices() -> Vec<(String, String)> {
        const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
        const KEY_READ: u32 = 0x0002_0019;
        const REG_DWORD: u32 = 4;
        const DEVICE_STATE_ACTIVE: u32 = 1;

        let root: Vec<u16> = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut hroot: isize = 0;
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, root.as_ptr(), 0, KEY_READ, &mut hroot) } != 0
            || hroot == 0
        {
            return Vec::new();
        }
        let val_state: Vec<u16> = "DeviceState"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut out = Vec::new();
        let mut idx = 0u32;
        while idx < 128 {
            let mut name_buf = [0u16; 128];
            let mut cch = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    hroot,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut cch,
                    ptr::null(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            idx += 1;
            if rc != 0 {
                break;
            }
            let guid = String::from_utf16_lossy(&name_buf[..cch as usize]);
            if !guid.starts_with('{') || !guid.ends_with('}') {
                continue;
            }
            let sub: Vec<u16> = format!(
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Render\\{guid}"
            )
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
            let mut hdev: isize = 0;
            if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut hdev) } != 0
                || hdev == 0
            {
                continue;
            }
            let mut state_val = 0u32;
            let mut vtype = 0u32;
            let mut cb = 4u32;
            let qrc = unsafe {
                RegQueryValueExW(
                    hdev,
                    val_state.as_ptr(),
                    ptr::null(),
                    &mut vtype,
                    &mut state_val as *mut u32 as *mut u8,
                    &mut cb,
                )
            };
            unsafe {
                RegCloseKey(hdev);
            }
            if qrc == 0 && vtype == REG_DWORD && state_val == DEVICE_STATE_ACTIVE {
                let id = format!("{{0.0.0.00000000}}.{guid}");
                let friendly = device_friendly_name(&id);
                out.push((id, friendly));
            }
        }
        unsafe {
            RegCloseKey(hroot);
        }
        out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        out
    }

    unsafe fn detect_mix_format(mix: *const WAVEFORMATEX) -> Result<(OutFmt, u32, usize), String> {
        let base = ptr::read_unaligned(mix);
        let sr = base.nSamplesPerSec;
        let ch = base.nChannels.max(1) as usize;
        let tag = base.wFormatTag;
        let bits = base.wBitsPerSample;

        if tag == WAVE_FORMAT_IEEE_FLOAT && bits == 32 {
            return Ok((OutFmt::F32, sr, ch));
        }
        if tag == WAVE_FORMAT_PCM as u16 {
            return match bits {
                16 => Ok((OutFmt::I16, sr, ch)),
                32 => Ok((OutFmt::I32, sr, ch)),
                _ => Err(format!("Unsupported WASAPI PCM bit depth: {bits}")),
            };
        }
        if tag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22 {
            let ext = ptr::read_unaligned(mix as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 {
                return Ok((OutFmt::F32, sr, ch));
            }
            if sub == KSDATAFORMAT_SUBTYPE_PCM {
                return match bits {
                    16 => Ok((OutFmt::I16, sr, ch)),
                    32 => Ok((OutFmt::I32, sr, ch)),
                    _ => Err(format!("Unsupported WASAPI ext PCM bit depth: {bits}")),
                };
            }
        }
        Err(format!(
            "Unsupported WASAPI mix format: tag={tag:#x} bits={bits}"
        ))
    }

    /// Calls `IMMDevice::Activate` (vtable slot 3) directly to avoid pulling in `PROPVARIANT` features.
    unsafe fn activate_audio_client(device: &IMMDevice) -> Result<IAudioClient, String> {
        type ActivateFn = unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            u32,
            *const c_void,
            *mut *mut c_void,
        ) -> HRESULT;
        let raw = device.as_raw();
        let vtbl = *(raw as *const *const usize);
        let activate: ActivateFn = std::mem::transmute(*vtbl.add(3));
        let mut out: *mut c_void = ptr::null_mut();
        let hr = activate(raw, &IAudioClient::IID, CLSCTX_ALL.0, ptr::null(), &mut out);
        if hr.is_err() || out.is_null() {
            return Err(format!("IAudioClient Activate: {hr:?}"));
        }
        Ok(IAudioClient::from_raw(out))
    }

    unsafe fn open_wasapi(
        audio_event: HANDLE,
    ) -> Result<(IAudioClient, IAudioRenderClient, u32, u32, usize, OutFmt, String), String> {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| format!("MMDeviceEnumerator: {e}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|_| "Не найдено устройство вывода звука.".to_string())?;
        let device_id = device
            .GetId()
            .map(|p| pwstr_to_string_and_free(p))
            .unwrap_or_default();

        let client = activate_audio_client(&device)?;
        let mix_ptr = client
            .GetMixFormat()
            .map_err(|e| format!("GetMixFormat: {e}"))?;
        let _mix_guard = CoTaskMemGuard(mix_ptr as *mut c_void);
        let mix_sr = ptr::read_unaligned(mix_ptr).nSamplesPerSec.max(8_000);

        // Prefer stereo f32 with Windows' native mixer conversion (handles 5.1/7.1/mono/i24 seamlessly).
        let stereo_f32 = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: 2,
            nSamplesPerSec: mix_sr,
            nAvgBytesPerSec: mix_sr.saturating_mul(8),
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let buffer_hns: i64 = 500_000; // 50 ms
        let flags_conv = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

        let (client, fmt, sample_rate, channels) = if client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags_conv,
                buffer_hns,
                0,
                &stereo_f32,
                None,
            )
            .is_ok()
        {
            (client, OutFmt::F32, mix_sr, 2)
        } else {
            // Re-activate a clean IAudioClient in case the driver rejects re-calling Initialize().
            drop(client);
            let client = activate_audio_client(&device)?;
            let (fmt, sr, ch) = detect_mix_format(mix_ptr)?;
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                    buffer_hns,
                    0,
                    mix_ptr,
                    None,
                )
                .map_err(|e| format!("IAudioClient Initialize: {e}"))?;
            (client, fmt, sr.max(8_000), ch)
        };

        let buffer_frames = client
            .GetBufferSize()
            .map_err(|e| format!("GetBufferSize: {e}"))?;
        client
            .SetEventHandle(audio_event)
            .map_err(|e| format!("SetEventHandle: {e}"))?;
        let render: IAudioRenderClient = client
            .GetService()
            .map_err(|e| format!("GetService(IAudioRenderClient): {e}"))?;

        Ok((client, render, buffer_frames, sample_rate, channels, fmt, device_id))
    }

    unsafe fn render_available(
        client: &IAudioClient,
        render: &IAudioRenderClient,
        buffer_frames: u32,
        channels: usize,
        sample_rate: u32,
        fmt: OutFmt,
        state: &AudioSharedState,
        pcm: &Mutex<PcmQueue>,
        wake: &Condvar,
        eq_dsp: &mut crate::eq::EqProcessor,
    ) -> Result<(), windows::core::Error> {
        let padding = client.GetCurrentPadding()?;
        let avail = buffer_frames.saturating_sub(padding);
        if avail == 0 {
            return Ok(());
        }
        let raw_ptr = render.GetBuffer(avail)?;
        if raw_ptr.is_null() {
            let _ = render.ReleaseBuffer(0, 0);
            return Ok(());
        }
        let total_samples = avail as usize * channels;
        match fmt {
            OutFmt::F32 => {
                if (raw_ptr as usize) % std::mem::align_of::<f32>() == 0 {
                    let slice = std::slice::from_raw_parts_mut(raw_ptr as *mut f32, total_samples);
                    fill_output(slice, channels, sample_rate, state, pcm, wake, eq_dsp, 0.0, |v| v);
                } else {
                    let _ = render.ReleaseBuffer(0, 0);
                    return Ok(());
                }
            }
            OutFmt::I16 => {
                if (raw_ptr as usize) % std::mem::align_of::<i16>() == 0 {
                    let slice = std::slice::from_raw_parts_mut(raw_ptr as *mut i16, total_samples);
                    fill_output(slice, channels, sample_rate, state, pcm, wake, eq_dsp, 0, |v| {
                        (v.clamp(-1.0, 1.0) * 32767.0) as i16
                    });
                } else {
                    let _ = render.ReleaseBuffer(0, 0);
                    return Ok(());
                }
            }
            OutFmt::I32 => {
                if (raw_ptr as usize) % std::mem::align_of::<i32>() == 0 {
                    let slice = std::slice::from_raw_parts_mut(raw_ptr as *mut i32, total_samples);
                    fill_output(slice, channels, sample_rate, state, pcm, wake, eq_dsp, 0, |v| {
                        (v.clamp(-1.0, 1.0) as f64 * 2_147_483_647.0) as i32
                    });
                } else {
                    let _ = render.ReleaseBuffer(0, 0);
                    return Ok(());
                }
            }
        }
        render.ReleaseBuffer(avail, 0)
    }

    pub fn start_output_stream(
        state: Arc<AudioSharedState>,
        pcm: Arc<Mutex<PcmQueue>>,
        wake: Arc<Condvar>,
        stream_gen: u64,
    ) -> Result<(OutputStream, u32, String), String> {
        let ctrl_ev = unsafe { CreateEventW(None, false, false, None) }
            .map_err(|e| format!("CreateEventW(ctrl): {e}"))?;
        let ctrl = Arc::new(Ctrl {
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            reset_pending: AtomicBool::new(false),
            ctrl_event: HandleGuard(ctrl_ev),
        });
        let ctrl_bg = ctrl.clone();
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(u32, String), String>>(1);

        let handle = thread::Builder::new()
            .name("vk-wasapi".into())
            .spawn(move || unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let _com = ComGuard(hr.is_ok());
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

                let audio_ev = match CreateEventW(None, false, false, None) {
                    Ok(h) => HandleGuard(h),
                    Err(e) => {
                        let _ = init_tx.send(Err(format!("CreateEventW(audio): {e}")));
                        return;
                    }
                };
                let (client, render, buffer_frames, sample_rate, channels, fmt, device_id) =
                    match open_wasapi(audio_ev.0) {
                        Ok(t) => t,
                        Err(e) => {
                            let _ = init_tx.send(Err(e));
                            return;
                        }
                    };
                let _ = init_tx.send(Ok((sample_rate, device_id)));

                let mut eq_dsp = crate::eq::EqProcessor::new();
                let mut started = false;
                let handles = [ctrl_bg.ctrl_event.0, audio_ev.0];
                loop {
                    if ctrl_bg.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let want_play = ctrl_bg.playing.load(Ordering::SeqCst);
                    if !want_play {
                        if started {
                            let _ = client.Stop();
                            started = false;
                        }
                        let _ = WaitForSingleObject(ctrl_bg.ctrl_event.0, INFINITE);
                        continue;
                    }
                    if !started {
                        if ctrl_bg.reset_pending.swap(false, Ordering::SeqCst) {
                            let _ = client.Reset();
                        }
                        // Pre-fill hardware buffer before starting so first period plays cleanly.
                        if render_available(
                            &client,
                            &render,
                            buffer_frames,
                            channels,
                            sample_rate,
                            fmt,
                            &state,
                            &pcm,
                            &wake,
                            &mut eq_dsp,
                        )
                        .is_err()
                        {
                            if state.stream_gen.load(Ordering::SeqCst) == stream_gen {
                                state.device_lost.store(true, Ordering::Relaxed);
                                wake.notify_all();
                            }
                            break;
                        }
                        if client.Start().is_err() {
                            if state.stream_gen.load(Ordering::SeqCst) == stream_gen {
                                state.device_lost.store(true, Ordering::Relaxed);
                                wake.notify_all();
                            }
                            break;
                        }
                        started = true;
                    }

                    let w = WaitForMultipleObjects(&handles, false, 2000);
                    if w == WAIT_OBJECT_0 {
                        // ctrl_event signaled (pause/stop/play) — re-check state at loop top.
                        continue;
                    }
                    if render_available(
                        &client,
                        &render,
                        buffer_frames,
                        channels,
                        sample_rate,
                        fmt,
                        &state,
                        &pcm,
                        &wake,
                        &mut eq_dsp,
                    )
                    .is_err()
                    {
                        if state.stream_gen.load(Ordering::SeqCst) == stream_gen {
                            state.device_lost.store(true, Ordering::Relaxed);
                            wake.notify_all();
                        }
                        break;
                    }
                }
                if started {
                    let _ = client.Stop();
                }
            })
            .map_err(|e| format!("WASAPI thread spawn: {e}"))?;

        match init_rx.recv() {
            Ok(Ok((sr, device_id))) => Ok((
                OutputStream {
                    ctrl,
                    thread: Some(handle),
                },
                sr,
                device_id,
            )),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                Err("WASAPI thread terminated during init.".to_string())
            }
        }
    }
}

#[cfg(not(windows))]
mod backend {
    use super::{fill_output, AudioSharedState, PcmQueue};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{BufferSize, SampleFormat, Stream, StreamConfig};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Condvar, Mutex};

    pub struct OutputStream(Stream);

    impl OutputStream {
        pub fn play(&self) -> Result<(), ()> {
            self.0.play().map_err(|_| ())
        }

        pub fn pause(&self) -> Result<(), ()> {
            self.0.pause().map_err(|_| ())
        }

        pub fn mark_reset(&self) {}
    }

    pub fn current_default_device_id() -> Option<String> {
        cpal::default_host()
            .default_output_device()
            .and_then(|d| d.description().ok().map(|desc| desc.name().to_string()))
    }

    pub fn device_friendly_name(device_id: &str) -> String {
        device_id.to_string()
    }

    pub fn list_active_render_devices() -> Vec<(String, String)> {
        Vec::new()
    }

    pub fn start_output_stream(
        state: Arc<AudioSharedState>,
        pcm: Arc<Mutex<PcmQueue>>,
        wake: Arc<Condvar>,
        stream_gen: u64,
    ) -> Result<(OutputStream, u32, String), String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "Не найдено устройство вывода звука.".to_string())?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_default();
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Ошибка конфигурации аудиоустройства: {e}"))?;

        let sample_rate = supported.sample_rate();
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let mut config: StreamConfig = supported.into();
        config.buffer_size = BufferSize::Default;

        let err_state = state.clone();
        let err_wake = wake.clone();
        let err_fn = move |_| {
            if err_state.stream_gen.load(Ordering::SeqCst) == stream_gen {
                err_state.device_lost.store(true, Ordering::Relaxed);
                err_wake.notify_all();
            }
        };
        let mut eq_dsp = crate::eq::EqProcessor::new();
        let stream = match sample_format {
            SampleFormat::F32 => device
                .build_output_stream(
                    config,
                    move |data: &mut [f32], _| {
                        fill_output(data, channels, sample_rate, &state, &pcm, &wake, &mut eq_dsp, 0.0, |v| v);
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(f32): {e}"))?,
            SampleFormat::I16 => device
                .build_output_stream(
                    config,
                    move |data: &mut [i16], _| {
                        fill_output(data, channels, sample_rate, &state, &pcm, &wake, &mut eq_dsp, 0, |v| {
                            (v.clamp(-1.0, 1.0) * 32767.0) as i16
                        });
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(i16): {e}"))?,
            SampleFormat::U16 => device
                .build_output_stream(
                    config,
                    move |data: &mut [u16], _| {
                        fill_output(
                            data,
                            channels,
                            sample_rate,
                            &state,
                            &pcm,
                            &wake,
                            &mut eq_dsp,
                            32768,
                            |v| {
                                ((v.clamp(-1.0, 1.0) * 32767.0).round() as i32 + 32768)
                                    .clamp(0, 65535) as u16
                            },
                        );
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(u16): {e}"))?,
            other => return Err(format!("Unsupported audio sample format: {other:?}")),
        };

        Ok((OutputStream(stream), sample_rate, device_name))
    }
}

use backend::{
    current_default_device_id, device_friendly_name, list_active_render_devices,
    start_output_stream, OutputStream,
};

#[cfg_attr(not(windows), allow(dead_code))]
pub fn list_output_devices() -> Vec<(String, String)> {
    list_active_render_devices()
}

#[inline]
fn next_output_frame(q: &mut PcmQueue, active: bool, vol: f32, sample_rate: u32) -> (f32, f32) {
    let min_prime = (sample_rate as usize / 20) * 2; // 50ms stereo (low seek/start latency)
    if active && q.priming && (q.stream_eof || q.samples.len() >= min_prime) {
        q.priming = false;
        q.fade_in = 0.0;
    }

    if active && !q.priming && q.samples.len() >= 2 {
        let raw_l = q.samples.pop_front().unwrap_or(0.0);
        let raw_r = q.samples.pop_front().unwrap_or(0.0);
        q.played_frames += 1;

        if q.fade_in < 1.0 {
            let step = 1.0 / (sample_rate as f32 * 0.010).max(128.0);
            q.fade_in = (q.fade_in + step).min(1.0);
        }
        let env = if q.fade_in >= 1.0 {
            1.0
        } else {
            0.5 - 0.5 * (std::f32::consts::PI * q.fade_in).cos()
        };

        q.last_l = q.last_l * 0.992 * (1.0 - env) + raw_l * vol * env;
        q.last_r = q.last_r * 0.992 * (1.0 - env) + raw_r * vol * env;
        (q.last_l, q.last_r)
    } else {
        if q.samples.len() < 2 {
            if q.stream_eof {
                q.samples.clear();
            } else if active && !q.priming {
                q.priming = true;
                q.fade_in = 0.0;
            }
        }
        if q.last_l.abs() > 1e-5 || q.last_r.abs() > 1e-5 {
            q.last_l *= 0.992;
            q.last_r *= 0.992;
            (q.last_l, q.last_r)
        } else {
            q.last_l = 0.0;
            q.last_r = 0.0;
            (0.0, 0.0)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_output<T: Copy>(
    data: &mut [T],
    channels: usize,
    sample_rate: u32,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
    eq_dsp: &mut crate::eq::EqProcessor,
    silence: T,
    convert: impl Fn(f32) -> T,
) {
    let active =
        state.is_playing.load(Ordering::Relaxed) && !state.is_paused.load(Ordering::Relaxed);
    let vol = state.volume();
    let Ok(mut q) = pcm.lock() else {
        data.fill(silence);
        return;
    };

    let low_water = max_buffered_samples(sample_rate) / 2;
    let was_above = q.samples.len() >= low_water;

    for frame in data.chunks_mut(channels.max(1)) {
        let (raw_l, raw_r) = next_output_frame(&mut q, active, 1.0, sample_rate);
        let (l, r) = if active && !q.priming {
            eq_dsp.process_stereo(raw_l, raw_r, vol, sample_rate, &state.eq)
        } else {
            (raw_l * vol, raw_r * vol)
        };
        if channels == 1 {
            frame[0] = convert((l + r) * 0.5);
        } else {
            frame[0] = convert(l);
            frame[1] = convert(r);
            for ch in frame.iter_mut().skip(2) {
                *ch = silence;
            }
        }
    }

    let now_len = q.samples.len();
    let need_wake = (was_above && now_len < low_water) || (q.stream_eof && now_len < 2);

    if active && !q.priming {
        let ms = q.base_ms + (q.played_frames * 1000) / (sample_rate.max(1) as u64);
        state.position_ms.store(ms, Ordering::Relaxed);
    }
    drop(q);
    if need_wake {
        wake.notify_one();
    }
}

/// Condvar wait when buffer is full — wakes immediately on low-water, seek, play, or stop!
enum WaitOutcome {
    Ready,
    Cancelled,
    Seeked(f64, u64),
}

fn wait_for_buffer_space(
    max_buffered: usize,
    generation: u64,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
) -> Result<WaitOutcome, String> {
    let mut lost_since: Option<Instant> = None;
    while state.generation.load(Ordering::SeqCst) == generation {
        let Ok(mut guard) = pcm.lock() else {
            return Ok(WaitOutcome::Cancelled);
        };
        if guard.generation != generation {
            return Ok(WaitOutcome::Cancelled);
        }
        if let Some((ms, epoch)) = guard.pending_seek.take() {
            return Ok(WaitOutcome::Seeked(ms as f64 / 1000.0, epoch));
        }
        if guard.samples.len() < max_buffered {
            return Ok(WaitOutcome::Ready);
        }
        if state.device_lost.load(Ordering::Relaxed) && !state.is_paused.load(Ordering::Relaxed) {
            let start = *lost_since.get_or_insert_with(Instant::now);
            if start.elapsed() > Duration::from_secs(30) {
                return Err("Аудиоустройство вывода недоступно.".to_string());
            }
        } else {
            lost_since = None;
        }
        if state.is_paused.load(Ordering::Relaxed) {
            drop(wake.wait(guard));
        } else {
            let _ = wake.wait_timeout(guard, Duration::from_millis(250));
        }
    }
    Ok(WaitOutcome::Cancelled)
}

#[allow(clippy::too_many_arguments)]
fn play_hls_track(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    duration_hint_sec: u32,
    generation: u64,
    mut seek_epoch: u64,
    pre: Option<PrefetchedAudio>,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
    device_sr: u32,
) -> Result<bool, String> {
    let (playlist, mut first_seg_pre, mut key_cache) = match pre {
        Some(PrefetchedAudio::Hls {
            playlist,
            first_seg_bytes,
            keys,
            ..
        }) => (playlist, Some(first_seg_bytes), keys),
        _ => {
            let mut pl_url = url.to_string();
            let text = fetch_text_with_retry(agent, &pl_url, cookie, ua, state, generation)?;
            let mut pl = parse_m3u8(&pl_url, &text)?;
            if let Some(variant) = pl.variant_url.take() {
                pl_url = variant;
                let text2 = fetch_text_with_retry(agent, &pl_url, cookie, ua, state, generation)?;
                pl = parse_m3u8(&pl_url, &text2)?;
            }
            (pl, None, HashMap::new())
        }
    };

    if playlist.segments.is_empty() {
        return Err("HLS плейлист пуст.".to_string());
    }

    let dur_ms = if playlist.total_duration > 1.0 {
        (playlist.total_duration * 1000.0) as u64
    } else {
        duration_hint_sec as u64 * 1000
    };
    if state.generation.load(Ordering::SeqCst) == generation {
        state.duration_ms.store(dur_ms, Ordering::SeqCst);
    }

    let mut resampler = StereoResampler::new(device_sr);
    let mut sample_buf = SafeSampleBuf::new();
    let mut seg_idx: usize = 0;
    let mut skip_in_seg: f64 = 0.0;
    let mut decoded_any = false;
    let mut max_buffered = max_buffered_samples(device_sr);
    // Keep only the single active demuxed HLS segment (~150 KB) for instant in-segment seeking.
    let mut last_seg: Option<(usize, AudioCodecHint, Arc<[u8]>)> = None;

    loop {
        while seg_idx < playlist.segments.len() {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(false);
            }
            let live_sr = state.device_sr.load(Ordering::Relaxed).max(8_000);
            if live_sr != resampler.dst_sr {
                resampler = StereoResampler::new(live_sr);
                max_buffered = max_buffered_samples(live_sr);
            }
            if let Some((target, epoch)) = take_seek(pcm) {
                let (ni, off) = find_segment_for_time(&playlist.segments, target);
                seg_idx = ni;
                skip_in_seg = off;
                seek_epoch = epoch;
                first_seg_pre = None;
                resampler.reset();
                continue;
            }

            match wait_for_buffer_space(max_buffered, generation, state, pcm, wake)? {
                WaitOutcome::Ready => {}
                WaitOutcome::Cancelled => return Ok(false),
                WaitOutcome::Seeked(target, epoch) => {
                    let (ni, off) = find_segment_for_time(&playlist.segments, target);
                    seg_idx = ni;
                    skip_in_seg = off;
                    seek_epoch = epoch;
                    first_seg_pre = None;
                    resampler.reset();
                    continue;
                }
            }

            let cached = last_seg
                .as_ref()
                .filter(|(i, _, _)| *i == seg_idx)
                .map(|(_, hint, data)| (*hint, data.clone()));

            let (codec_hint, es_arc) = if let Some((hint, data)) = cached {
                (hint, data)
            } else {
                let seg = &playlist.segments[seg_idx];
                let raw_bytes = if seg_idx == 0 {
                    match first_seg_pre.take() {
                        Some(b) => b,
                        None => fetch_bytes_with_retry(
                            agent,
                            &seg.url,
                            cookie,
                            ua,
                            MAX_SEG_BYTES,
                            state,
                            generation,
                        )?,
                    }
                } else {
                    fetch_bytes_with_retry(
                        agent,
                        &seg.url,
                        cookie,
                        ua,
                        MAX_SEG_BYTES,
                        state,
                        generation,
                    )?
                };

                if state.generation.load(Ordering::SeqCst) != generation {
                    return Ok(false);
                }
                if let Some((target, epoch)) = take_seek(pcm) {
                    let (ni, off) = find_segment_for_time(&playlist.segments, target);
                    seg_idx = ni;
                    skip_in_seg = off;
                    seek_epoch = epoch;
                    resampler.reset();
                    continue;
                }

                // In-place AES-128-CBC decrypt (zero extra 300 KB buffer copy; `raw_bytes` consumed!)
                let decrypted = if let Some(ref key_uri) = seg.key_uri {
                    let key16 = if let Some(&k) = key_cache.get(key_uri) {
                        k
                    } else {
                        let k = fetch_bytes_with_retry(
                            agent,
                            key_uri,
                            cookie,
                            ua,
                            MAX_KEY_BYTES,
                            state,
                            generation,
                        )?;
                        let k16 = crate::hls::normalize_aes_key(&k)?;
                        if key_cache.len() >= 32 {
                            key_cache.clear();
                        }
                        key_cache.insert(key_uri.clone(), k16);
                        k16
                    };
                    decrypt_aes128_cbc_smart(&key16, seg.iv, seg.seq, raw_bytes)?
                } else {
                    raw_bytes
                };

                // Consumes `decrypted` immediately before decoding so TS & ES buffers never overlap in RAM!
                let (hint, es_bytes) = demux_ts_audio(decrypted);
                let arc: Arc<[u8]> = Arc::from(es_bytes);
                if !arc.is_empty() && arc.len() <= 2 * 1024 * 1024 {
                    last_seg = Some((seg_idx, hint, arc.clone()));
                } else {
                    last_seg = None;
                }
                (hint, arc)
            };

            if !es_arc.is_empty() {
                decoded_any = true;
                let out_sr = resampler.dst_sr;
                match decode_and_push_buffer(
                    es_arc,
                    codec_hint,
                    skip_in_seg,
                    &mut resampler,
                    &mut sample_buf,
                    out_sr,
                    generation,
                    seek_epoch,
                    state,
                    pcm,
                    wake,
                )? {
                    DecodeOutcome::Finished => skip_in_seg = 0.0,
                    DecodeOutcome::StaleSeek => continue,
                    DecodeOutcome::Cancelled => return Ok(false),
                    DecodeOutcome::Seeked(target, epoch) => {
                        let (ni, off) = find_segment_for_time(&playlist.segments, target);
                        seg_idx = ni;
                        skip_in_seg = off;
                        seek_epoch = epoch;
                        resampler.reset();
                        continue;
                    }
                }
            }
            seg_idx += 1;
        }

        if !decoded_any {
            return Err("Не удалось декодировать сегменты HLS.".to_string());
        }

        // Drain the final ~3 seconds cleanly INSIDE the loop so seeking near track end never skips!
        match drain_pcm_or_seek(generation, state, pcm, wake)? {
            DrainOutcome::Finished => return Ok(true),
            DrainOutcome::Cancelled => return Ok(false),
            DrainOutcome::Seeked(target, epoch) => {
                let (ni, off) = find_segment_for_time(&playlist.segments, target);
                seg_idx = ni;
                skip_in_seg = off;
                seek_epoch = epoch;
                resampler.reset();
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn play_direct_audio_streaming(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    duration_hint_sec: u32,
    generation: u64,
    seek_epoch: u64,
    pre: Option<PrefetchedAudio>,
    state: &Arc<AudioSharedState>,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
    device_sr: u32,
) -> Result<bool, String> {
    let source = match pre {
        Some(PrefetchedAudio::DirectPrefix {
            prefix_bytes,
            total_len,
            ..
        }) => BoundedHttpSource::from_prefetched_prefix(
            prefix_bytes,
            total_len,
            agent.clone(),
            url.to_string(),
            cookie.to_string(),
            ua.to_string(),
            state.clone(),
            generation,
        ),
        _ => {
            let mut last_err = String::new();
            let mut resp_opt = None;
            for attempt in 0..2 {
                if state.generation.load(Ordering::SeqCst) != generation {
                    return Ok(false);
                }
                let mut req = agent
                    .get(url)
                    .header("User-Agent", ua)
                    .header("Referer", "https://vk.ru/")
                    .header("Origin", "https://vk.ru");
                if !cookie.is_empty() && vk_url_allows_cookie(url) {
                    req = req.header("Cookie", cookie);
                }
                match req.call() {
                    Ok(resp) if (200..300).contains(&resp.status()) => {
                        resp_opt = Some(resp);
                        break;
                    }
                    Ok(resp) => last_err = format!("HTTP {}", resp.status()),
                    Err(e) => last_err = format!("GET stream: {e}"),
                }
                if attempt == 0 && state.generation.load(Ordering::SeqCst) == generation {
                    thread::sleep(Duration::from_millis(250));
                }
            }

            let resp = resp_opt.ok_or(last_err)?;
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(false);
            }
            let content_len = resp
                .header("content-length")
                .and_then(|s| s.parse::<u64>().ok());

            BoundedHttpSource::from_reader(
                resp.into_reader(),
                content_len,
                agent.clone(),
                url.to_string(),
                cookie.to_string(),
                ua.to_string(),
                state.clone(),
                generation,
            )
        }
    };

    decoder::play_direct_stream(
        source,
        url,
        duration_hint_sec,
        generation,
        seek_epoch,
        state,
        pcm,
        wake,
        device_sr,
    )
}

enum DecodeOutcome {
    Finished,
    StaleSeek,
    Cancelled,
    Seeked(f64, u64),
}

#[allow(clippy::too_many_arguments)]
fn decode_and_push_buffer(
    bytes: Arc<[u8]>,
    codec_hint: AudioCodecHint,
    skip_sec: f64,
    resampler: &mut StereoResampler,
    sample_buf: &mut SafeSampleBuf,
    device_sr: u32,
    generation: u64,
    seek_epoch: u64,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
    wake: &Condvar,
) -> Result<DecodeOutcome, String> {
    decoder::decode_hls_segment(
        bytes,
        codec_hint,
        skip_sec,
        resampler,
        sample_buf,
        device_sr,
        generation,
        seek_epoch,
        state,
        pcm,
        wake,
    )
}

mod decoder {
    use super::{
        drain_pcm_or_seek, max_buffered_samples, take_seek, wait_for_buffer_space,
        AudioSharedState, BoundedHttpSource, DecodeOutcome, DrainOutcome, PcmQueue, PushResult,
        SafeSampleBuf, StereoResampler, WaitOutcome,
    };
    use crate::hls::AudioCodecHint;
    use std::io::{self, Cursor};
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Condvar, Mutex};
    use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
    use symphonia::core::codecs::CodecParameters;
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::units::Time;

    #[allow(clippy::too_many_arguments)]
    pub fn play_direct_stream(
        source: BoundedHttpSource,
        url: &str,
        duration_hint_sec: u32,
        generation: u64,
        mut seek_epoch: u64,
        state: &Arc<AudioSharedState>,
        pcm: &Mutex<PcmQueue>,
        wake: &Condvar,
        device_sr: u32,
    ) -> Result<bool, String> {
        let mut hint = Hint::new();
        if url.contains(".mp3") {
            hint.with_extension("mp3");
        } else if url.contains(".aac") {
            hint.with_extension("aac");
        }

        let mss = MediaSourceStream::new(Box::new(source), Default::default());
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| format!("Не удалось открыть аудиопоток: {e}"))?;

        let track = format
            .first_track_known_codec(TrackType::Audio)
            .ok_or_else(|| "Аудиодорожка не найдена.".to_string())?;
        let track_id = track.id;
        let Some(CodecParameters::Audio(audio_params)) = track.codec_params.as_ref() else {
            return Err("Аудиодорожка не содержит параметров аудио.".to_string());
        };

        if let (Some(n_frames), Some(sr)) = (track.num_frames, audio_params.sample_rate) {
            if sr > 0 {
                let ms = n_frames.saturating_mul(1000) / (sr as u64);
                if ms > 0 && state.generation.load(Ordering::SeqCst) == generation {
                    state.duration_ms.store(ms, Ordering::SeqCst);
                }
            }
        } else if duration_hint_sec > 0 && state.generation.load(Ordering::SeqCst) == generation {
            state
                .duration_ms
                .store(duration_hint_sec as u64 * 1000, Ordering::SeqCst);
        }

        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
            .map_err(|e| format!("Ошибка создания декодера: {e}"))?;

        let mut max_buffered = max_buffered_samples(device_sr);
        let mut sample_buf = SafeSampleBuf::new();
        let mut resampler = StereoResampler::new(device_sr);
        let mut consecutive_resets: u8 = 0;

        let do_seek = |format: &mut Box<dyn FormatReader>,
                       decoder: &mut Box<dyn AudioDecoder>,
                       resampler: &mut StereoResampler,
                       target: f64,
                       epoch: u64| {
            let time = Time::try_from_secs_f64(target.max(0.0)).unwrap_or(Time::ZERO);
            match format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id),
                },
            ) {
                Ok(seeked) => {
                    if let Some(tb) = format
                        .tracks()
                        .iter()
                        .find(|t| t.id == track_id)
                        .and_then(|t| t.time_base)
                    {
                        if let Some(t) = tb.calc_time(seeked.actual_ts) {
                            let ms = (t.as_secs_f64().max(0.0) * 1000.0) as u64;
                            if let Ok(mut q) = pcm.lock() {
                                if q.generation == generation && q.seek_epoch == epoch {
                                    state.position_ms.store(ms, Ordering::SeqCst);
                                    q.base_ms = ms;
                                    q.played_frames = 0;
                                }
                            }
                        }
                    }
                    decoder.reset();
                    resampler.reset();
                }
                Err(_) => {
                    if let Ok(mut q) = pcm.lock() {
                        if q.generation == generation && q.seek_epoch == epoch {
                            let back = q.pre_seek_ms;
                            q.base_ms = back;
                            q.played_frames = 0;
                            state.position_ms.store(back, Ordering::SeqCst);
                        }
                    }
                }
            }
        };

        loop {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(false);
            }
            let live_sr = state.device_sr.load(Ordering::Relaxed).max(8_000);
            if live_sr != resampler.dst_sr {
                resampler = StereoResampler::new(live_sr);
                max_buffered = max_buffered_samples(live_sr);
            }

            if let Some((target, epoch)) = take_seek(pcm) {
                seek_epoch = epoch;
                do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                continue;
            }

            match wait_for_buffer_space(max_buffered, generation, state, pcm, wake)? {
                WaitOutcome::Ready => {}
                WaitOutcome::Cancelled => return Ok(false),
                WaitOutcome::Seeked(target, epoch) => {
                    seek_epoch = epoch;
                    do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                    continue;
                }
            }

            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => match drain_pcm_or_seek(generation, state, pcm, wake)? {
                    DrainOutcome::Finished => return Ok(true),
                    DrainOutcome::Cancelled => return Ok(false),
                    DrainOutcome::Seeked(target, epoch) => {
                        seek_epoch = epoch;
                        do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                        continue;
                    }
                },
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    match drain_pcm_or_seek(generation, state, pcm, wake)? {
                        DrainOutcome::Finished => return Ok(true),
                        DrainOutcome::Cancelled => return Ok(false),
                        DrainOutcome::Seeked(target, epoch) => {
                            seek_epoch = epoch;
                            do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                            continue;
                        }
                    }
                }
                Err(SymphoniaError::IoError(ref e)) if e.kind() == io::ErrorKind::Interrupted => {
                    return Ok(false);
                }
                Err(SymphoniaError::IoError(e)) => return Err(format!("Сбой потока: {e}")),
                Err(SymphoniaError::ResetRequired) => {
                    consecutive_resets = consecutive_resets.saturating_add(1);
                    if consecutive_resets > 8 {
                        match drain_pcm_or_seek(generation, state, pcm, wake)? {
                            DrainOutcome::Finished => return Ok(true),
                            DrainOutcome::Cancelled => return Ok(false),
                            DrainOutcome::Seeked(target, epoch) => {
                                seek_epoch = epoch;
                                do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                                continue;
                            }
                        }
                    }
                    decoder.reset();
                    continue;
                }
                Err(_) => match drain_pcm_or_seek(generation, state, pcm, wake)? {
                    DrainOutcome::Finished => return Ok(true),
                    DrainOutcome::Cancelled => return Ok(false),
                    DrainOutcome::Seeked(target, epoch) => {
                        seek_epoch = epoch;
                        do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                        continue;
                    }
                },
            };
            consecutive_resets = 0;

            if packet.track_id != track_id {
                continue;
            }

            match decoder.decode(&packet) {
                Ok(decoded) => {
                    let (samples, ch, rate) = sample_buf.copy_from(decoded);
                    match resampler.push(samples, ch, rate, generation, seek_epoch, state, pcm, wake)
                    {
                        PushResult::Ok => {}
                        PushResult::Cancelled => return Ok(false),
                        PushResult::StaleSeek => continue,
                    }
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => match drain_pcm_or_seek(generation, state, pcm, wake)? {
                    DrainOutcome::Finished => return Ok(true),
                    DrainOutcome::Cancelled => return Ok(false),
                    DrainOutcome::Seeked(target, epoch) => {
                        seek_epoch = epoch;
                        do_seek(&mut format, &mut decoder, &mut resampler, target, epoch);
                    }
                },
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decode_hls_segment(
        bytes: Arc<[u8]>,
        codec_hint: AudioCodecHint,
        skip_sec: f64,
        resampler: &mut StereoResampler,
        sample_buf: &mut SafeSampleBuf,
        device_sr: u32,
        generation: u64,
        seek_epoch: u64,
        state: &AudioSharedState,
        pcm: &Mutex<PcmQueue>,
        wake: &Condvar,
    ) -> Result<DecodeOutcome, String> {
        let mut hint = Hint::new();
        match codec_hint {
            AudioCodecHint::Mp3 => {
                hint.with_extension("mp3");
            }
            AudioCodecHint::Aac => {
                hint.with_extension("aac");
            }
            AudioCodecHint::Unknown => {}
        }

        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| format!("Ошибка разбора сегмента: {e}"))?;

        let track = format
            .first_track_known_codec(TrackType::Audio)
            .ok_or_else(|| "Аудиодорожка в сегменте не найдена.".to_string())?;
        let track_id = track.id;
        let Some(CodecParameters::Audio(audio_params)) = track.codec_params.as_ref() else {
            return Err("Аудиодорожка в сегменте не содержит параметров аудио.".to_string());
        };

        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
            .map_err(|e| format!("Ошибка декодера сегмента: {e}"))?;

        let mut frames_to_skip: Option<usize> = None;
        let mut consecutive_resets: u8 = 0;
        let max_buffered = max_buffered_samples(device_sr);

        loop {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(DecodeOutcome::Cancelled);
            }
            if let Some((t, epoch)) = take_seek(pcm) {
                return Ok(DecodeOutcome::Seeked(t, epoch));
            }

            match wait_for_buffer_space(max_buffered, generation, state, pcm, wake)? {
                WaitOutcome::Ready => {}
                WaitOutcome::Cancelled => return Ok(DecodeOutcome::Cancelled),
                WaitOutcome::Seeked(t, epoch) => return Ok(DecodeOutcome::Seeked(t, epoch)),
            }

            let packet = match format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => break,
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == io::ErrorKind::UnexpectedEof =>
                {
                    break;
                }
                Err(SymphoniaError::ResetRequired) => {
                    consecutive_resets = consecutive_resets.saturating_add(1);
                    if consecutive_resets > 8 {
                        break;
                    }
                    decoder.reset();
                    continue;
                }
                Err(_) => break,
            };
            consecutive_resets = 0;

            if packet.track_id != track_id {
                continue;
            }

            match decoder.decode(&packet) {
                Ok(decoded) => {
                    let (samples, ch, rate) = sample_buf.copy_from(decoded);
                    let skip = frames_to_skip.get_or_insert_with(|| {
                        if skip_sec > 0.05 {
                            (skip_sec * rate as f64) as usize
                        } else {
                            0
                        }
                    });
                    let total_frames = samples.len() / ch;
                    if *skip >= total_frames {
                        *skip -= total_frames;
                        continue;
                    }
                    let start = (*skip) * ch;
                    *skip = 0;
                    match resampler.push(
                        &samples[start..],
                        ch,
                        rate,
                        generation,
                        seek_epoch,
                        state,
                        pcm,
                        wake,
                    ) {
                        PushResult::Ok => {}
                        PushResult::Cancelled => return Ok(DecodeOutcome::Cancelled),
                        PushResult::StaleSeek => {
                            if let Some((t, epoch)) = take_seek(pcm) {
                                return Ok(DecodeOutcome::Seeked(t, epoch));
                            }
                            return Ok(DecodeOutcome::StaleSeek);
                        }
                    }
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(_) => break,
            }
        }

        Ok(DecodeOutcome::Finished)
    }
}

fn find_segment_for_time(segments: &[crate::hls::HlsSegment], target_sec: f64) -> (usize, f64) {
    for (idx, seg) in segments.iter().enumerate() {
        if target_sec < seg.start_sec + seg.duration {
            return (idx, (target_sec - seg.start_sec).max(0.0));
        }
    }
    (segments.len().saturating_sub(1), 0.0)
}

fn fetch_text_with_retry(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    state: &AudioSharedState,
    generation: u64,
) -> Result<String, String> {
    let bytes = fetch_bytes_with_retry(agent, url, cookie, ua, MAX_M3U8_BYTES, state, generation)?;
    String::from_utf8(bytes).map_err(|e| format!("Bad UTF-8 in m3u8: {e}"))
}

fn fetch_bytes_with_retry(
    agent: &HttpAgent,
    url: &str,
    cookie: &str,
    ua: &str,
    max_bytes: u64,
    state: &AudioSharedState,
    generation: u64,
) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Err("cancelled".to_string());
        }
        let mut req = agent
            .get(url)
            .header("User-Agent", ua)
            .header("Referer", "https://vk.ru/")
            .header("Origin", "https://vk.ru");
        if !cookie.is_empty() && vk_url_allows_cookie(url) {
            req = req.header("Cookie", cookie);
        }
        match req.call() {
            Ok(resp) if (200..300).contains(&resp.status()) => {
                let cap = resp
                    .header("content-length")
                    .and_then(|s| s.parse::<u64>().ok())
                    .map(|n| n.min(max_bytes).min(64 * 1024) as usize)
                    .unwrap_or_else(|| max_bytes.min(16 * 1024) as usize);
                let mut out = Vec::with_capacity(cap);
                resp.into_reader()
                    .take(max_bytes)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("Read bytes: {e}"))?;
                return Ok(out);
            }
            Ok(resp) => last_err = format!("HTTP {} при загрузке аудио", resp.status()),
            Err(e) => last_err = format!("GET segment: {e}"),
        }
        if attempt == 0 && state.generation.load(Ordering::SeqCst) == generation {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_err)
}
