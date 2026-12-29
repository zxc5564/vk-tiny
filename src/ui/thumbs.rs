//! Smart low-RAM thumbnail cache (`32x32` premultiplied BGRA, <= 192 items ≈ 768 KB in RAM),
//! 3-thread lazy worker pool with urgent-visible + lookahead scheduling, and optional
//! gentle background disk pre-caching for owned library / non-mix playlists.

use super::{post_ui_msg, UiMsg};
use crate::{cache, cover};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, DrawTextW, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT,
    HPEN, TRANSPARENT,
};

/// On-screen size drawn inside 40px list/queue rows (supersampled from 48x48 source bitmap!).
pub const THUMB_SIZE: i32 = 32;
pub const SRC_THUMB_SIZE: i32 = cover::THUMB_PX as i32;
const MAX_RAM_THUMBS: usize = 192; // 192 * 9 KB = ~1.7 MB max in RAM!
const MAX_MISSING: usize = 512;
const WORKER_COUNT: usize = 3;

#[repr(C)]
struct BlendFunction {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

#[link(name = "msimg32")]
extern "system" {
    fn AlphaBlend(
        hdc_dest: HDC,
        x_origin_dest: i32,
        y_origin_dest: i32,
        w_dest: i32,
        h_dest: i32,
        hdc_src: HDC,
        x_origin_src: i32,
        y_origin_src: i32,
        w_src: i32,
        h_src: i32,
        ftn: BlendFunction,
    ) -> i32;
}

struct ThumbRamCache {
    entries: HashMap<(i64, i64), (HBITMAP, u64)>,
    missing: HashSet<(i64, i64)>,
    missing_order: VecDeque<(i64, i64)>,
    in_flight: HashSet<(i64, i64)>,
    clock: u64,
    mem_dc: HDC,
}

impl Default for ThumbRamCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            missing: HashSet::new(),
            missing_order: VecDeque::new(),
            in_flight: HashSet::new(),
            clock: 0,
            mem_dc: HDC::default(),
        }
    }
}

thread_local! {
    static RAM_CACHE: RefCell<ThumbRamCache> = RefCell::new(ThumbRamCache::default());
}

/// Inserts a decoded `32x32` premultiplied BGRA thumbnail into the UI-thread LRU cache.
/// Returns `true` if the entry is now drawable (so caller can invalidate visible rows).
pub fn insert_loaded(key: (i64, i64), bgra: Option<Box<[u8]>>) -> bool {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        st.in_flight.remove(&key);
        let Some(bytes) = bgra else {
            if st.missing.insert(key) {
                st.missing_order.push_back(key);
                while st.missing_order.len() > MAX_MISSING {
                    if let Some(old) = st.missing_order.pop_front() {
                        st.missing.remove(&old);
                    } else {
                        break;
                    }
                }
            }
            return false;
        };
        st.missing.remove(&key);
        let Some(raw) = cover::create_thumb_hbitmap(&bytes) else {
            return false;
        };
        let hbmp = HBITMAP(raw as *mut _);
        st.clock = st.clock.wrapping_add(1);
        let now = st.clock;
        if let Some((old, _)) = st.entries.insert(key, (hbmp, now)) {
            unsafe {
                let _ = DeleteObject(old.into());
            }
        }
        while st.entries.len() > MAX_RAM_THUMBS {
            let oldest_key = st
                .entries
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(&k, _)| k);
            if let Some(ok) = oldest_key {
                if let Some((old_bmp, _)) = st.entries.remove(&ok) {
                    unsafe {
                        let _ = DeleteObject(old_bmp.into());
                    }
                }
            } else {
                break;
            }
        }
        true
    })
}

/// Checks if a track thumbnail is already cached, marked missing, or currently downloading.
pub fn needs_fetch(key: (i64, i64)) -> bool {
    RAM_CACHE.with(|c| {
        let st = c.borrow();
        !st.entries.contains_key(&key)
            && !st.missing.contains(&key)
            && !st.in_flight.contains(&key)
    })
}

pub fn mark_in_flight(key: (i64, i64)) {
    RAM_CACHE.with(|c| {
        c.borrow_mut().in_flight.insert(key);
    });
}

pub fn clear_missing() {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        st.missing.clear();
        st.missing_order.clear();
    });
}

pub fn remove_from_ram_cache(key: (i64, i64)) {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        st.missing.remove(&key);
        st.missing_order.retain(|k| *k != key);
        st.in_flight.remove(&key);
        if let Some((old, _)) = st.entries.remove(&key) {
            unsafe {
                let _ = DeleteObject(old.into());
            }
        }
    });
}

/// Blends a premultiplied `48x48` cover `HBITMAP` directly into the bottom player cover control.
pub unsafe fn alpha_blend_48(hdc_dest: HDC, hdc_src: HDC, x: i32, y: i32) {
    let bf = BlendFunction {
        blend_op: 0, // AC_SRC_OVER
        blend_flags: 0,
        source_constant_alpha: 255,
        alpha_format: 1, // AC_SRC_ALPHA
    };
    let _ = AlphaBlend(
        hdc_dest,
        x,
        y,
        SRC_THUMB_SIZE,
        SRC_THUMB_SIZE,
        hdc_src,
        0,
        0,
        SRC_THUMB_SIZE,
        SRC_THUMB_SIZE,
        bf,
    );
}

/// Releases all cached GDI `HBITMAP`s and the scratch DC (called on `WM_DESTROY` or when disabled).
pub fn clear_ram_cache() {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        for (_, (bmp, _)) in st.entries.drain() {
            unsafe {
                let _ = DeleteObject(bmp.into());
            }
        }
        st.missing.clear();
        st.missing_order.clear();
        st.in_flight.clear();
        if !st.mem_dc.is_invalid() {
            unsafe {
                let _ = DeleteDC(st.mem_dc);
            }
            st.mem_dc = HDC::default();
        }
    });
}

/// Draws a smooth anti-aliased rounded `32x32` cover at `(x, y)` or a subtle placeholder tile.
pub unsafe fn draw_thumb(
    hdc: HDC,
    key: (i64, i64),
    x: i32,
    y: i32,
    br_placeholder: HBRUSH,
    pen_border: HPEN,
    font_note: HFONT,
    clr_muted: u32,
) {
    let hit = RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        if st.mem_dc.is_invalid() {
            st.mem_dc = CreateCompatibleDC(Some(hdc));
        }
        let clock = st.clock.wrapping_add(1);
        let mem_dc = st.mem_dc;
        if let Some((bmp, ts)) = st.entries.get_mut(&key) {
            *ts = clock;
            let bmp_val = *bmp;
            st.clock = clock;
            Some((mem_dc, bmp_val))
        } else {
            None
        }
    });

    if let Some((mem_dc, bmp)) = hit {
        if !mem_dc.is_invalid() {
            let old_bmp = SelectObject(mem_dc, bmp.into());
            let bf = BlendFunction {
                blend_op: 0, // AC_SRC_OVER
                blend_flags: 0,
                source_constant_alpha: 255,
                alpha_format: 1, // AC_SRC_ALPHA
            };
            let _ = AlphaBlend(
                hdc,
                x,
                y,
                THUMB_SIZE,
                THUMB_SIZE,
                mem_dc,
                0,
                0,
                SRC_THUMB_SIZE,
                SRC_THUMB_SIZE,
                bf,
            );
            SelectObject(mem_dc, old_bmp);
            return;
        }
    }

    // Subtle dark rounded placeholder while loading or when track has no cover
    let op = SelectObject(hdc, pen_border.into());
    let ob = SelectObject(hdc, br_placeholder.into());
    let _ = RoundRect(hdc, x, y, x + THUMB_SIZE, y + THUMB_SIZE, 8, 8);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);

    let of = SelectObject(hdc, font_note.into());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(clr_muted));
    let mut glyph = ['♪' as u16];
    let mut grc = RECT {
        left: x,
        top: y,
        right: x + THUMB_SIZE,
        bottom: y + THUMB_SIZE,
    };
    DrawTextW(
        hdc,
        &mut glyph,
        &mut grc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, of);
}

#[derive(Clone)]
pub struct ThumbJob {
    pub key: (i64, i64),
    pub url: Box<str>,
    pub save_to_disk: bool,
    pub urgent: bool,
}

struct SchedState {
    urgent: VecDeque<ThumbJob>,
    lookahead: VecDeque<ThumbJob>,
    queued: HashSet<(i64, i64)>,
    stopped: bool,
}

/// Lazy 3-thread worker pool (0 threads spawned until covers are actually turned ON).
pub struct ThumbScheduler {
    inner: Arc<(Mutex<SchedState>, Condvar)>,
    started: bool,
    precache_gen: Arc<AtomicU64>,
    cache_epoch: Arc<AtomicU64>,
    precache_lock: Arc<Mutex<()>>,
}

impl ThumbScheduler {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(SchedState {
                    urgent: VecDeque::new(),
                    lookahead: VecDeque::new(),
                    queued: HashSet::new(),
                    stopped: false,
                }),
                Condvar::new(),
            )),
            started: false,
            precache_gen: Arc::new(AtomicU64::new(0)),
            cache_epoch: Arc::new(AtomicU64::new(0)),
            precache_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Returns a handle to the cache-invalidation epoch so player cover fetches
    /// never resurrect deleted disk cache files after logout.
    pub fn cache_epoch(&self) -> Arc<AtomicU64> {
        self.cache_epoch.clone()
    }

    /// Bumps the cache epoch and clears pending queues before `cache::clear_all()`.
    pub fn invalidate_and_cancel(&self) {
        self.cache_epoch.fetch_add(1, Ordering::SeqCst);
        self.cancel_all();
    }

    fn ensure_started(&mut self, hwnd_raw: isize, ui_queue: Arc<Mutex<VecDeque<UiMsg>>>) {
        if self.started {
            return;
        }
        if let Ok(mut st) = self.inner.0.lock() {
            st.stopped = false;
        }
        let mut spawned = 0usize;
        for i in 0..WORKER_COUNT {
            let inner = self.inner.clone();
            let q = ui_queue.clone();
            let ep = self.cache_epoch.clone();
            if thread::Builder::new()
                .name(format!("vk-thumb-{i}"))
                .spawn(move || worker_loop(inner, hwnd_raw, q, ep))
                .is_ok()
            {
                spawned += 1;
            }
        }
        if spawned > 0 {
            self.started = true;
        }
    }

    /// Replaces stale queued jobs with the latest visible (urgent) + lookahead viewport batch
    /// so fast scrollbar jumps immediately fetch what is actually on screen.
    pub fn submit_batch(
        &mut self,
        jobs: Vec<ThumbJob>,
        hwnd_raw: isize,
        ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
    ) {
        if jobs.is_empty() {
            return;
        }
        self.ensure_started(hwnd_raw, ui_queue);
        let (lock, cv) = &*self.inner;
        let Ok(mut st) = lock.lock() else {
            return;
        };
        let mut dropped_keys = Vec::new();
        // Clear old off-screen pending queue so the workers pivot straight to the current viewport!
        while let Some(j) = st.urgent.pop_front() {
            st.queued.remove(&j.key);
            dropped_keys.push(j.key);
        }
        while let Some(j) = st.lookahead.pop_front() {
            st.queued.remove(&j.key);
            dropped_keys.push(j.key);
        }
        // Release dropped keys from UI-thread `in_flight` so they can be fetched if scrolled back into view
        RAM_CACHE.with(|c| {
            let mut rc = c.borrow_mut();
            for k in dropped_keys {
                rc.in_flight.remove(&k);
            }
        });
        for job in jobs {
            if !needs_fetch(job.key) {
                continue;
            }
            if st.queued.insert(job.key) {
                mark_in_flight(job.key);
                if job.urgent {
                    st.urgent.push_back(job);
                } else {
                    st.lookahead.push_back(job);
                }
            }
        }
        cv.notify_all();
    }

    /// Clears pending jobs and cancels any running background pre-cache pass.
    pub fn cancel_all(&self) {
        self.precache_gen.fetch_add(1, Ordering::Relaxed);
        let (lock, _) = &*self.inner;
        let mut dropped = Vec::new();
        if let Ok(mut st) = lock.lock() {
            while let Some(j) = st.urgent.pop_front() {
                dropped.push(j.key);
            }
            while let Some(j) = st.lookahead.pop_front() {
                dropped.push(j.key);
            }
            st.queued.clear();
        }
        RAM_CACHE.with(|c| {
            let mut rc = c.borrow_mut();
            for k in dropped {
                rc.in_flight.remove(&k);
            }
        });
    }

    pub fn shutdown(&self) {
        self.precache_gen.fetch_add(1, Ordering::Relaxed);
        let (lock, cv) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.stopped = true;
            st.urgent.clear();
            st.lookahead.clear();
            st.queued.clear();
            cv.notify_all();
        }
    }

    /// Starts a gentle single-threaded background pass that writes missing `48x48` thumbnails
    /// for a non-mix playlist/library directly to disk (without bloating the 192-item RAM cache!).
    /// Takes `Arc<[Track]>` directly (zero URL string cloning) and scans `covers/` once via `read_dir`.
    pub fn start_precache(
        &self,
        tracks: Arc<[crate::vk_api::Track]>,
        hwnd_raw: isize,
        ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
    ) {
        let gen = self.precache_gen.fetch_add(1, Ordering::Relaxed) + 1;
        if tracks.is_empty() {
            return;
        }
        let missing_snapshot: HashSet<(i64, i64)> = RAM_CACHE.with(|c| c.borrow().missing.clone());
        let gen_atom = self.precache_gen.clone();
        let cache_epoch = self.cache_epoch.clone();
        let start_epoch = cache_epoch.load(Ordering::SeqCst);
        let precache_lock = self.precache_lock.clone();
        let _ = thread::Builder::new()
            .name("vk-thumb-cache".into())
            .spawn(move || {
                let Ok(_guard) = precache_lock.lock() else {
                    return;
                };
                if gen_atom.load(Ordering::Relaxed) != gen {
                    return;
                }
                let on_disk = cache::list_cached_cover_keys();
                let mut todo: Vec<((i64, i64), &str)> = Vec::new();
                for t in tracks.iter() {
                    if let Some(ref url) = t.cover_url {
                        if !url.is_empty() {
                            let k = (t.owner_id, t.id);
                            if !missing_snapshot.contains(&k) && !on_disk.contains(&k) {
                                todo.push((k, url.as_ref()));
                            }
                        }
                    }
                }
                let total = todo.len();
                if total == 0 {
                    return;
                }
                let mut done = 0usize;
                let mut fetched = 0usize;
                let mut posted_finished = false;
                for (key, url) in todo {
                    if gen_atom.load(Ordering::Relaxed) != gen {
                        return;
                    }
                    if let Some(bgra) = cover::fetch_and_decode_thumb(url, "") {
                        if gen_atom.load(Ordering::Relaxed) != gen
                            || cache_epoch.load(Ordering::SeqCst) != start_epoch
                        {
                            return;
                        }
                        cache::save_cover_thumb(key.0, key.1, &bgra);
                        fetched += 1;
                    }
                    done += 1;
                    if fetched > 0 && (done % 25 == 0 || done == total) {
                        let fin = done == total;
                        if fin {
                            posted_finished = true;
                        }
                        post_ui_msg(
                            hwnd_raw,
                            &ui_queue,
                            UiMsg::CoverCacheProgress {
                                done,
                                total,
                                finished: fin,
                            },
                        );
                    }
                    thread::sleep(std::time::Duration::from_millis(25));
                }
                if fetched > 0 && !posted_finished {
                    post_ui_msg(
                        hwnd_raw,
                        &ui_queue,
                        UiMsg::CoverCacheProgress {
                            done: total,
                            total,
                            finished: true,
                        },
                    );
                }
            });
    }
}

fn worker_loop(
    inner: Arc<(Mutex<SchedState>, Condvar)>,
    hwnd_raw: isize,
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
    cache_epoch: Arc<AtomicU64>,
) {
    loop {
        let job = {
            let (lock, cv) = &*inner;
            let Ok(mut st) = lock.lock() else {
                return;
            };
            while st.urgent.is_empty() && st.lookahead.is_empty() && !st.stopped {
                let Ok(next) = cv.wait(st) else {
                    return;
                };
                st = next;
            }
            if st.stopped {
                return;
            }
            let j = st
                .urgent
                .pop_front()
                .or_else(|| st.lookahead.pop_front());
            if let Some(ref jj) = j {
                st.queued.remove(&jj.key);
            }
            j
        };
        let Some(job) = job else {
            continue;
        };

        let ep = cache_epoch.load(Ordering::SeqCst);
        let bgra = if let Some(cached) = cache::load_cover_thumb(job.key.0, job.key.1) {
            Some(cached)
        } else {
            let fetched = cover::fetch_and_decode_thumb(&job.url, "");
            if let (Some(ref bytes), true) = (&fetched, job.save_to_disk) {
                if cache_epoch.load(Ordering::SeqCst) == ep {
                    cache::save_cover_thumb(job.key.0, job.key.1, bytes);
                }
            }
            fetched
        };

        if cache_epoch.load(Ordering::SeqCst) != ep {
            continue;
        }
        post_ui_msg(
            hwnd_raw,
            &ui_queue,
            UiMsg::ThumbLoaded {
                key: job.key,
                bgra,
            },
        );
    }
}
