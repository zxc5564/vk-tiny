//! Minimal-RAM native Windows WASAPI audio engine (`symphonia` MP3/AAC + `cpal`).
//! - Shared keep-alive HTTP connection pools (reuses TLS sessions across tracks for instant start)
//! - Generation + seek-epoch guarded fixed-cap PCM queue (~1.0 MB max in RAM, 0 bytes on disk)
//! - Bounded 256 KB sliding HTTP Range source for direct MP3/AAC streams (never caches full file in RAM)
//! - Condvar-driven backpressure (zero idle busy-polling, <1 ms seek wakeup even while paused)
//! - In-loop `stream_eof` drain (seeking during the final 3 seconds works seamlessly without skipping)

use crate::hls::{decrypt_aes128_cbc_smart, demux_ts_audio, parse_m3u8, AudioCodecHint, HlsPlaylist};
use crate::vk_api::{build_segment_http_agent, build_streaming_http_agent, DESKTOP_UA};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, Stream, StreamConfig};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;
use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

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
        keys: HashMap<Arc<str>, Vec<u8>>,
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
    in_flight_url: Option<String>,
}

pub struct AudioSharedState {
    pub is_playing: AtomicBool,
    pub is_paused: AtomicBool,
    pub volume_bits: AtomicU32,
    pub position_ms: AtomicU64,
    pub duration_ms: AtomicU64,
    pub generation: AtomicU64,
    pub seek_epoch: AtomicU64,
    pub pending_seek_ms: AtomicU64,
    pub device_lost: AtomicBool,
}

impl AudioSharedState {
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn take_seek(&self) -> Option<(f64, u64)> {
        let ms = self.pending_seek_ms.swap(u64::MAX, Ordering::SeqCst);
        if ms != u64::MAX {
            Some((ms as f64 / 1000.0, self.seek_epoch.load(Ordering::SeqCst)))
        } else {
            None
        }
    }
}

struct PcmQueue {
    generation: u64,
    seek_epoch: u64,
    samples: VecDeque<f32>,
    played_frames: u64,
    base_ms: u64,
    priming: bool,
    stream_eof: bool,
    fade_in: f32,
    last_l: f32,
    last_r: f32,
}

impl PcmQueue {
    fn reset_for_generation(&mut self, gen: u64, epoch: u64, shrink: bool) {
        self.generation = gen;
        self.seek_epoch = epoch;
        self.samples.clear();
        if shrink {
            self.samples.shrink_to(0);
        } else if self.samples.capacity() < MAX_PCM_CAPACITY - 1 {
            // Pre-allocate outside the audio push path so `push()` NEVER reallocates under lock!
            self.samples.reserve_exact(MAX_PCM_CAPACITY - 1);
        }
        self.played_frames = 0;
        self.base_ms = 0;
        self.priming = true;
        self.stream_eof = false;
        self.fade_in = 0.0;
    }
}

#[inline]
fn max_buffered_samples(device_sr: u32) -> usize {
    ((device_sr as usize) * 2 * BUFFER_SECONDS).min(MAX_PCM_CAPACITY - 8192)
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
    source_info: (ureq::Agent, String, String, String),
    reconnects_left: u8,
}

impl BoundedHttpSource {
    fn from_reader(
        reader: Box<dyn Read + Send + Sync>,
        content_len: Option<u64>,
        agent: ureq::Agent,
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
        }
    }

    fn from_prefetched_prefix(
        prefix: Vec<u8>,
        total_len: Option<u64>,
        agent: ureq::Agent,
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
        let (ref agent, ref url, ref cookie, ref ua) = self.source_info;
        let mut req = agent
            .get(url)
            .header("User-Agent", ua)
            .header("Referer", "https://vk.ru/")
            .header("Origin", "https://vk.ru");
        if offset > 0 {
            req = req.header("Range", &format!("bytes={offset}-"));
        }
        if !cookie.is_empty() && url.contains("vk.") {
            req = req.header("Cookie", cookie);
        }
        let resp = req
            .call()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Range GET: {e}")))?;
        match resp.status().as_u16() {
            206 => {
                self.reader = Some(Box::new(resp.into_body().into_reader()));
                self.eof = false;
                Ok(())
            }
            200 => {
                let mut r = resp.into_body().into_reader();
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
                        self.ensure_reader()?;
                        continue;
                    }
                    self.eof = true;
                    break;
                }
                Ok(n) => {
                    self.window.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if self.reconnects_left > 0 && self.win_end() > 0 {
                        self.reconnects_left -= 1;
                        self.reader = None;
                        thread::sleep(Duration::from_millis(150));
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
        let target: i64 = match pos {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                if let Some(len) = self.content_len {
                    len as i64 + d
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
        let mut target_u64 = target as u64;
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
            let need = (target_u64 - self.pos) as usize;
            self.fill_more(need)?;
            self.pos = target_u64.min(self.win_end());
            self.compact_window();
            return Ok(self.pos);
        }

        // Otherwise jump cleanly via HTTP Range request, keeping memory flat at ≤256 KB
        self.reader = None;
        self.window.clear();
        self.win_start = target_u64;
        self.pos = target_u64;
        self.eof = false;
        self.open_at(target_u64)?;
        Ok(self.pos)
    }
}

impl MediaSource for BoundedHttpSource {
    fn is_seekable(&self) -> bool {
        self.content_len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.content_len
    }
}

/// Reallocates Symphonia's `SampleBuffer` whenever packet capacity or channel/rate spec changes,
/// preventing `copy_interleaved_ref` panics (`panic = "abort"`) on VBR / HE-AAC / format shifts.
struct SafeSampleBuf {
    buf: Option<SampleBuffer<f32>>,
    spec: Option<SignalSpec>,
    cap_frames: usize,
}

impl SafeSampleBuf {
    fn new() -> Self {
        Self {
            buf: None,
            spec: None,
            cap_frames: 0,
        }
    }

    fn copy_from(&mut self, decoded: symphonia::core::audio::AudioBufferRef<'_>) -> (&[f32], usize, u32) {
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let cap = decoded.capacity();
        if self.buf.is_none() || self.spec != Some(spec) || cap > self.cap_frames {
            self.buf = Some(SampleBuffer::<f32>::new(cap as u64, spec));
            self.spec = Some(spec);
            self.cap_frames = cap;
        }
        let buf = self.buf.as_mut().expect("sample buf initialized");
        buf.copy_interleaved_ref(decoded);
        (buf.samples(), ch, spec.rate)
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
    fn push(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        src_sr: u32,
        generation: u64,
        seek_epoch: u64,
        pcm: &Mutex<PcmQueue>,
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
            while self.phase < total {
                let idx = self.phase.floor() as usize;
                let frac = (self.phase - idx as f64) as f32;
                let (l0, r0) = if idx == 0 {
                    (self.prev_l, self.prev_r)
                } else {
                    let b = (idx - 1) * channels;
                    let l = Self::sanitize(interleaved[b]);
                    let r = if channels >= 2 {
                        Self::sanitize(interleaved[b + 1])
                    } else {
                        l
                    };
                    (l, r)
                };
                let i1 = idx.min(frames - 1) * channels;
                let l1 = Self::sanitize(interleaved[i1]);
                let r1 = if channels >= 2 {
                    Self::sanitize(interleaved[i1 + 1])
                } else {
                    l1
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

        if !self.scratch.is_empty() {
            if let Ok(mut q) = pcm.lock() {
                if q.generation != generation {
                    return PushResult::Cancelled;
                }
                if q.seek_epoch != seek_epoch {
                    return PushResult::StaleSeek;
                }
                q.samples.extend(self.scratch.iter().copied());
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

pub struct AudioEngine {
    pub state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    wake: Arc<Condvar>,
    prefetch: Arc<Mutex<PrefetchSlot>>,
    stream_agent: ureq::Agent,
    segment_agent: ureq::Agent,
    device_sr: u32,
    on_event: Arc<dyn Fn(PlayerEvent) + Send + Sync>,
    _stream: Stream,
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
            pending_seek_ms: AtomicU64::new(u64::MAX),
            device_lost: AtomicBool::new(false),
        });

        let pcm = Arc::new(Mutex::new(PcmQueue {
            generation: 0,
            seek_epoch: 0,
            samples: VecDeque::new(),
            played_frames: 0,
            base_ms: 0,
            priming: true,
            stream_eof: false,
            fade_in: 0.0,
            last_l: 0.0,
            last_r: 0.0,
        }));
        let wake = Arc::new(Condvar::new());

        let (stream, device_sr) = start_output_stream(state.clone(), pcm.clone(), wake.clone())?;

        Ok(Self {
            state,
            pcm,
            wake,
            prefetch: Arc::new(Mutex::new(PrefetchSlot::default())),
            stream_agent: build_streaming_http_agent(),
            segment_agent: build_segment_http_agent(),
            device_sr,
            on_event,
            _stream: stream,
        })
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
        self.state.pending_seek_ms.store(u64::MAX, Ordering::SeqCst);
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.is_playing.store(true, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        self.state
            .duration_ms
            .store(duration_hint_sec as u64 * 1000, Ordering::SeqCst);

        if let Ok(mut q) = self.pcm.lock() {
            q.reset_for_generation(gen, epoch, false);
        }
        self.wake.notify_all();

        let state = self.state.clone();
        let pcm = self.pcm.clone();
        let wake = self.wake.clone();
        let prefetch = self.prefetch.clone();
        let stream_agent = self.stream_agent.clone();
        let segment_agent = self.segment_agent.clone();
        let device_sr = self.device_sr;
        let on_event = self.on_event.clone();

        let _ = thread::Builder::new()
            .name(format!("vk-trk-{gen}"))
            .spawn(move || {
                run_single_track(
                    url,
                    cookie_header,
                    user_agent,
                    duration_hint_sec,
                    gen,
                    epoch,
                    state,
                    pcm,
                    wake,
                    prefetch,
                    stream_agent,
                    segment_agent,
                    device_sr,
                    on_event,
                );
            });

        gen
    }

    pub fn prefetch_next(&self, url: String, cookie_header: String, user_agent: String) {
        if let Ok(mut guard) = self.prefetch.lock() {
            let already_ready = guard.item.as_ref().is_some_and(|p| match p {
                PrefetchedAudio::Hls { url: u, .. }
                | PrefetchedAudio::DirectPrefix { url: u, .. } => u == &url,
            });
            let already_in_flight = guard.in_flight_url.as_deref() == Some(url.as_str());
            if already_ready || already_in_flight {
                return;
            }
            guard.in_flight_url = Some(url.clone());
        } else {
            return;
        }

        let slot = self.prefetch.clone();
        let agent = self.segment_agent.clone();
        let state = self.state.clone();
        let gen = self.state.generation.load(Ordering::Relaxed);
        thread::spawn(move || {
            let fetched = if state.generation.load(Ordering::Relaxed) == gen {
                let ua = if user_agent.is_empty() {
                    DESKTOP_UA
                } else {
                    user_agent.as_str()
                };
                if url.contains(".m3u8") {
                    prefetch_hls_first_segment(&agent, &url, &cookie_header, ua, &state, gen)
                } else {
                    prefetch_direct_prefix(&agent, &url, &cookie_header, ua)
                }
            } else {
                None
            };

            if let Ok(mut guard) = slot.lock() {
                if guard.in_flight_url.as_deref() == Some(url.as_str()) {
                    guard.in_flight_url = None;
                }
                if state.generation.load(Ordering::Relaxed) == gen {
                    if let Some(item) = fetched {
                        guard.item = Some(item);
                    }
                }
            }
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
        }
        self.wake.notify_all();
        !was_paused
    }

    pub fn seek(&self, seconds: f64) {
        if !self.state.is_playing.load(Ordering::Relaxed) || !seconds.is_finite() {
            return;
        }
        let ms = (seconds.max(0.0) * 1000.0).min((u64::MAX - 1) as f64) as u64;
        let epoch = self.state.seek_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.position_ms.store(ms, Ordering::SeqCst);
        self.state.pending_seek_ms.store(ms, Ordering::SeqCst);
        if let Ok(mut q) = self.pcm.lock() {
            q.seek_epoch = epoch;
            q.samples.clear();
            q.played_frames = 0;
            q.base_ms = ms;
            q.priming = true;
            q.stream_eof = false;
            q.fade_in = 0.0;
        }
        self.wake.notify_all();
    }

    pub fn stop(&self) {
        let gen = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let epoch = self.state.seek_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.pending_seek_ms.store(u64::MAX, Ordering::SeqCst);
        self.state.is_playing.store(false, Ordering::SeqCst);
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        if let Ok(mut q) = self.pcm.lock() {
            q.reset_for_generation(gen, epoch, true);
        }
        if let Ok(mut pre) = self.prefetch.lock() {
            pre.item = None;
            pre.in_flight_url = None;
        }
        self.wake.notify_all();
    }

    pub fn set_volume(&self, v: f32) {
        self.state.set_volume(v);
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
    stream_agent: ureq::Agent,
    segment_agent: ureq::Agent,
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
    while state.generation.load(Ordering::SeqCst) == generation {
        if state.device_lost.load(Ordering::Relaxed) {
            return Err("Аудиоустройство отключено.".to_string());
        }
        if let Some((target, epoch)) = state.take_seek() {
            return Ok(DrainOutcome::Seeked(target, epoch));
        }
        let Ok(guard) = pcm.lock() else {
            return Ok(DrainOutcome::Cancelled);
        };
        if guard.generation != generation {
            return Ok(DrainOutcome::Cancelled);
        }
        if guard.samples.len() < 2 {
            return Ok(DrainOutcome::Finished);
        }
        let _ = wake.wait_timeout(guard, Duration::from_millis(80));
    }
    Ok(DrainOutcome::Cancelled)
}

fn prefetch_hls_first_segment(
    agent: &ureq::Agent,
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
    let mut keys: HashMap<Arc<str>, Vec<u8>> = HashMap::new();
    if let Some(ref key_uri) = first.key_uri {
        if let Ok(k) =
            fetch_bytes_with_retry(agent, key_uri, cookie, ua, MAX_KEY_BYTES, state, gen)
        {
            keys.insert(key_uri.clone(), k);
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
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
) -> Option<PrefetchedAudio> {
    let mut req = agent
        .get(url)
        .header("User-Agent", ua)
        .header("Referer", "https://vk.ru/")
        .header("Origin", "https://vk.ru")
        .header("Range", "bytes=0-196607");
    if !cookie.is_empty() && url.contains("vk.") {
        req = req.header("Cookie", cookie);
    }
    let resp = req.call().ok()?;
    let status = resp.status().as_u16();
    if status != 206 && status != 200 {
        return None;
    }

    let total_len = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|cr| cr.rsplit_once('/'))
        .and_then(|(_, tot)| tot.parse::<u64>().ok())
        .or_else(|| {
            (status == 200)
                .then(|| {
                    resp.headers()
                        .get("content-length")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                })
                .flatten()
        });

    let mut prefix = Vec::with_capacity(196_608);
    resp.into_body()
        .into_reader()
        .take(196_608)
        .read_to_end(&mut prefix)
        .ok()?;
    (prefix.len() >= 4096).then(|| PrefetchedAudio::DirectPrefix {
        url: url.to_string(),
        prefix_bytes: prefix,
        total_len,
    })
}

fn start_output_stream(
    state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    wake: Arc<Condvar>,
) -> Result<(Stream, u32), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "Не найдено устройство вывода звука.".to_string())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("Ошибка конфигурации аудиоустройства: {e}"))?;

    let sample_rate = supported.sample_rate().0;
    let channels = supported.channels() as usize;
    let sample_format = supported.sample_format();
    let mut config: StreamConfig = supported.into();
    config.buffer_size = BufferSize::Default;

    let err_state = state.clone();
    let err_wake = wake.clone();
    let err_fn = move |_| {
        err_state.device_lost.store(true, Ordering::Relaxed);
        err_wake.notify_all();
    };
    let stream = match sample_format {
        SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    fill_output(data, channels, sample_rate, &state, &pcm, &wake, 0.0, |v| v);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build_output_stream(f32): {e}"))?,
        SampleFormat::I16 => device
            .build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    fill_output(data, channels, sample_rate, &state, &pcm, &wake, 0, |v| {
                        (v.clamp(-1.0, 1.0) * 32767.0) as i16
                    });
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build_output_stream(i16): {e}"))?,
        SampleFormat::U16 => device
            .build_output_stream(
                &config,
                move |data: &mut [u16], _| {
                    fill_output(
                        data,
                        channels,
                        sample_rate,
                        &state,
                        &pcm,
                        &wake,
                        32768,
                        |v| ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16,
                    );
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build_output_stream(u16): {e}"))?,
        other => return Err(format!("Unsupported WASAPI sample format: {other:?}")),
    };

    stream
        .play()
        .map_err(|e| format!("Failed to start audio stream: {e}"))?;
    Ok((stream, sample_rate))
}

#[inline]
fn next_output_frame(q: &mut PcmQueue, active: bool, vol: f32, sample_rate: u32) -> (f32, f32) {
    let min_prime = (sample_rate as usize / 4) * 2; // 250ms stereo
    if active && q.priming && (q.stream_eof || q.samples.len() >= min_prime) {
        q.priming = false;
        q.fade_in = 0.0;
    }

    if active && !q.priming && q.samples.len() >= 2 {
        let raw_l = q.samples.pop_front().unwrap_or(0.0);
        let raw_r = q.samples.pop_front().unwrap_or(0.0);
        q.played_frames += 1;

        if q.fade_in < 1.0 {
            let step = 1.0 / (sample_rate as f32 * 0.025).max(256.0);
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
        let (l, r) = next_output_frame(&mut q, active, vol, sample_rate);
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
    while state.generation.load(Ordering::SeqCst) == generation {
        if state.device_lost.load(Ordering::Relaxed) {
            return Err("Аудиоустройство отключено.".to_string());
        }
        if let Some((target, epoch)) = state.take_seek() {
            return Ok(WaitOutcome::Seeked(target, epoch));
        }
        let Ok(guard) = pcm.lock() else {
            return Ok(WaitOutcome::Cancelled);
        };
        if guard.generation != generation {
            return Ok(WaitOutcome::Cancelled);
        }
        if guard.samples.len() < max_buffered {
            return Ok(WaitOutcome::Ready);
        }
        let _ = wake.wait_timeout(guard, Duration::from_millis(250));
    }
    Ok(WaitOutcome::Cancelled)
}

#[allow(clippy::too_many_arguments)]
fn play_hls_track(
    agent: &ureq::Agent,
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
    state.duration_ms.store(dur_ms, Ordering::SeqCst);

    let mut resampler = StereoResampler::new(device_sr);
    let mut seg_idx: usize = 0;
    let mut skip_in_seg: f64 = 0.0;
    let mut decoded_any = false;
    let max_buffered = max_buffered_samples(device_sr);

    loop {
        while seg_idx < playlist.segments.len() {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(false);
            }
            if let Some((target, epoch)) = state.take_seek() {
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

            // In-place AES-128-CBC decrypt (zero extra 300 KB buffer copy; `raw_bytes` consumed!)
            let decrypted = if let Some(ref key_uri) = seg.key_uri {
                let key = match key_cache.get(key_uri) {
                    Some(k) => k.clone(),
                    None => {
                        let k = fetch_bytes_with_retry(
                            agent,
                            key_uri,
                            cookie,
                            ua,
                            MAX_KEY_BYTES,
                            state,
                            generation,
                        )?;
                        key_cache.insert(key_uri.clone(), k.clone());
                        k
                    }
                };
                decrypt_aes128_cbc_smart(&key, seg.iv, seg.seq, raw_bytes)?
            } else {
                raw_bytes
            };

            // Consumes `decrypted` immediately before decoding so TS & ES buffers never overlap in RAM!
            let (codec_hint, es_bytes) = demux_ts_audio(decrypted);

            if !es_bytes.is_empty() {
                decoded_any = true;
                match decode_and_push_buffer(
                    es_bytes,
                    codec_hint,
                    skip_in_seg,
                    &mut resampler,
                    device_sr,
                    generation,
                    seek_epoch,
                    state,
                    pcm,
                    wake,
                )? {
                    DecodeOutcome::Finished => skip_in_seg = 0.0,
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
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
    duration_hint_sec: u32,
    generation: u64,
    mut seek_epoch: u64,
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
                if !cookie.is_empty() && url.contains("vk.") {
                    req = req.header("Cookie", cookie);
                }
                match req.call() {
                    Ok(resp) if (200..300).contains(&resp.status().as_u16()) => {
                        resp_opt = Some(resp);
                        break;
                    }
                    Ok(resp) => last_err = format!("HTTP {}", resp.status().as_u16()),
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
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());

            BoundedHttpSource::from_reader(
                Box::new(resp.into_body().into_reader()),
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

    let mut hint = Hint::new();
    if url.contains(".mp3") {
        hint.with_extension("mp3");
    } else if url.contains(".aac") {
        hint.with_extension("aac");
    }

    let mss = MediaSourceStream::new(Box::new(source), Default::default());
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Не удалось открыть аудиопоток: {e}"))?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Аудиодорожка не найдена.".to_string())?;
    let track_id = track.id;

    if let (Some(n_frames), Some(sr)) = (track.codec_params.n_frames, track.codec_params.sample_rate)
    {
        if sr > 0 {
            let ms = n_frames.saturating_mul(1000) / (sr as u64);
            if ms > 0 {
                state.duration_ms.store(ms, Ordering::SeqCst);
            }
        }
    } else if duration_hint_sec > 0 {
        state
            .duration_ms
            .store(duration_hint_sec as u64 * 1000, Ordering::SeqCst);
    }

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Ошибка создания декодера: {e}"))?;

    let max_buffered = max_buffered_samples(device_sr);
    let mut sample_buf = SafeSampleBuf::new();
    let mut resampler = StereoResampler::new(device_sr);
    let mut consecutive_resets: u8 = 0;

    let do_seek = |probed: &mut symphonia::core::probe::ProbeResult,
                   decoder: &mut Box<dyn symphonia::core::codecs::Decoder>,
                   resampler: &mut StereoResampler,
                   target: f64| {
        let secs = target.max(0.0).trunc() as u64;
        let frac = target.max(0.0).fract();
        let _ = probed.format.seek(
            SeekMode::Coarse,
            SeekTo::Time {
                time: Time::new(secs, frac),
                track_id: Some(track_id),
            },
        );
        decoder.reset();
        resampler.reset();
    };

    loop {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(false);
        }

        if let Some((target, epoch)) = state.take_seek() {
            seek_epoch = epoch;
            do_seek(&mut probed, &mut decoder, &mut resampler, target);
            continue;
        }

        match wait_for_buffer_space(max_buffered, generation, state, pcm, wake)? {
            WaitOutcome::Ready => {}
            WaitOutcome::Cancelled => return Ok(false),
            WaitOutcome::Seeked(target, epoch) => {
                seek_epoch = epoch;
                do_seek(&mut probed, &mut decoder, &mut resampler, target);
                continue;
            }
        }

        let packet = match probed.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == io::ErrorKind::UnexpectedEof =>
            {
                match drain_pcm_or_seek(generation, state, pcm, wake)? {
                    DrainOutcome::Finished => return Ok(true),
                    DrainOutcome::Cancelled => return Ok(false),
                    DrainOutcome::Seeked(target, epoch) => {
                        seek_epoch = epoch;
                        do_seek(&mut probed, &mut decoder, &mut resampler, target);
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
                            do_seek(&mut probed, &mut decoder, &mut resampler, target);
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
                    do_seek(&mut probed, &mut decoder, &mut resampler, target);
                    continue;
                }
            },
        };
        consecutive_resets = 0;

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let (samples, ch, rate) = sample_buf.copy_from(decoded);
                match resampler.push(samples, ch, rate, generation, seek_epoch, pcm) {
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
                    do_seek(&mut probed, &mut decoder, &mut resampler, target);
                }
            },
        }
    }
}

enum DecodeOutcome {
    Finished,
    Cancelled,
    Seeked(f64, u64),
}

#[allow(clippy::too_many_arguments)]
fn decode_and_push_buffer(
    bytes: Vec<u8>,
    codec_hint: AudioCodecHint,
    skip_sec: f64,
    resampler: &mut StereoResampler,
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
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Ошибка разбора сегмента: {e}"))?;

    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Аудиодорожка в сегменте не найдена.".to_string())?;
    let track_id = track.id;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Ошибка декодера сегмента: {e}"))?;

    let mut frames_to_skip: Option<usize> = None;
    let mut sample_buf = SafeSampleBuf::new();
    let mut consecutive_resets: u8 = 0;
    let max_buffered = max_buffered_samples(device_sr);

    loop {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(DecodeOutcome::Cancelled);
        }
        if let Some((t, epoch)) = state.take_seek() {
            return Ok(DecodeOutcome::Seeked(t, epoch));
        }

        match wait_for_buffer_space(max_buffered, generation, state, pcm, wake)? {
            WaitOutcome::Ready => {}
            WaitOutcome::Cancelled => return Ok(DecodeOutcome::Cancelled),
            WaitOutcome::Seeked(t, epoch) => return Ok(DecodeOutcome::Seeked(t, epoch)),
        }

        let packet = match probed.format.next_packet() {
            Ok(p) => p,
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

        if packet.track_id() != track_id {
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
                match resampler.push(&samples[start..], ch, rate, generation, seek_epoch, pcm) {
                    PushResult::Ok => {}
                    PushResult::Cancelled => return Ok(DecodeOutcome::Cancelled),
                    PushResult::StaleSeek => {
                        if let Some((t, epoch)) = state.take_seek() {
                            return Ok(DecodeOutcome::Seeked(t, epoch));
                        }
                        return Ok(DecodeOutcome::Finished);
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }

    Ok(DecodeOutcome::Finished)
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
    agent: &ureq::Agent,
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
    agent: &ureq::Agent,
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
        if !cookie.is_empty() && url.contains("vk.") {
            req = req.header("Cookie", cookie);
        }
        match req.call() {
            Ok(resp) if (200..300).contains(&resp.status().as_u16()) => {
                let cap = (max_bytes.min(128 * 1024)) as usize;
                let mut out = Vec::with_capacity(cap);
                resp.into_body()
                    .into_reader()
                    .take(max_bytes)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("Read bytes: {e}"))?;
                return Ok(out);
            }
            Ok(resp) => last_err = format!("HTTP {} при загрузке аудио", resp.status().as_u16()),
            Err(e) => last_err = format!("GET segment: {e}"),
        }
        if attempt == 0 && state.generation.load(Ordering::SeqCst) == generation {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_err)
}
