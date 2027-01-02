//! Smart low-RAM thumbnail cache (`32x32` premultiplied BGRA, <= 192 items ≈ 768 KB in RAM),
//! 3-thread lazy worker pool with urgent-visible + lookahead scheduling, and optional
//! gentle background disk pre-caching for owned library / non-mix playlists.

use super::{post_ui_msg, UiMsg};
use crate::{cache, cover};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, DrawTextW, RoundRect, SelectObject, SetBkMode,
    SetTextColor, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, HBITMAP, HBRUSH, HDC, HFONT,
    HPEN, TRANSPARENT,
};

/// On-screen size drawn inside 48px list/queue rows (matches VK's 40x40 covers).
pub const THUMB_SIZE: i32 = 40;
/// On-screen playlist cover/icon size inside 28px sidebar rows.
pub const PLAYLIST_THUMB_SIZE: i32 = 22;
pub const SRC_THUMB_SIZE: i32 = cover::THUMB_PX as i32;
const PLAYLIST_KEY_OWNER_XOR: i64 = 1_i64 << 62;

/// Disjoint cache key namespace for playlist covers so playlist IDs never collide with track IDs.
/// For any sign-extended 32-bit/50-bit VK `owner_id`, bits 63 and 62 are equal; XORing bit 62 flips them.
#[inline]
pub fn playlist_thumb_key(owner_id: i64, playlist_id: i64) -> (i64, i64) {
    (owner_id ^ PLAYLIST_KEY_OWNER_XOR, playlist_id)
}

#[inline]
pub fn is_playlist_thumb_key(key: (i64, i64)) -> bool {
    (((key.0 >> 62) ^ (key.0 >> 63)) & 1) != 0
}

#[inline]
pub fn unpack_playlist_thumb_key(key: (i64, i64)) -> (i64, i64) {
    (key.0 ^ PLAYLIST_KEY_OWNER_XOR, key.1)
}
const MAX_RAM_THUMBS: usize = 192; // default LRU cap (~1.7 MB max in RAM)
pub const MAX_ALL_RAM_BITMAPS: usize = 4_000; // hard safety cap well under Windows 10,000 GDI limit
const MAX_MISSING: usize = 512;
const MAX_DISK_MISS: usize = 1_024;
const MAX_URL_INDEX: usize = 8_192;
const WORKER_COUNT: usize = 3;

/// Normalizes a VK/CDN cover URL for deduplicating identical covers across albums & playlists.
/// Strips query/fragment (unless `crop=` is present) and normalizes `*.userapi.com` shard hosts
/// on `/impg/` and `/s/v1/` paths so the same image is never downloaded twice over HTTP.
pub fn canonical_cover_url(url: &str) -> &str {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return "";
    }
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let (base, query) = match no_frag.split_once('?') {
        Some((b, q)) => (b, q),
        None => (no_frag, ""),
    };
    if query.contains("crop=") {
        return no_frag;
    }
    if let Some(after_scheme) = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
    {
        if let Some((host, _)) = after_scheme.split_once('/') {
            let hb = host.as_bytes();
            let is_userapi = hb.eq_ignore_ascii_case(b"userapi.com")
                || hb
                    .len()
                    .checked_sub(12)
                    .is_some_and(|off| hb[off..].eq_ignore_ascii_case(b".userapi.com"));
            if is_userapi {
                let path_start = base.len() - after_scheme.len() + host.len();
                let path = &base[path_start..];
                if path.starts_with("/impg/") || path.starts_with("/s/v1/") {
                    return path;
                }
            }
        }
    }
    base
}

fn url_index() -> &'static Mutex<HashMap<u64, (i64, i64)>> {
    static IDX: OnceLock<Mutex<HashMap<u64, (i64, i64)>>> = OnceLock::new();
    IDX.get_or_init(|| Mutex::new(HashMap::new()))
}

#[inline]
fn url_hash(url: &str) -> Option<u64> {
    let canon = canonical_cover_url(url);
    (!canon.is_empty()).then(|| cover::fnv1a64(canon.as_bytes()))
}

pub fn register_cached_url(url: &str, key: (i64, i64)) {
    let Some(h) = url_hash(url) else {
        return;
    };
    if let Ok(mut map) = url_index().lock() {
        if map.contains_key(&h) {
            return;
        }
        if map.len() >= MAX_URL_INDEX {
            // Drop half the entries instead of wiping the whole dedup index.
            let drop_keys: Vec<u64> = map.keys().copied().take(MAX_URL_INDEX / 2).collect();
            for dk in drop_keys {
                map.remove(&dk);
            }
        }
        map.insert(h, key);
    }
}

fn lookup_url_key(url: &str) -> Option<(i64, i64)> {
    let h = url_hash(url)?;
    url_index().lock().ok()?.get(&h).copied()
}

fn remove_url_key_if_eq(url: &str, key: (i64, i64)) {
    let Some(h) = url_hash(url) else {
        return;
    };
    if let Ok(mut map) = url_index().lock() {
        if map.get(&h).copied() == Some(key) {
            map.remove(&h);
        }
    }
}

fn clear_url_index() {
    if let Ok(mut map) = url_index().lock() {
        map.clear();
    }
}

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

/// Content-hash deduplicated thumbnail RAM cache:
/// tracks sharing the same album cover share ONE `HBITMAP` (halves RAM & GDI handles!).
struct ThumbRamCache {
    /// `(owner_id, track_id) -> (content_hash, last_used_tick)`
    entries: HashMap<(i64, i64), (u64, u64)>,
    /// `content_hash -> (HBITMAP, src_px, ref_count)`
    bitmaps: HashMap<u64, (HBITMAP, i32, usize)>,
    missing: HashSet<(i64, i64)>,
    missing_order: VecDeque<(i64, i64)>,
    /// Tracks known to NOT have a `.raw` file on disk yet (prevents NTFS stats on every paint).
    disk_miss: HashSet<(i64, i64)>,
    disk_miss_order: VecDeque<(i64, i64)>,
    in_flight: HashSet<(i64, i64)>,
    ram_mode_all: bool,
    clock: u64,
    total_bytes: usize,
    mem_dc: HDC,
}

impl Default for ThumbRamCache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            bitmaps: HashMap::new(),
            missing: HashSet::new(),
            missing_order: VecDeque::new(),
            disk_miss: HashSet::new(),
            disk_miss_order: VecDeque::new(),
            in_flight: HashSet::new(),
            ram_mode_all: false,
            clock: 0,
            total_bytes: 0,
            mem_dc: HDC::default(),
        }
    }
}

impl ThumbRamCache {
    fn insert_hash_entry(&mut self, key: (i64, i64), hash: u64) {
        self.clock = self.clock.wrapping_add(1);
        let now = self.clock;
        if let Some((old_h, _)) = self.entries.insert(key, (hash, now)) {
            if old_h != hash {
                self.dec_ref(old_h);
            } else {
                return;
            }
        }
        if let Some(slot) = self.bitmaps.get_mut(&hash) {
            slot.2 += 1;
        }
    }

    fn dec_ref(&mut self, hash: u64) {
        let remove = if let Some(slot) = self.bitmaps.get_mut(&hash) {
            slot.2 = slot.2.saturating_sub(1);
            slot.2 == 0
        } else {
            false
        };
        if remove {
            if let Some((bmp, px, _)) = self.bitmaps.remove(&hash) {
                self.total_bytes = self.total_bytes.saturating_sub((px * px * 4) as usize);
                unsafe {
                    let _ = DeleteObject(bmp.into());
                }
            }
        }
    }

    fn insert_raw_bgra(&mut self, key: (i64, i64), bytes: &[u8]) -> bool {
        let hash = cover::fnv1a64(bytes);
        self.insert_raw_bgra_with_hash(key, hash, bytes)
    }

    fn insert_raw_bgra_with_hash(&mut self, key: (i64, i64), hash: u64, bytes: &[u8]) -> bool {
        if self.bitmaps.contains_key(&hash) {
            self.insert_hash_entry(key, hash);
            self.evict_if_needed();
            return true;
        }
        if self.ram_mode_all && self.bitmaps.len() >= MAX_ALL_RAM_BITMAPS {
            return false;
        }
        // Store 40x40 in "all covers in RAM" mode (crisp native list size), 48x48 in LRU mode (supersampled).
        let (hbmp, src_px) = if self.ram_mode_all {
            let Some(small) = cover::downscale_48_to_40(bytes) else {
                return false;
            };
            let Some(raw) = cover::create_dib_hbitmap(&small, cover::LIST_RAM_PX) else {
                return false;
            };
            (HBITMAP(raw as *mut _), cover::LIST_RAM_PX as i32)
        } else {
            let Some(raw) = cover::create_thumb_hbitmap(bytes) else {
                return false;
            };
            (HBITMAP(raw as *mut _), SRC_THUMB_SIZE)
        };
        self.bitmaps.insert(hash, (hbmp, src_px, 0));
        self.total_bytes += (src_px * src_px * 4) as usize;
        self.insert_hash_entry(key, hash);
        self.evict_if_needed();
        true
    }

    fn insert_preloaded_32(&mut self, key: (i64, i64), hash: u64, small_32: Option<&[u8]>) -> bool {
        self.disk_miss.remove(&key);
        self.missing.remove(&key);
        if self.bitmaps.contains_key(&hash) {
            self.insert_hash_entry(key, hash);
            return true;
        }
        let Some(bytes) = small_32 else {
            return false;
        };
        if self.bitmaps.len() >= MAX_ALL_RAM_BITMAPS {
            return false;
        }
        let Some(raw) = cover::create_dib_hbitmap(bytes, cover::LIST_RAM_PX) else {
            return false;
        };
        let px = cover::LIST_RAM_PX as i32;
        self.bitmaps.insert(hash, (HBITMAP(raw as *mut _), px, 0));
        self.total_bytes += (px * px * 4) as usize;
        self.insert_hash_entry(key, hash);
        true
    }

    fn mark_disk_miss(&mut self, key: (i64, i64)) {
        if self.disk_miss.insert(key) {
            self.disk_miss_order.push_back(key);
            while self.disk_miss_order.len() > MAX_DISK_MISS {
                if let Some(old) = self.disk_miss_order.pop_front() {
                    self.disk_miss.remove(&old);
                } else {
                    break;
                }
            }
        }
    }

    fn evict_if_needed(&mut self) {
        if self.ram_mode_all || self.entries.len() <= MAX_RAM_THUMBS {
            return;
        }
        let excess = self.entries.len() - MAX_RAM_THUMBS;
        let mut by_age: Vec<((i64, i64), u64)> =
            self.entries.iter().map(|(&k, &(_, ts))| (k, ts)).collect();
        by_age.sort_unstable_by_key(|&(_, ts)| ts);
        for (ok, _) in by_age.into_iter().take(excess) {
            if let Some((old_h, _)) = self.entries.remove(&ok) {
                self.dec_ref(old_h);
            }
        }
    }
}

thread_local! {
    static RAM_CACHE: RefCell<ThumbRamCache> = RefCell::new(ThumbRamCache::default());
}

/// Switches between default low-RAM LRU (`192` covers) and full deduplicated `32x32` RAM preload.
pub fn set_all_in_ram(enabled: bool) {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        if st.ram_mode_all == enabled {
            return;
        }
        st.ram_mode_all = enabled;
        if !enabled {
            st.evict_if_needed();
        }
    });
}

/// Exact pixel memory currently occupied by cached list cover bitmaps (in bytes).
pub fn ram_cache_bytes() -> usize {
    RAM_CACHE.with(|c| c.borrow().total_bytes)
}

/// Clears `disk_miss` hints so covers newly saved by background precache become instantly drawable.
pub fn clear_disk_miss() {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        st.disk_miss.clear();
        st.disk_miss_order.clear();
    });
}

/// Clears `in_flight` markers so cancelled workers never leave entries stuck unfetchable.
pub fn clear_in_flight() {
    RAM_CACHE.with(|c| {
        c.borrow_mut().in_flight.clear();
    });
}

/// Drops cached RAM entries not present in `keep` (used when switching playlists in all-RAM mode).
pub fn retain_keys(keep: &HashSet<(i64, i64)>) {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        if !st.ram_mode_all {
            return;
        }
        let drop_keys: Vec<(i64, i64)> = st
            .entries
            .keys()
            .copied()
            .filter(|k| !is_playlist_thumb_key(*k) && !keep.contains(k))
            .collect();
        for k in drop_keys {
            if let Some((old_h, _)) = st.entries.remove(&k) {
                st.dec_ref(old_h);
            }
        }
    });
}

/// Inserts a decoded `48x48` premultiplied BGRA thumbnail into the UI-thread cache.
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
        st.disk_miss.remove(&key);
        st.insert_raw_bgra(key, &bytes)
    })
}

/// Inserts a batch of pre-deduplicated `32x32` covers from the background RAM preloader.
pub fn insert_preloaded_batch(items: Vec<((i64, i64), u64, Option<Box<[u8]>>)>) -> bool {
    if items.is_empty() {
        return false;
    }
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        if !st.ram_mode_all {
            return false;
        }
        let mut any = false;
        for (key, hash, small) in items {
            if st.insert_preloaded_32(key, hash, small.as_deref()) {
                any = true;
            }
        }
        any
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
        st.disk_miss.clear();
        st.disk_miss_order.clear();
    });
}

pub fn remove_from_ram_cache(key: (i64, i64)) {
    RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        st.missing.remove(&key);
        st.missing_order.retain(|k| *k != key);
        st.disk_miss.remove(&key);
        st.disk_miss_order.retain(|k| *k != key);
        st.in_flight.remove(&key);
        if let Some((old_h, _)) = st.entries.remove(&key) {
            st.dec_ref(old_h);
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
        st.entries.clear();
        for (_, (bmp, _, _)) in st.bitmaps.drain() {
            unsafe {
                let _ = DeleteObject(bmp.into());
            }
        }
        st.total_bytes = 0;
        st.missing.clear();
        st.missing_order.clear();
        st.disk_miss.clear();
        st.disk_miss_order.clear();
        st.in_flight.clear();
        if !st.mem_dc.is_invalid() {
            unsafe {
                let _ = DeleteDC(st.mem_dc);
            }
            st.mem_dc = HDC::default();
        }
    });
}

/// Draws a smooth anti-aliased rounded cover at `(x, y)` scaled to `dst_px`, or a subtle placeholder tile.
/// Returns `true` if a real cover bitmap was drawn, `false` if a placeholder should be shown.
pub unsafe fn draw_thumb_sized(
    hdc: HDC,
    key: (i64, i64),
    x: i32,
    y: i32,
    dst_px: i32,
    allow_disk: bool,
    draw_placeholder: bool,
    br_placeholder: HBRUSH,
    pen_border: HPEN,
    font_note: HFONT,
    clr_muted: u32,
) -> bool {
    let hit = RAM_CACHE.with(|c| {
        let mut st = c.borrow_mut();
        if st.mem_dc.is_invalid() {
            st.mem_dc = CreateCompatibleDC(Some(hdc));
        }
        let clock = st.clock.wrapping_add(1);
        let mem_dc = st.mem_dc;
        if let Some((hash, ts)) = st.entries.get_mut(&key) {
            let h = *hash;
            *ts = clock;
            st.clock = clock;
            if let Some(&(bmp, src_px, _)) = st.bitmaps.get(&h) {
                return Some((mem_dc, bmp, src_px));
            }
        }
        // Instant zero-flash hit from local disk cache (no network, no WIC decode!).
        if is_playlist_thumb_key(key) && !st.disk_miss.contains(&key) && !st.missing.contains(&key) {
            let (oid, pid) = unpack_playlist_thumb_key(key);
            if let Some(cached) = cache::load_playlist_cover(oid, pid) {
                st.in_flight.remove(&key);
                if st.insert_raw_bgra(key, &cached) {
                    if let Some(&(h, _)) = st.entries.get(&key) {
                        if let Some(&(bmp, src_px, _)) = st.bitmaps.get(&h) {
                            return Some((mem_dc, bmp, src_px));
                        }
                    }
                } else {
                    st.mark_disk_miss(key);
                }
            } else {
                st.mark_disk_miss(key);
            }
        } else if allow_disk && !st.disk_miss.contains(&key) && !st.missing.contains(&key) {
            if let Some(hash) = cache::cover_thumb_hash(key.0, key.1) {
                if let Some(&(bmp, src_px, _)) = st.bitmaps.get(&hash) {
                    st.in_flight.remove(&key);
                    st.insert_hash_entry(key, hash);
                    st.evict_if_needed();
                    return Some((mem_dc, bmp, src_px));
                }
                if !(st.ram_mode_all && st.bitmaps.len() >= MAX_ALL_RAM_BITMAPS) {
                    if let Some(cached) = cache::load_cover_thumb_by_hash(hash) {
                        st.in_flight.remove(&key);
                        if st.insert_raw_bgra_with_hash(key, hash, &cached) {
                            if let Some(&(h, _)) = st.entries.get(&key) {
                                if let Some(&(bmp, src_px, _)) = st.bitmaps.get(&h) {
                                    return Some((mem_dc, bmp, src_px));
                                }
                            }
                        } else {
                            st.mark_disk_miss(key);
                        }
                    } else {
                        cache::prune_stale_cover_key(key.0, key.1, hash);
                        st.mark_disk_miss(key);
                    }
                }
            } else if cache::is_cover_migrating()
                && !(st.ram_mode_all && st.bitmaps.len() >= MAX_ALL_RAM_BITMAPS)
            {
                if let Some(cached) = cache::load_cover_thumb(key.0, key.1) {
                    st.in_flight.remove(&key);
                    if st.insert_raw_bgra(key, &cached) {
                        if let Some(&(h, _)) = st.entries.get(&key) {
                            if let Some(&(bmp, src_px, _)) = st.bitmaps.get(&h) {
                                return Some((mem_dc, bmp, src_px));
                            }
                        }
                    } else {
                        st.mark_disk_miss(key);
                    }
                } else {
                    st.mark_disk_miss(key);
                }
            } else {
                st.mark_disk_miss(key);
            }
        }
        None
    });

    if let Some((mem_dc, bmp, src_px)) = hit {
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
                dst_px,
                dst_px,
                mem_dc,
                0,
                0,
                src_px,
                src_px,
                bf,
            );
            SelectObject(mem_dc, old_bmp);
            return true;
        }
    }

    if !draw_placeholder {
        return false;
    }

    // Subtle dark rounded placeholder while loading or when track has no cover
    let r = (dst_px / 4).clamp(6, 12);
    let op = SelectObject(hdc, pen_border.into());
    let ob = SelectObject(hdc, br_placeholder.into());
    let _ = RoundRect(hdc, x, y, x + dst_px, y + dst_px, r, r);
    SelectObject(hdc, op);
    SelectObject(hdc, ob);

    let of = SelectObject(hdc, font_note.into());
    SetBkMode(hdc, TRANSPARENT);
    SetTextColor(hdc, COLORREF(clr_muted));
    let mut glyph = ['♪' as u16];
    let mut grc = RECT {
        left: x,
        top: y,
        right: x + dst_px,
        bottom: y + dst_px,
    };
    DrawTextW(
        hdc,
        &mut glyph,
        &mut grc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    SelectObject(hdc, of);
    false
}

/// Draws a smooth anti-aliased rounded `40x40` (DPI-scaled) cover at `(x, y)` or a subtle placeholder tile.
pub unsafe fn draw_thumb(
    hdc: HDC,
    key: (i64, i64),
    x: i32,
    y: i32,
    dst_px: i32,
    br_placeholder: HBRUSH,
    pen_border: HPEN,
    font_note: HFONT,
    clr_muted: u32,
) {
    let _ = draw_thumb_sized(
        hdc,
        key,
        x,
        y,
        dst_px,
        true,
        true,
        br_placeholder,
        pen_border,
        font_note,
        clr_muted,
    );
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
    ram_preload_gen: Arc<AtomicU64>,
    cache_epoch: Arc<AtomicU64>,
    precache_lock: Arc<Mutex<()>>,
    ram_preload_lock: Arc<Mutex<()>>,
    in_flight_urls: Arc<Mutex<HashSet<u64>>>,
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
            ram_preload_gen: Arc::new(AtomicU64::new(0)),
            cache_epoch: Arc::new(AtomicU64::new(0)),
            precache_lock: Arc::new(Mutex::new(())),
            ram_preload_lock: Arc::new(Mutex::new(())),
            in_flight_urls: Arc::new(Mutex::new(HashSet::new())),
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
        clear_url_index();
        self.cancel_all();
        clear_in_flight();
    }

    pub fn cancel_ram_preload(&self) {
        self.ram_preload_gen.fetch_add(1, Ordering::Relaxed);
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
            let inflight_urls = self.in_flight_urls.clone();
            if thread::Builder::new()
                .name(format!("vk-thumb-{i}"))
                .spawn(move || worker_loop(inner, hwnd_raw, q, ep, inflight_urls))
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

    /// Clears pending jobs and cancels any running background pre-cache / RAM-preload passes.
    pub fn cancel_all(&self) {
        self.precache_gen.fetch_add(1, Ordering::Relaxed);
        self.ram_preload_gen.fetch_add(1, Ordering::Relaxed);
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
        self.ram_preload_gen.fetch_add(1, Ordering::Relaxed);
        let (lock, cv) = &*self.inner;
        if let Ok(mut st) = lock.lock() {
            st.stopped = true;
            st.urgent.clear();
            st.lookahead.clear();
            st.queued.clear();
            cv.notify_all();
        }
    }

    /// Preloads all already-cached covers for `tracks` into RAM in compact deduplicated `32x32`
    /// form (`4,096 B` per unique album cover) in smooth batches of 64 so the UI stays responsive.
    pub fn start_preload_all_ram(
        &self,
        tracks: Arc<[crate::vk_api::Track]>,
        hwnd_raw: isize,
        ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
    ) {
        let gen = self.ram_preload_gen.fetch_add(1, Ordering::Relaxed) + 1;
        if tracks.is_empty() {
            return;
        }
        let (already_in_ram, already_in_ram_hashes): (HashSet<(i64, i64)>, HashSet<u64>) =
            RAM_CACHE.with(|c| {
                let st = c.borrow();
                (
                    st.entries.keys().copied().collect(),
                    st.bitmaps.keys().copied().collect(),
                )
            });
        let gen_atom = self.ram_preload_gen.clone();
        let epoch = self.cache_epoch.load(Ordering::SeqCst);
        let ep_atom = self.cache_epoch.clone();
        let lock = self.ram_preload_lock.clone();
        let _ = thread::Builder::new()
            .name("vk-thumb-ram".into())
            .spawn(move || {
                let Ok(_guard) = lock.lock() else {
                    return;
                };
                if gen_atom.load(Ordering::Relaxed) != gen
                    || ep_atom.load(Ordering::SeqCst) != epoch
                {
                    return;
                }
                cache::wait_cover_maintenance();
                let hash_map = cache::snapshot_cover_hashes();
                let mut seen_keys: HashSet<(i64, i64)> = HashSet::new();
                let mut sent_hashes: HashSet<u64> = already_in_ram_hashes;
                let mut batch: Vec<((i64, i64), u64, Option<Box<[u8]>>)> = Vec::with_capacity(64);
                for t in tracks.iter() {
                    if gen_atom.load(Ordering::Relaxed) != gen
                        || ep_atom.load(Ordering::SeqCst) != epoch
                    {
                        return;
                    }
                    let key = (t.owner_id, t.id);
                    if !seen_keys.insert(key) || already_in_ram.contains(&key) {
                        continue;
                    }
                    let Some(&hash) = hash_map.get(&key) else {
                        continue;
                    };
                    if let Some(ref url) = t.cover_url {
                        register_cached_url(url, key);
                    }
                    let payload = if sent_hashes.contains(&hash) {
                        // Already loaded/sent for another track sharing this album cover — 0 disk reads, 0 hashing!
                        None
                    } else if sent_hashes.len() >= MAX_ALL_RAM_BITMAPS {
                        continue;
                    } else {
                        let Some(bgra48) = cache::load_cover_thumb_by_hash(hash) else {
                            cache::prune_stale_cover_key(key.0, key.1, hash);
                            continue;
                        };
                        let Some(small) = cover::downscale_48_to_40(&bgra48) else {
                            continue;
                        };
                        sent_hashes.insert(hash);
                        Some(small)
                    };
                    batch.push((key, hash, payload));
                    if batch.len() >= 64 {
                        post_ui_msg(
                            hwnd_raw,
                            &ui_queue,
                            UiMsg::ThumbsBatchLoaded {
                                items: std::mem::take(&mut batch),
                            },
                        );
                    }
                }
                if !batch.is_empty()
                    && gen_atom.load(Ordering::Relaxed) == gen
                    && ep_atom.load(Ordering::SeqCst) == epoch
                {
                    post_ui_msg(
                        hwnd_raw,
                        &ui_queue,
                        UiMsg::ThumbsBatchLoaded { items: batch },
                    );
                }
            });
    }

    /// Starts a gentle single-threaded background pass that writes missing `48x48` thumbnails
    /// for a non-mix playlist/library directly to disk (without bloating the 192-item RAM cache!).
    /// Deduplicates by canonical `cover_url` across `tracks`, `seed_tracks` (e.g. main library),
    /// and the global URL index so identical album/playlist covers are copied locally instead of
    /// re-downloaded over HTTP.
    pub fn start_precache(
        &self,
        tracks: Arc<[crate::vk_api::Track]>,
        seed_tracks: Option<Arc<[crate::vk_api::Track]>>,
        library_owner_id: i64,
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
                if gen_atom.load(Ordering::Relaxed) != gen
                    || cache_epoch.load(Ordering::SeqCst) != start_epoch
                {
                    return;
                }
                cache::wait_cover_maintenance();
                if gen_atom.load(Ordering::Relaxed) != gen
                    || cache_epoch.load(Ordering::SeqCst) != start_epoch
                {
                    return;
                }
                let hash_map = cache::snapshot_cover_hashes();
                let mut seen_todo: HashSet<(i64, i64)> = HashSet::new();
                let mut todo: Vec<((i64, i64), &str)> = Vec::new();
                for t in tracks.iter() {
                    if let Some(ref url) = t.cover_url {
                        if !url.is_empty() {
                            let k = (t.owner_id, t.id);
                            if hash_map.contains_key(&k) {
                                register_cached_url(url, k);
                            } else if !missing_snapshot.contains(&k) && seen_todo.insert(k) {
                                todo.push((k, url.as_ref()));
                            }
                        }
                    }
                }
                let total = todo.len();
                if total == 0 {
                    return;
                }
                // Only read & parse library playlist `pl_-1.bin` when there are actually missing covers!
                if let Some(ref lib) = seed_tracks {
                    for t in lib.iter() {
                        let k = (t.owner_id, t.id);
                        if hash_map.contains_key(&k) {
                            if let Some(ref url) = t.cover_url {
                                register_cached_url(url, k);
                            }
                        }
                    }
                } else if library_owner_id > 0 {
                    if let Some(lib) = cache::load_tracks(library_owner_id, -1) {
                        for t in lib.iter() {
                            let k = (t.owner_id, t.id);
                            if hash_map.contains_key(&k) {
                                if let Some(ref url) = t.cover_url {
                                    register_cached_url(url, k);
                                }
                            }
                        }
                    }
                }
                let mut done = 0usize;
                let mut saved = 0usize;
                let mut posted_finished = false;
                let mut failed_urls: HashSet<u64> = HashSet::new();
                for (key, url) in todo {
                    if gen_atom.load(Ordering::Relaxed) != gen
                        || cache_epoch.load(Ordering::SeqCst) != start_epoch
                    {
                        return;
                    }
                    let uhash = url_hash(url);
                    if uhash.is_some_and(|h| failed_urls.contains(&h)) {
                        done += 1;
                        continue;
                    }
                    // Zero-copy alias in disk index when another track/album/library entry already has this cover!
                    let mut copied = false;
                    if let Some(src_key) = lookup_url_key(url) {
                        if src_key != key {
                            if gen_atom.load(Ordering::Relaxed) != gen
                                || cache_epoch.load(Ordering::SeqCst) != start_epoch
                            {
                                return;
                            }
                            if cache::alias_cover_thumb(src_key.0, src_key.1, key.0, key.1) {
                                saved += 1;
                                copied = true;
                            } else {
                                remove_url_key_if_eq(url, src_key);
                            }
                        }
                    }
                    if !copied {
                        if let Some(bgra) = cover::fetch_and_decode_thumb(url, "") {
                            if gen_atom.load(Ordering::Relaxed) != gen
                                || cache_epoch.load(Ordering::SeqCst) != start_epoch
                            {
                                return;
                            }
                            cache::save_cover_thumb(key.0, key.1, &bgra);
                            register_cached_url(url, key);
                            saved += 1;
                        } else if let Some(h) = uhash {
                            if failed_urls.len() < 2048 {
                                failed_urls.insert(h);
                            }
                        }
                    }
                    done += 1;
                    if saved > 0 && (done % 25 == 0 || done == total) {
                        cache::flush_cover_index();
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
                    if !copied {
                        thread::sleep(std::time::Duration::from_millis(25));
                    }
                }
                if saved > 0 {
                    cache::flush_cover_index();
                }
                if saved > 0 && !posted_finished {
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

struct UrlFlightGuard {
    set: Arc<Mutex<HashSet<u64>>>,
    hash: u64,
}

impl Drop for UrlFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.set.lock() {
            g.remove(&self.hash);
        }
    }
}

fn worker_loop(
    inner: Arc<(Mutex<SchedState>, Condvar)>,
    hwnd_raw: isize,
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
    cache_epoch: Arc<AtomicU64>,
    in_flight_urls: Arc<Mutex<HashSet<u64>>>,
) {
    let mut dirty_count: usize = 0;
    loop {
        let job = {
            let (lock, cv) = &*inner;
            let Ok(mut st) = lock.lock() else {
                if dirty_count > 0 {
                    cache::flush_cover_index();
                }
                return;
            };
            while st.urgent.is_empty() && st.lookahead.is_empty() && !st.stopped {
                if dirty_count > 0 {
                    dirty_count = 0;
                    drop(st);
                    cache::flush_cover_index();
                    st = match lock.lock() {
                        Ok(g) => g,
                        Err(_) => return,
                    };
                    if !st.urgent.is_empty() || !st.lookahead.is_empty() || st.stopped {
                        break;
                    }
                }
                let Ok(next) = cv.wait(st) else {
                    return;
                };
                st = next;
            }
            if st.stopped {
                drop(st);
                if dirty_count > 0 {
                    cache::flush_cover_index();
                }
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
        let is_pl = is_playlist_thumb_key(job.key);
        let bgra = if is_pl {
            let (oid, pid) = unpack_playlist_thumb_key(job.key);
            cache::load_playlist_cover(oid, pid).inspect(|_| {
                if cache_epoch.load(Ordering::SeqCst) == ep {
                    register_cached_url(&job.url, job.key);
                }
            })
        } else {
            cache::load_cover_thumb(job.key.0, job.key.1).inspect(|_| {
                if cache_epoch.load(Ordering::SeqCst) == ep {
                    register_cached_url(&job.url, job.key);
                }
            })
        };
        let bgra = if bgra.is_some() {
            bgra
        } else {
            let mut from_url = None;
            if let Some(src_key) = lookup_url_key(&job.url) {
                if src_key != job.key {
                    if let Some(cached) = cache::load_cover_thumb(src_key.0, src_key.1) {
                        if job.save_to_disk && cache_epoch.load(Ordering::SeqCst) == ep {
                            if cache::alias_cover_thumb(src_key.0, src_key.1, job.key.0, job.key.1)
                            {
                                dirty_count += 1;
                            }
                        }
                        from_url = Some(cached);
                    } else {
                        remove_url_key_if_eq(&job.url, src_key);
                    }
                }
            }
            if from_url.is_some() {
                from_url
            } else {
                // Deduplicate concurrent HTTP downloads of the same album cover across workers.
                let uhash = url_hash(&job.url);
                let mut deferred = false;
                let _url_guard = if let Some(h) = uhash {
                    match in_flight_urls.lock() {
                        Ok(mut g) => {
                            if g.insert(h) {
                                Some(UrlFlightGuard {
                                    set: in_flight_urls.clone(),
                                    hash: h,
                                })
                            } else {
                                deferred = true;
                                None
                            }
                        }
                        Err(_) => None,
                    }
                } else {
                    None
                };
                if deferred {
                    let (lock, _) = &*inner;
                    if let Ok(mut st) = lock.lock() {
                        if !st.stopped && st.queued.insert(job.key) {
                            st.lookahead.push_back(job);
                        }
                    }
                    thread::sleep(std::time::Duration::from_millis(25));
                    continue;
                }
                let fetched = cover::fetch_and_decode_thumb(&job.url, "");
                if let Some(ref bytes) = fetched {
                    if job.save_to_disk && cache_epoch.load(Ordering::SeqCst) == ep {
                        if is_pl {
                            let (oid, pid) = unpack_playlist_thumb_key(job.key);
                            cache::save_playlist_cover(oid, pid, bytes);
                        } else {
                            cache::save_cover_thumb(job.key.0, job.key.1, bytes);
                            dirty_count += 1;
                            register_cached_url(&job.url, job.key);
                        }
                    }
                }
                fetched
            }
        };

        if dirty_count >= 25 {
            dirty_count = 0;
            cache::flush_cover_index();
        }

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

#[cfg(test)]
mod tests {
    use super::canonical_cover_url;

    #[test]
    fn canonical_url_strips_query_and_userapi_shard() {
        let a = "https://sun9-12.userapi.com/impg/abc123/xyz.jpg?size=135x135&quality=95&sign=111";
        let b = "https://sun9-77.userapi.com/impg/abc123/xyz.jpg?size=68x68&sign=222";
        assert_eq!(canonical_cover_url(a), "/impg/abc123/xyz.jpg");
        assert_eq!(canonical_cover_url(a), canonical_cover_url(b));

        let c = "https://cdn.example.com/art/1.jpg?token=foo#frag";
        assert_eq!(canonical_cover_url(c), "https://cdn.example.com/art/1.jpg");

        let d = "https://sun9-1.userapi.com/impg/abc.jpg?crop=0,0,100,100&sign=1";
        assert_eq!(canonical_cover_url(d), d);
    }
}
