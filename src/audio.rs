//! Minimal-RAM native Windows WASAPI audio engine (`symphonia` MP3/AAC + `cpal`).
//! - Shared keep-alive HTTP connection pools (reuses TLS sessions across tracks for instant start)
//! - Generation-guarded PCM queue (old track samples can never leak into a newly switched track)
//! - Dedicated short-lived thread per track (a stalled CDN socket can never block future tracks)
//! - Lazy 3-second PCM ring buffer (~1.1 MB max in RAM, 0 bytes written to disk, shrinks on stop)
//! - `stream_eof` guarantee (never stalls at track end, always fires `TrackEnded` cleanly)

use crate::hls::{decrypt_aes128_cbc_smart, demux_ts_audio, parse_m3u8, AudioCodecHint, HlsPlaylist};
use crate::vk_api::{build_segment_http_agent, build_streaming_http_agent, DESKTOP_UA};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, SampleFormat, Stream, StreamConfig};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

const BUFFER_SECONDS: usize = 3;

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    TrackEnded(u64),
    TrackError(u64, String),
}

#[derive(Clone)]
enum PrefetchedAudio {
    Hls {
        url: String,
        playlist: HlsPlaylist,
        first_seg_bytes: Vec<u8>,
        keys: HashMap<String, Vec<u8>>,
    },
    DirectPrefix {
        url: String,
        prefix_bytes: Vec<u8>,
        total_len: Option<u64>,
    },
}

pub struct AudioSharedState {
    pub is_playing: AtomicBool,
    pub is_paused: AtomicBool,
    pub volume_bits: AtomicU32,
    pub position_ms: AtomicU64,
    pub duration_ms: AtomicU64,
    pub generation: AtomicU64,
    pub pending_seek_ms: AtomicU64,
}

impl AudioSharedState {
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn take_seek(&self) -> Option<f64> {
        let ms = self.pending_seek_ms.swap(u64::MAX, Ordering::SeqCst);
        (ms != u64::MAX).then_some(ms as f64 / 1000.0)
    }
}

struct PcmQueue {
    generation: u64,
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
    fn reset_for_generation(&mut self, gen: u64, shrink: bool) {
        self.generation = gen;
        self.samples.clear();
        if shrink {
            self.samples.shrink_to(0);
        }
        self.played_frames = 0;
        self.base_ms = 0;
        self.priming = true;
        self.stream_eof = false;
        self.fade_in = 0.0;
    }
}

struct ProgressiveHttpSource {
    reader: Option<Box<dyn Read + Send + Sync>>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    content_len: Option<u64>,
    state: Arc<AudioSharedState>,
    generation: u64,
    source_info: (ureq::Agent, String, String, String),
    reconnects_left: u8,
}

impl ProgressiveHttpSource {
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
            buf: Vec::with_capacity(64 * 1024),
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
            buf: prefix,
            pos: 0,
            eof: complete,
            content_len: total_len,
            state,
            generation,
            source_info: (agent, url, cookie_header, ua),
            reconnects_left: 3,
        }
    }

    fn ensure_reader(&mut self) -> io::Result<()> {
        if self.reader.is_some() || self.eof {
            return Ok(());
        }
        let (ref agent, ref url, ref cookie, ref ua) = self.source_info;
        let start = self.buf.len();
        let mut req = agent
            .get(url)
            .header("User-Agent", ua)
            .header("Referer", "https://vk.ru/")
            .header("Origin", "https://vk.ru")
            .header("Range", &format!("bytes={start}-"));
        if !cookie.is_empty() && url.contains("vk.") {
            req = req.header("Cookie", cookie);
        }
        let resp = req
            .call()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Range GET: {e}")))?;
        match resp.status().as_u16() {
            206 => {
                self.reader = Some(Box::new(resp.into_body().into_reader()));
                Ok(())
            }
            200 => {
                let mut r = resp.into_body().into_reader();
                let mut skip = start;
                let mut discard = [0u8; 16384];
                while skip > 0 {
                    if self.state.generation.load(Ordering::Relaxed) != self.generation {
                        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                    }
                    let to_read = skip.min(discard.len());
                    let n = r.read(&mut discard[..to_read])?;
                    if n == 0 {
                        self.eof = true;
                        return Ok(());
                    }
                    skip -= n;
                }
                self.reader = Some(Box::new(r));
                Ok(())
            }
            416 => {
                self.eof = true;
                Ok(())
            }
            status => Err(io::Error::new(
                io::ErrorKind::Other,
                format!("HTTP {status} on stream continuation"),
            )),
        }
    }

    fn fill_until(&mut self, target_len: usize) -> io::Result<()> {
        if self.buf.len() >= target_len || self.eof {
            return Ok(());
        }
        self.ensure_reader()?;
        let mut chunk = [0u8; 16384];
        while self.buf.len() < target_len && !self.eof {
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
                        .is_some_and(|tot| (self.buf.len() as u64) + 1024 < tot);
                    if premature && self.reconnects_left > 0 {
                        self.reconnects_left -= 1;
                        self.reader = None;
                        self.ensure_reader()?;
                        continue;
                    }
                    self.eof = true;
                    break;
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if self.reconnects_left > 0 && !self.buf.is_empty() {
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

impl Read for ProgressiveHttpSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.pos >= self.buf.len() && !self.eof {
            self.fill_until(self.pos + out.len().min(32768))?;
        }
        let avail = self.buf.len().saturating_sub(self.pos);
        if avail == 0 {
            return Ok(0);
        }
        let n = avail.min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Seek for ProgressiveHttpSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target: i64 = match pos {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                if let Some(len) = self.content_len {
                    len as i64 + d
                } else {
                    self.ensure_reader()?;
                    let mut chunk = [0u8; 32768];
                    while !self.eof {
                        if self.state.generation.load(Ordering::Relaxed) != self.generation {
                            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
                        }
                        if let Some(ref mut r) = self.reader {
                            match r.read(&mut chunk) {
                                Ok(0) => self.eof = true,
                                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                                Err(e) => return Err(e),
                            }
                        } else {
                            self.eof = true;
                        }
                    }
                    self.buf.len() as i64 + d
                }
            }
        };

        if target < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        let target_usize = target as usize;
        if target_usize > self.buf.len() && !self.eof {
            self.fill_until(target_usize)?;
        }
        self.pos = target_usize.min(self.buf.len());
        Ok(self.pos as u64)
    }
}

impl MediaSource for ProgressiveHttpSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.content_len
            .or_else(|| self.eof.then_some(self.buf.len() as u64))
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

    fn push(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        src_sr: u32,
        generation: u64,
        pcm: &Mutex<PcmQueue>,
    ) -> bool {
        let frames = interleaved.len() / channels.max(1);
        if frames == 0 || src_sr == 0 {
            return true;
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
                    return false;
                }
                q.samples.extend(self.scratch.iter().copied());
            }
        }
        true
    }
}

pub struct AudioEngine {
    pub state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    prefetch: Arc<Mutex<Option<PrefetchedAudio>>>,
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
            pending_seek_ms: AtomicU64::new(u64::MAX),
        });

        let pcm = Arc::new(Mutex::new(PcmQueue {
            generation: 0,
            samples: VecDeque::new(),
            played_frames: 0,
            base_ms: 0,
            priming: true,
            stream_eof: false,
            fade_in: 0.0,
            last_l: 0.0,
            last_r: 0.0,
        }));

        let (stream, device_sr) = start_output_stream(state.clone(), pcm.clone())?;

        Ok(Self {
            state,
            pcm,
            prefetch: Arc::new(Mutex::new(None)),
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
        self.state.pending_seek_ms.store(u64::MAX, Ordering::SeqCst);
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.is_playing.store(true, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        self.state
            .duration_ms
            .store(duration_hint_sec as u64 * 1000, Ordering::SeqCst);

        if let Ok(mut q) = self.pcm.lock() {
            q.reset_for_generation(gen, false);
        }

        let state = self.state.clone();
        let pcm = self.pcm.clone();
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
                    state,
                    pcm,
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
        if let Ok(guard) = self.prefetch.lock() {
            let already = guard.as_ref().is_some_and(|p| match p {
                PrefetchedAudio::Hls { url: u, .. }
                | PrefetchedAudio::DirectPrefix { url: u, .. } => u == &url,
            });
            if already {
                return;
            }
        }

        let slot = self.prefetch.clone();
        let agent = self.segment_agent.clone();
        let state = self.state.clone();
        let gen = self.state.generation.load(Ordering::Relaxed);
        thread::spawn(move || {
            if state.generation.load(Ordering::Relaxed) != gen {
                return;
            }
            let ua = if user_agent.is_empty() {
                DESKTOP_UA
            } else {
                user_agent.as_str()
            };
            let fetched = if url.contains(".m3u8") {
                prefetch_hls_first_segment(&agent, &url, &cookie_header, ua)
            } else {
                prefetch_direct_prefix(&agent, &url, &cookie_header, ua)
            };
            if state.generation.load(Ordering::Relaxed) != gen {
                return;
            }
            if let Some(item) = fetched {
                if let Ok(mut guard) = slot.lock() {
                    *guard = Some(item);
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
        !was_paused
    }

    pub fn seek(&self, seconds: f64) {
        if !self.state.is_playing.load(Ordering::Relaxed) {
            return;
        }
        let ms = (seconds.max(0.0) * 1000.0) as u64;
        self.state.position_ms.store(ms, Ordering::SeqCst);
        self.state.pending_seek_ms.store(ms, Ordering::SeqCst);
        if let Ok(mut q) = self.pcm.lock() {
            q.samples.clear();
            q.played_frames = 0;
            q.base_ms = ms;
            q.priming = true;
            q.stream_eof = false;
            q.fade_in = 0.0;
        }
    }

    pub fn stop(&self) {
        let gen = self.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.state.pending_seek_ms.store(u64::MAX, Ordering::SeqCst);
        self.state.is_playing.store(false, Ordering::SeqCst);
        self.state.is_paused.store(false, Ordering::SeqCst);
        self.state.position_ms.store(0, Ordering::SeqCst);
        if let Ok(mut q) = self.pcm.lock() {
            q.reset_for_generation(gen, true);
        }
        if let Ok(mut pre) = self.prefetch.lock() {
            *pre = None;
        }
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
    state: Arc<AudioSharedState>,
    pcm: Arc<Mutex<PcmQueue>>,
    prefetch: Arc<Mutex<Option<PrefetchedAudio>>>,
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

    let pre = prefetch.lock().ok().and_then(|mut g| {
        let matches = g.as_ref().is_some_and(|p| match p {
            PrefetchedAudio::Hls { url: u, .. }
            | PrefetchedAudio::DirectPrefix { url: u, .. } => u == &url,
        });
        matches.then(|| g.take()).flatten()
    });

    let res = if url.contains(".m3u8") {
        play_hls_track(
            &segment_agent,
            &url,
            &cookie_header,
            ua,
            duration_hint_sec,
            generation,
            pre,
            &state,
            &pcm,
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
            pre,
            &state,
            &pcm,
            device_sr,
        )
    };

    match res {
        Ok(true) => {
            if let Ok(mut q) = pcm.lock() {
                if q.generation == generation {
                    q.stream_eof = true;
                    q.priming = false;
                }
            }
            while state.generation.load(Ordering::SeqCst) == generation {
                let remaining = pcm
                    .lock()
                    .map(|q| {
                        if q.generation == generation {
                            q.samples.len()
                        } else {
                            0
                        }
                    })
                    .unwrap_or(0);
                if remaining < 2 {
                    if state.generation.load(Ordering::SeqCst) == generation {
                        state.is_playing.store(false, Ordering::SeqCst);
                        on_event(PlayerEvent::TrackEnded(generation));
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(35));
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

fn prefetch_hls_first_segment(
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
) -> Option<PrefetchedAudio> {
    let mut pl_url = url.to_string();
    let text = fetch_text_with_retry(agent, &pl_url, cookie, ua).ok()?;
    let mut playlist = parse_m3u8(&pl_url, &text).ok()?;
    if let Some(variant) = playlist.variant_url.take() {
        pl_url = variant;
        let text2 = fetch_text_with_retry(agent, &pl_url, cookie, ua).ok()?;
        playlist = parse_m3u8(&pl_url, &text2).ok()?;
    }
    let first = playlist.segments.first()?;
    let seg_bytes = fetch_bytes_with_retry(agent, &first.url, cookie, ua).ok()?;
    let mut keys = HashMap::new();
    if let Some(ref key_uri) = first.key_uri {
        if let Ok(k) = fetch_bytes_with_retry(agent, key_uri, cookie, ua) {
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

    let err_fn = |_| {};
    let stream = match sample_format {
        SampleFormat::F32 => device
            .build_output_stream(
                &config,
                move |data: &mut [f32], _| {
                    fill_output(data, channels, sample_rate, &state, &pcm, 0.0, |v| v);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build_output_stream(f32): {e}"))?,
        SampleFormat::I16 => device
            .build_output_stream(
                &config,
                move |data: &mut [i16], _| {
                    fill_output(data, channels, sample_rate, &state, &pcm, 0, |v| {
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
                    fill_output(data, channels, sample_rate, &state, &pcm, 32768, |v| {
                        ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 65535.0) as u16
                    });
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

fn fill_output<T: Copy>(
    data: &mut [T],
    channels: usize,
    sample_rate: u32,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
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

    if active && !q.priming {
        let ms = q.base_ms + (q.played_frames * 1000) / (sample_rate.max(1) as u64);
        state.position_ms.store(ms, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn play_hls_track(
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
    duration_hint_sec: u32,
    generation: u64,
    pre: Option<PrefetchedAudio>,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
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
            let text = fetch_text_with_retry(agent, &pl_url, cookie, ua)?;
            let mut pl = parse_m3u8(&pl_url, &text)?;
            if let Some(variant) = pl.variant_url.take() {
                pl_url = variant;
                let text2 = fetch_text_with_retry(agent, &pl_url, cookie, ua)?;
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
    let max_buffered = (device_sr as usize) * 2 * BUFFER_SECONDS;

    while seg_idx < playlist.segments.len() {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(false);
        }
        if let Some(target) = state.take_seek() {
            let (ni, off) = find_segment_for_time(&playlist.segments, target);
            seg_idx = ni;
            skip_in_seg = off;
            first_seg_pre = None;
            resampler.reset();
            continue;
        }

        let mut did_seek = false;
        while state.generation.load(Ordering::SeqCst) == generation {
            if let Some(target) = state.take_seek() {
                let (ni, off) = find_segment_for_time(&playlist.segments, target);
                seg_idx = ni;
                skip_in_seg = off;
                first_seg_pre = None;
                resampler.reset();
                did_seek = true;
                break;
            }
            if pcm.lock().map(|q| q.samples.len()).unwrap_or(0) < max_buffered {
                break;
            }
            let ms = if state.is_paused.load(Ordering::Relaxed) { 150 } else { 40 };
            thread::sleep(Duration::from_millis(ms));
        }
        if did_seek {
            continue;
        }
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(false);
        }

        let seg = &playlist.segments[seg_idx];
        let raw_bytes = if seg_idx == 0 {
            match first_seg_pre.take() {
                Some(b) => b,
                None => fetch_bytes_with_retry(agent, &seg.url, cookie, ua)?,
            }
        } else {
            fetch_bytes_with_retry(agent, &seg.url, cookie, ua)?
        };

        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(false);
        }

        let decrypted = if let Some(ref key_uri) = seg.key_uri {
            let key = match key_cache.get(key_uri) {
                Some(k) => k.clone(),
                None => {
                    let k = fetch_bytes_with_retry(agent, key_uri, cookie, ua)?;
                    key_cache.insert(key_uri.clone(), k.clone());
                    k
                }
            };
            decrypt_aes128_cbc_smart(&key, seg.iv, seg.seq, &raw_bytes)?
        } else {
            raw_bytes
        };

        let (codec_hint, es_bytes) = demux_ts_audio(&decrypted);
        drop(decrypted);

        if !es_bytes.is_empty() {
            match decode_and_push_buffer(
                es_bytes,
                codec_hint,
                skip_in_seg,
                &mut resampler,
                device_sr,
                generation,
                state,
                pcm,
            )? {
                DecodeOutcome::Finished => skip_in_seg = 0.0,
                DecodeOutcome::Cancelled => return Ok(false),
                DecodeOutcome::Seeked(target) => {
                    let (ni, off) = find_segment_for_time(&playlist.segments, target);
                    seg_idx = ni;
                    skip_in_seg = off;
                    resampler.reset();
                    continue;
                }
            }
        }
        seg_idx += 1;
    }

    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn play_direct_audio_streaming(
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
    duration_hint_sec: u32,
    generation: u64,
    pre: Option<PrefetchedAudio>,
    state: &Arc<AudioSharedState>,
    pcm: &Mutex<PcmQueue>,
    device_sr: u32,
) -> Result<bool, String> {
    let source = match pre {
        Some(PrefetchedAudio::DirectPrefix {
            prefix_bytes,
            total_len,
            ..
        }) => ProgressiveHttpSource::from_prefetched_prefix(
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
                if attempt == 0 {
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

            ProgressiveHttpSource::from_reader(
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
            let ms = (n_frames * 1000) / (sr as u64);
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

    let max_buffered = (device_sr as usize) * 2 * BUFFER_SECONDS;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut resampler = StereoResampler::new(device_sr);
    let mut consecutive_resets: u8 = 0;

    loop {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(false);
        }

        if let Some(target) = state.take_seek() {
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
            continue;
        }

        while pcm.lock().map(|q| q.samples.len()).unwrap_or(0) >= max_buffered {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(false);
            }
            if let Some(target) = state.take_seek() {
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
                break;
            }
            let ms = if state.is_paused.load(Ordering::Relaxed) { 150 } else { 40 };
            thread::sleep(Duration::from_millis(ms));
        }

        let packet = match probed.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(ref e))
                if e.kind() == io::ErrorKind::UnexpectedEof =>
            {
                return Ok(true);
            }
            Err(SymphoniaError::IoError(ref e)) if e.kind() == io::ErrorKind::Interrupted => {
                return Ok(false);
            }
            Err(SymphoniaError::IoError(e)) => return Err(format!("Сбой потока: {e}")),
            Err(SymphoniaError::ResetRequired) => {
                consecutive_resets = consecutive_resets.saturating_add(1);
                if consecutive_resets > 8 {
                    return Ok(true);
                }
                decoder.reset();
                continue;
            }
            Err(_) => return Ok(true),
        };
        consecutive_resets = 0;

        if packet.track_id() != track_id {
            continue;
        }

        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let ch = spec.channels.count().max(1);
                let buf = sample_buf.get_or_insert_with(|| {
                    SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
                });
                buf.copy_interleaved_ref(decoded);
                if !resampler.push(buf.samples(), ch, spec.rate, generation, pcm) {
                    return Ok(false);
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }

    Ok(true)
}

enum DecodeOutcome {
    Finished,
    Cancelled,
    Seeked(f64),
}

#[allow(clippy::too_many_arguments)]
fn decode_and_push_buffer(
    bytes: Vec<u8>,
    codec_hint: AudioCodecHint,
    skip_sec: f64,
    resampler: &mut StereoResampler,
    device_sr: u32,
    generation: u64,
    state: &AudioSharedState,
    pcm: &Mutex<PcmQueue>,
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
    let mut sample_buf: Option<SampleBuffer<f32>> = None;
    let mut consecutive_resets: u8 = 0;
    let max_buffered = (device_sr as usize) * 2 * BUFFER_SECONDS;

    loop {
        if state.generation.load(Ordering::SeqCst) != generation {
            return Ok(DecodeOutcome::Cancelled);
        }
        if let Some(t) = state.take_seek() {
            return Ok(DecodeOutcome::Seeked(t));
        }

        while pcm.lock().map(|q| q.samples.len()).unwrap_or(0) >= max_buffered {
            if state.generation.load(Ordering::SeqCst) != generation {
                return Ok(DecodeOutcome::Cancelled);
            }
            if let Some(t) = state.take_seek() {
                return Ok(DecodeOutcome::Seeked(t));
            }
            let ms = if state.is_paused.load(Ordering::Relaxed) { 150 } else { 40 };
            thread::sleep(Duration::from_millis(ms));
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
                let spec = *decoded.spec();
                let ch = spec.channels.count().max(1);
                let skip = frames_to_skip.get_or_insert_with(|| {
                    if skip_sec > 0.05 {
                        (skip_sec * spec.rate as f64) as usize
                    } else {
                        0
                    }
                });
                let buf = sample_buf.get_or_insert_with(|| {
                    SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
                });
                buf.copy_interleaved_ref(decoded);
                let samples = buf.samples();
                let total_frames = samples.len() / ch;
                if *skip >= total_frames {
                    *skip -= total_frames;
                    continue;
                }
                let start = (*skip) * ch;
                *skip = 0;
                if !resampler.push(&samples[start..], ch, spec.rate, generation, pcm) {
                    return Ok(DecodeOutcome::Cancelled);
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
) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
        let mut req = agent
            .get(url)
            .header("User-Agent", ua)
            .header("Referer", "https://vk.ru/")
            .header("Origin", "https://vk.ru");
        if !cookie.is_empty() && url.contains("vk.") {
            req = req.header("Cookie", cookie);
        }
        match req.call() {
            Ok(mut resp) if (200..300).contains(&resp.status().as_u16()) => {
                return resp
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| format!("Read text: {e}"));
            }
            Ok(resp) => last_err = format!("HTTP {} при загрузке плейлиста", resp.status().as_u16()),
            Err(e) => last_err = format!("GET m3u8: {e}"),
        }
        if attempt == 0 {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_err)
}

fn fetch_bytes_with_retry(
    agent: &ureq::Agent,
    url: &str,
    cookie: &str,
    ua: &str,
) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for attempt in 0..2 {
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
                let mut out = Vec::with_capacity(128 * 1024);
                resp.into_body()
                    .into_reader()
                    .read_to_end(&mut out)
                    .map_err(|e| format!("Read bytes: {e}"))?;
                return Ok(out);
            }
            Ok(resp) => last_err = format!("HTTP {} при загрузке аудио", resp.status().as_u16()),
            Err(e) => last_err = format!("GET segment: {e}"),
        }
        if attempt == 0 {
            thread::sleep(Duration::from_millis(250));
        }
    }
    Err(last_err)
}
