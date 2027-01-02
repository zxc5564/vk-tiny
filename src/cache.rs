//! Ultra-compact binary disk cache for playlists and tracks (`%LOCALAPPDATA%\VkMusicLite\cache\`).
//! - Zero serde overhead: loads 3,200+ tracks in ~1–2 ms.
//! - Tiny footprint: omits expiring `initial_url`.
//! - Atomic writes + safe magic/version header: corrupted or outdated files are simply ignored and rebuilt.

use crate::config::{app_data_dir, atomic_write};
use crate::vk_api::{Playlist, Track};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PLAYLISTS_MAGIC: &[u8; 4] = b"VKP3";
const PLAYLISTS_MAGIC_V2: &[u8; 4] = b"VKP2";
const TRACKS_MAGIC: &[u8; 4] = b"VKT2";
const QUEUE_MAGIC: &[u8; 4] = b"VKQ1";
const COVERS_IDX_MAGIC: &[u8; 4] = b"VKC1";
const ORPHAN_GRACE: Duration = Duration::from_secs(300); // 5 min grace for active downloads

pub struct SavedQueue {
    pub playlist_owner_id: i64,
    pub playlist_id: i64,
    pub current_pos: Option<usize>,
    /// `(track_owner_id, track_id, is_manual)`
    pub entries: Vec<(i64, i64, bool)>,
}

fn cache_dir_path() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| app_data_dir().join("cache"))
}

fn queue_path() -> PathBuf {
    cache_dir_path().join("queue.bin")
}

fn playlists_path() -> PathBuf {
    cache_dir_path().join("playlists.bin")
}

fn tracks_path(owner_id: i64, playlist_id: i64) -> PathBuf {
    cache_dir_path().join(format!("pl_{owner_id}_{playlist_id}.bin"))
}

fn covers_dir_path() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| cache_dir_path().join("covers"))
}

fn pl_covers_dir_path() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| cache_dir_path().join("pl_covers"))
}

#[inline]
fn playlist_cover_path(owner_id: i64, playlist_id: i64) -> PathBuf {
    pl_covers_dir_path().join(format!("{owner_id}_{playlist_id}.raw"))
}

/// Persists a `48x48` playlist cover independently of `covers.idx` so track-cover GC never deletes it.
pub fn save_playlist_cover(owner_id: i64, playlist_id: i64, bgra: &[u8]) {
    if bgra.len() != crate::cover::THUMB_BYTES {
        return;
    }
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
        return;
    }
    let path = playlist_cover_path(owner_id, playlist_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = atomic_write(&path, bgra);
}

/// Loads a cached `48x48` playlist cover from disk (returns `None` on missing/corrupt files).
pub fn load_playlist_cover(owner_id: i64, playlist_id: i64) -> Option<Box<[u8]>> {
    let want = crate::cover::THUMB_BYTES;
    let data = fs::read(playlist_cover_path(owner_id, playlist_id)).ok()?;
    (data.len() == want).then(|| data.into_boxed_slice())
}

/// Removes cached playlist covers that no longer exist in the user's playlist list.
pub fn prune_playlist_covers(playlists: &[Playlist]) {
    let Ok(rd) = fs::read_dir(pl_covers_dir_path()) else {
        return;
    };
    let live: HashSet<(i64, i64)> = playlists
        .iter()
        .filter(|p| p.cover_url.as_deref().is_some_and(|u| !u.is_empty()))
        .map(|p| (p.owner_id, p.id))
        .collect();
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if let Some(key) = parse_legacy_filename(s) {
            if !live.contains(&key) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn covers_index_path() -> PathBuf {
    cache_dir_path().join("covers.idx")
}

#[inline]
fn legacy_cover_thumb_path(owner_id: i64, track_id: i64) -> PathBuf {
    covers_dir_path().join(format!("{owner_id}_{track_id}.raw"))
}

#[inline]
fn cover_hash_path(hash: u64) -> PathBuf {
    covers_dir_path().join(format!("h_{hash:016x}.raw"))
}

fn parse_hash_filename(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("h_")?.strip_suffix(".raw")?;
    if hex.len() != 16 {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

fn parse_legacy_filename(name: &str) -> Option<(i64, i64)> {
    let stem = name.strip_suffix(".raw")?;
    if stem.starts_with("h_") {
        return None;
    }
    let (oid_s, tid_s) = stem.split_once('_')?;
    Some((oid_s.parse::<i64>().ok()?, tid_s.parse::<i64>().ok()?))
}

const MAX_DISK_COVERS: usize = 5_000; // 5,000 UNIQUE covers (~45 MB max on disk)

struct CoverIndex {
    /// `(owner_id, track_id) -> content_hash (FNV-1a 64-bit)`
    map: HashMap<(i64, i64), u64>,
    /// `content_hash -> number of track keys referencing it` (O(1) orphan tracking!)
    refs: HashMap<u64, u32>,
    dirty: bool,
    dirty_gen: u64,
    epoch: u64,
}

impl CoverIndex {
    fn from_map(map: HashMap<(i64, i64), u64>, epoch: u64) -> Self {
        let mut refs: HashMap<u64, u32> = HashMap::new();
        for &h in map.values() {
            *refs.entry(h).or_insert(0) += 1;
        }
        Self {
            map,
            refs,
            dirty: false,
            dirty_gen: 0,
            epoch,
        }
    }

    fn reset(&mut self, epoch: u64) {
        self.map.clear();
        self.refs.clear();
        self.dirty = false;
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        self.epoch = epoch;
    }

    fn set_mapping(&mut self, key: (i64, i64), hash: u64) -> Option<u64> {
        let prev = self.map.insert(key, hash);
        if prev == Some(hash) {
            return None;
        }
        *self.refs.entry(hash).or_insert(0) += 1;
        self.dirty = true;
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        if let Some(old) = prev {
            if let Some(cnt) = self.refs.get_mut(&old) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    self.refs.remove(&old);
                    return Some(old);
                }
            }
        }
        None
    }

    fn remove_mapping(&mut self, key: (i64, i64)) -> Option<u64> {
        let old = self.map.remove(&key)?;
        self.dirty = true;
        self.dirty_gen = self.dirty_gen.wrapping_add(1);
        if let Some(cnt) = self.refs.get_mut(&old) {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                self.refs.remove(&old);
                return Some(old);
            }
        }
        None
    }

    fn rebuild_refs(&mut self) {
        self.refs.clear();
        for &h in self.map.values() {
            *self.refs.entry(h).or_insert(0) += 1;
        }
    }
}

static CACHE_EPOCH: AtomicU64 = AtomicU64::new(0);
static MIGRATING: AtomicBool = AtomicBool::new(false);

fn maint_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Lock ordering: ALWAYS `maint_lock` -> `cover_disk_lock` -> `cover_index`.
/// Shared readers write individual cover files; exclusive writers delete orphans, prune, or clear cache.
fn cover_disk_lock() -> &'static RwLock<()> {
    static LOCK: OnceLock<RwLock<()>> = OnceLock::new();
    LOCK.get_or_init(|| RwLock::new(()))
}

/// Waits on background threads until startup cover migration/GC finishes.
pub fn wait_cover_maintenance() {
    let _g = maint_lock().lock();
}

fn load_cover_index_from_disk() -> HashMap<(i64, i64), u64> {
    let mut map = HashMap::new();
    let Ok(data) = fs::read(covers_index_path()) else {
        return map;
    };
    if data.len() < 8 || &data[0..4] != COVERS_IDX_MAGIC {
        return map;
    }
    let mut pos = 4;
    let Some(count) = read_u32(&data, &mut pos).map(|c| c as usize) else {
        return map;
    };
    let max_possible = (data.len().saturating_sub(pos)) / 24;
    if count > 200_000 || count > max_possible {
        return map;
    }
    map.reserve(count);
    for _ in 0..count {
        let Some(oid) = read_i64(&data, &mut pos) else {
            break;
        };
        let Some(tid) = read_i64(&data, &mut pos) else {
            break;
        };
        let Some(hash_s) = data.get(pos..pos + 8) else {
            break;
        };
        pos += 8;
        let Ok(hash_arr) = hash_s.try_into() else {
            break;
        };
        map.insert((oid, tid), u64::from_le_bytes(hash_arr));
    }
    map
}

fn flush_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn cover_index() -> &'static Mutex<CoverIndex> {
    static IDX: OnceLock<Mutex<CoverIndex>> = OnceLock::new();
    IDX.get_or_init(|| {
        let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
        let map = load_cover_index_from_disk();
        Mutex::new(CoverIndex::from_map(map, epoch))
    })
}

fn read_exact_thumb(path: &Path) -> Option<Box<[u8]>> {
    let file = File::open(path).ok()?;
    let want = crate::cover::THUMB_BYTES;
    let len = file.metadata().ok()?.len();
    if len != want as u64 {
        return None;
    }
    let mut data = Vec::with_capacity(want);
    file.take((want + 1) as u64).read_to_end(&mut data).ok()?;
    if data.len() != want {
        return None;
    }
    Some(data.into_boxed_slice())
}

fn write_hash_file_if_missing(hash: u64, bgra: &[u8]) -> bool {
    let want = crate::cover::THUMB_BYTES;
    if bgra.len() != want {
        return false;
    }
    let path = cover_hash_path(hash);
    if fs::metadata(&path).is_ok_and(|m| m.len() == want as u64) {
        return true;
    }
    atomic_write(&path, bgra).is_ok()
}

/// Persists `covers.idx` atomically if modified since the last flush.
/// Serialized by `flush_lock()` so concurrent flushers can never overwrite newer snapshots
/// while still never holding `cover_index()` lock across blocking disk I/O!
pub fn flush_cover_index() {
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return;
    };
    let Ok(_flush) = flush_lock().lock() else {
        return;
    };
    let (buf, snap_gen, epoch) = {
        let Ok(mut idx) = cover_index().lock() else {
            return;
        };
        let cur_epoch = CACHE_EPOCH.load(Ordering::SeqCst);
        if idx.epoch != cur_epoch {
            idx.reset(cur_epoch);
            return;
        }
        if !idx.dirty {
            return;
        }
        let mut buf = Vec::with_capacity(8 + idx.map.len() * 24);
        buf.extend_from_slice(COVERS_IDX_MAGIC);
        buf.extend_from_slice(&(idx.map.len() as u32).to_le_bytes());
        for (&(oid, tid), &hash) in &idx.map {
            buf.extend_from_slice(&oid.to_le_bytes());
            buf.extend_from_slice(&tid.to_le_bytes());
            buf.extend_from_slice(&hash.to_le_bytes());
        }
        (buf, idx.dirty_gen, cur_epoch)
    };
    if atomic_write(&covers_index_path(), &buf).is_ok() {
        if let Ok(mut idx) = cover_index().lock() {
            if idx.epoch == epoch && idx.dirty_gen == snap_gen {
                idx.dirty = false;
            }
        }
    }
}

/// Takes a single-lock snapshot of all indexed `(owner_id, track_id) -> content_hash` entries.
pub fn snapshot_cover_hashes() -> HashMap<(i64, i64), u64> {
    let Ok(idx) = cover_index().lock() else {
        return HashMap::new();
    };
    if idx.epoch != CACHE_EPOCH.load(Ordering::SeqCst) {
        return HashMap::new();
    }
    idx.map.clone()
}

/// Fast in-memory lookup returning the FNV-1a content hash for a cached track cover (0 disk I/O).
pub fn cover_thumb_hash(owner_id: i64, track_id: i64) -> Option<u64> {
    let idx = cover_index().lock().ok()?;
    if idx.epoch != CACHE_EPOCH.load(Ordering::SeqCst) {
        None
    } else {
        idx.map.get(&(owner_id, track_id)).copied()
    }
}

/// Returns `true` if at least one track with a non-empty `cover_url` is missing from `covers.idx`.
/// Single lock acquisition, zero heap allocations!
pub fn has_uncached_tracks(tracks: &[Track]) -> bool {
    let Ok(idx) = cover_index().lock() else {
        return false;
    };
    if idx.epoch != CACHE_EPOCH.load(Ordering::SeqCst) {
        return false;
    }
    tracks.iter().any(|t| {
        t.cover_url.as_deref().is_some_and(|u| !u.is_empty())
            && !idx.map.contains_key(&(t.owner_id, t.id))
    })
}

/// Reads a `48x48` thumbnail directly by its content hash (skips extra index lookup).
pub fn load_cover_thumb_by_hash(hash: u64) -> Option<Box<[u8]>> {
    read_exact_thumb(&cover_hash_path(hash))
}

/// Removes a stale `(owner_id, track_id) -> hash` mapping if the underlying file disappeared.
pub fn prune_stale_cover_key(owner_id: i64, track_id: i64, hash: u64) {
    let cur_epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    if let Ok(mut idx) = cover_index().lock() {
        if idx.epoch == cur_epoch && idx.map.get(&(owner_id, track_id)).copied() == Some(hash) {
            let _ = idx.remove_mapping((owner_id, track_id));
        }
    }
}

/// Brief check whether one-time legacy migration is currently in progress.
pub fn is_cover_migrating() -> bool {
    MIGRATING.load(Ordering::Acquire)
}

pub fn load_cover_thumb(owner_id: i64, track_id: i64) -> Option<Box<[u8]>> {
    if let Some(hash) = cover_thumb_hash(owner_id, track_id) {
        if let Some(data) = load_cover_thumb_by_hash(hash) {
            return Some(data);
        }
        prune_stale_cover_key(owner_id, track_id, hash);
        return None;
    }
    // Brief fallback while the one-time legacy migration runs at first startup.
    if MIGRATING.load(Ordering::Acquire) {
        return read_exact_thumb(&legacy_cover_thumb_path(owner_id, track_id));
    }
    None
}

pub fn save_cover_thumb(owner_id: i64, track_id: i64, bgra: &[u8]) {
    if bgra.len() != crate::cover::THUMB_BYTES {
        return;
    }
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let hash = crate::cover::fnv1a64(bgra);
    let orphan_hash = {
        let Ok(_disk_rd) = cover_disk_lock().read() else {
            return;
        };
        if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
            return;
        }
        if !write_hash_file_if_missing(hash, bgra) {
            return;
        }
        let Ok(mut idx) = cover_index().lock() else {
            return;
        };
        if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
            return;
        }
        if idx.epoch != epoch {
            idx.reset(epoch);
        }
        idx.set_mapping((owner_id, track_id), hash)
    };
    if let Some(old) = orphan_hash {
        if let Ok(_disk_wr) = cover_disk_lock().write() {
            let still_unreferenced = cover_index()
                .lock()
                .is_ok_and(|idx| !idx.refs.contains_key(&old));
            if still_unreferenced {
                let _ = fs::remove_file(cover_hash_path(old));
            }
        }
    }
}

/// Associates `(dst_oid, dst_tid)` with an already-cached cover hash from `(src_oid, src_tid)`.
/// Zero bytes copied on disk!
pub fn alias_cover_thumb(src_oid: i64, src_tid: i64, dst_oid: i64, dst_tid: i64) -> bool {
    let want = crate::cover::THUMB_BYTES as u64;
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return false;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
        return false;
    }
    let hash = {
        let Ok(idx) = cover_index().lock() else {
            return false;
        };
        if idx.epoch != epoch {
            return false;
        }
        let Some(&h) = idx.map.get(&(src_oid, src_tid)) else {
            return false;
        };
        h
    };
    if !fs::metadata(cover_hash_path(hash)).is_ok_and(|m| m.len() == want) {
        prune_stale_cover_key(src_oid, src_tid, hash);
        return false;
    }
    let orphan_hash = {
        let Ok(mut idx) = cover_index().lock() else {
            return false;
        };
        if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
            return false;
        }
        if idx.epoch != epoch {
            idx.reset(epoch);
        }
        idx.set_mapping((dst_oid, dst_tid), hash)
    };
    drop(_disk_rd);
    if let Some(old) = orphan_hash {
        if let Ok(_disk_wr) = cover_disk_lock().write() {
            let still_unreferenced = cover_index()
                .lock()
                .is_ok_and(|idx| !idx.refs.contains_key(&old));
            if still_unreferenced {
                let _ = fs::remove_file(cover_hash_path(old));
            }
        }
    }
    true
}

pub fn delete_cover_thumb(owner_id: i64, track_id: i64) {
    let Ok(_disk_wr) = cover_disk_lock().write() else {
        return;
    };
    let orphan_hash = {
        let Ok(mut idx) = cover_index().lock() else {
            return;
        };
        idx.remove_mapping((owner_id, track_id))
    };
    if let Some(old) = orphan_hash {
        let _ = fs::remove_file(cover_hash_path(old));
    }
    let _ = fs::remove_file(legacy_cover_thumb_path(owner_id, track_id));
}

/// Scans all cached `pl_*.bin` playlists and returns `(owner_id, track_id)` for every live track.
fn collect_live_track_keys() -> HashSet<(i64, i64)> {
    let mut live = HashSet::new();
    let Ok(rd) = fs::read_dir(cache_dir_path()) else {
        return live;
    };
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if !s.starts_with("pl_") || !s.ends_with(".bin") {
            continue;
        }
        if entry.metadata().is_ok_and(|m| m.len() > 64 * 1024 * 1024) {
            continue;
        }
        let Ok(data) = fs::read(entry.path()) else {
            continue;
        };
        if data.len() < 8 || &data[0..4] != TRACKS_MAGIC {
            continue;
        }
        let mut pos = 4;
        let Some(count) = read_u32(&data, &mut pos).map(|c| c as usize) else {
            continue;
        };
        let max_possible = (data.len().saturating_sub(pos)) / 30;
        if count > 50_000 || count > max_possible {
            continue;
        }
        for _ in 0..count {
            let Some(tid) = read_i64(&data, &mut pos) else {
                break;
            };
            let Some(oid) = read_i64(&data, &mut pos) else {
                break;
            };
            // Skip duration (4 bytes)
            if data.get(pos..pos + 4).is_none() {
                break;
            }
            pos += 4;
            // Skip 5 length-prefixed strings (title, artist, full_id, add_hash, cover_url)
            let mut ok = true;
            for _ in 0..5 {
                let Some(len) = read_u16(&data, &mut pos).map(|l| l as usize) else {
                    ok = false;
                    break;
                };
                if data.get(pos..pos + len).is_none() {
                    ok = false;
                    break;
                }
                pos += len;
            }
            if !ok {
                break;
            }
            live.insert((oid, tid));
        }
    }
    live
}

fn prune_covers_inner(epoch: u64, migrate_legacy: bool) {
    let want = crate::cover::THUMB_BYTES as u64;

    // Exclusive disk guard prevents concurrent `save_cover_thumb`/`save_tracks`/`clear_all`
    // from racing with directory enumeration, reconciliation, and orphan removal.
    let Ok(_disk_wr) = cover_disk_lock().write() else {
        return;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
        return;
    }

    // Single `read_dir` pass: clean stale `.tmp`/corrupt `.raw`, collect valid `h_*.raw`,
    // and collect any legacy `{oid}_{tid}.raw` files for one-time migration.
    let mut disk_hashes: Vec<(u64, SystemTime, PathBuf)> = Vec::new();
    let mut disk_hash_set: HashSet<u64> = HashSet::new();
    let mut legacy_files: Vec<((i64, i64), PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(covers_dir_path()) {
        for entry in rd.flatten() {
            if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
                return;
            }
            if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                continue;
            }
            let p = entry.path();
            let fname_os = entry.file_name();
            let Some(fname) = fname_os.to_str() else {
                continue;
            };
            match p.extension().and_then(|e| e.to_str()) {
                Some("tmp") => {
                    let is_stale = fs::symlink_metadata(&p)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(60));
                    if is_stale {
                        let _ = fs::remove_file(p);
                    }
                }
                Some("raw") => {
                    let Ok(meta) = fs::symlink_metadata(&p) else {
                        continue;
                    };
                    if meta.len() != want {
                        let _ = fs::remove_file(p);
                        continue;
                    }
                    if let Some(hash) = parse_hash_filename(fname) {
                        let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
                        disk_hash_set.insert(hash);
                        disk_hashes.push((hash, mtime, p));
                    } else if migrate_legacy {
                        if let Some(key) = parse_legacy_filename(fname) {
                            legacy_files.push((key, p));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    // Short-circuit scanning all `pl_*.bin` when there are no cover files or index on disk.
    let live_keys = if disk_hashes.is_empty() && legacy_files.is_empty() && !covers_index_path().exists() {
        HashSet::new()
    } else {
        collect_live_track_keys()
    };

    // Only set `MIGRATING` when legacy files actually exist (avoids UI-thread legacy probes on normal boots!).
    if !legacy_files.is_empty() {
        MIGRATING.store(true, Ordering::Release);
        for (key, p) in legacy_files {
            if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
                MIGRATING.store(false, Ordering::Release);
                return;
            }
            if !live_keys.is_empty() && !live_keys.contains(&key) {
                let _ = fs::remove_file(p);
                continue;
            }
            if let Some(bgra) = read_exact_thumb(&p) {
                let hash = crate::cover::fnv1a64(&bgra);
                if !write_hash_file_if_missing(hash, &bgra) {
                    continue;
                }
                if disk_hash_set.insert(hash) {
                    disk_hashes.push((hash, SystemTime::now(), cover_hash_path(hash)));
                }
                if let Ok(mut idx) = cover_index().lock() {
                    if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
                        MIGRATING.store(false, Ordering::Release);
                        return;
                    }
                    if idx.epoch != epoch {
                        idx.reset(epoch);
                    }
                    let _ = idx.set_mapping(key, hash);
                }
                let _ = fs::remove_file(p);
            }
        }
        MIGRATING.store(false, Ordering::Release);
    }

    if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
        return;
    }

    // Reconcile index (drop missing files & orphaned tracks deleted from all playlists).
    let live_hashes: HashSet<u64> = {
        let Ok(mut idx) = cover_index().lock() else {
            return;
        };
        if CACHE_EPOCH.load(Ordering::SeqCst) != epoch {
            return;
        }
        if idx.epoch != epoch {
            idx.reset(epoch);
        }
        let before = idx.map.len();
        idx.map.retain(|k, h| {
            disk_hash_set.contains(h) && (live_keys.is_empty() || live_keys.contains(k))
        });
        if idx.map.len() != before {
            idx.dirty = true;
            idx.dirty_gen = idx.dirty_gen.wrapping_add(1);
            idx.rebuild_refs();
        }
        idx.refs.keys().copied().collect()
    };

    // Separate live covers from recent unreferenced orphans so eviction always drops orphans first.
    let mut kept_live: Vec<(u64, SystemTime, PathBuf)> = Vec::with_capacity(disk_hashes.len());
    let mut kept_orphans: Vec<(u64, SystemTime, PathBuf)> = Vec::new();
    for (hash, mtime, path) in disk_hashes {
        if live_hashes.contains(&hash) {
            kept_live.push((hash, mtime, path));
        } else {
            // Treat clock-skew errors (`Err`) as recent so brand-new files are not deleted.
            let is_recent = mtime.elapsed().map_or(true, |age| age < ORPHAN_GRACE);
            if is_recent {
                kept_orphans.push((hash, mtime, path));
            } else {
                let _ = fs::remove_file(path);
            }
        }
    }

    // Enforce hard cap on unique covers on disk (evict unreferenced orphans before live covers).
    let total_kept = kept_live.len() + kept_orphans.len();
    if total_kept > MAX_DISK_COVERS {
        let mut drop_n = total_kept - MAX_DISK_COVERS;
        kept_orphans.sort_unstable_by_key(|(_, ts, _)| *ts);
        let orphan_drop = drop_n.min(kept_orphans.len());
        for (_, _, p) in kept_orphans.into_iter().take(orphan_drop) {
            let _ = fs::remove_file(p);
        }
        drop_n -= orphan_drop;
        if drop_n > 0 {
            kept_live.sort_unstable_by_key(|(_, ts, _)| *ts);
            let mut dropped: HashSet<u64> = HashSet::with_capacity(drop_n);
            for (h, _, p) in kept_live.into_iter().take(drop_n) {
                let _ = fs::remove_file(p);
                dropped.insert(h);
            }
            if let Ok(mut idx) = cover_index().lock() {
                if idx.epoch == epoch {
                    let before = idx.map.len();
                    idx.map.retain(|_, h| !dropped.contains(h));
                    if idx.map.len() != before {
                        idx.dirty = true;
                        idx.dirty_gen = idx.dirty_gen.wrapping_add(1);
                        idx.rebuild_refs();
                    }
                }
            }
        }
    }

    // Flush index while still holding exclusive disk lock (no `cover_index()` lock held during write!).
    let flush_snap = cover_index().lock().ok().and_then(|idx| {
        if idx.epoch != epoch || !idx.dirty {
            return None;
        }
        let mut buf = Vec::with_capacity(8 + idx.map.len() * 24);
        buf.extend_from_slice(COVERS_IDX_MAGIC);
        buf.extend_from_slice(&(idx.map.len() as u32).to_le_bytes());
        for (&(oid, tid), &hash) in &idx.map {
            buf.extend_from_slice(&oid.to_le_bytes());
            buf.extend_from_slice(&tid.to_le_bytes());
            buf.extend_from_slice(&hash.to_le_bytes());
        }
        Some((buf, idx.dirty_gen))
    });
    if let Some((buf, snap_gen)) = flush_snap {
        if atomic_write(&covers_index_path(), &buf).is_ok() {
            if let Ok(mut idx) = cover_index().lock() {
                if idx.epoch == epoch && idx.dirty_gen == snap_gen {
                    idx.dirty = false;
                }
            }
        }
    }
}

/// Migrates legacy per-track `.raw` files into deduplicated hash files, removes corrupt/stale `.tmp`
/// files, prunes covers of deleted tracks, and enforces `MAX_DISK_COVERS`.
pub fn clear_legacy_covers() {
    let Ok(_guard) = maint_lock().lock() else {
        return;
    };
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    prune_covers_inner(epoch, true);
}

/// Removes unreferenced cover files after playlists sync/change.
pub fn prune_unused_covers() {
    let Ok(_guard) = maint_lock().try_lock() else {
        return;
    };
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    prune_covers_inner(epoch, false);
}

pub fn save_queue(saved: &SavedQueue) {
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let mut buf = Vec::with_capacity(28 + saved.entries.len() * 17);
    buf.extend_from_slice(QUEUE_MAGIC);
    buf.extend_from_slice(&saved.playlist_owner_id.to_le_bytes());
    buf.extend_from_slice(&saved.playlist_id.to_le_bytes());
    let cur = saved.current_pos.map_or(u32::MAX, |p| p as u32);
    buf.extend_from_slice(&cur.to_le_bytes());
    buf.extend_from_slice(&(saved.entries.len() as u32).to_le_bytes());
    for &(oid, tid, manual) in &saved.entries {
        buf.extend_from_slice(&oid.to_le_bytes());
        buf.extend_from_slice(&tid.to_le_bytes());
        buf.push(u8::from(manual));
    }
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) == epoch {
        let _ = atomic_write(&queue_path(), &buf);
    }
}

pub fn load_queue() -> Option<SavedQueue> {
    let data = fs::read(queue_path()).ok()?;
    if data.len() < 28 || &data[0..4] != QUEUE_MAGIC {
        return None;
    }
    let mut pos = 4;
    let playlist_owner_id = read_i64(&data, &mut pos)?;
    let playlist_id = read_i64(&data, &mut pos)?;
    let cur_raw = read_u32(&data, &mut pos)?;
    let count = read_u32(&data, &mut pos)? as usize;
    let max_possible = (data.len().saturating_sub(pos)) / 17;
    if count > 50_000 || count > max_possible {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let oid = read_i64(&data, &mut pos)?;
        let tid = read_i64(&data, &mut pos)?;
        let manual = *data.get(pos)? != 0;
        pos += 1;
        entries.push((oid, tid, manual));
    }
    let current_pos = (cur_raw != u32::MAX && (cur_raw as usize) < entries.len())
        .then_some(cur_raw as usize);
    Some(SavedQueue {
        playlist_owner_id,
        playlist_id,
        current_pos,
        entries,
    })
}

pub fn clear_all() {
    let new_epoch = CACHE_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    let Ok(_maint) = maint_lock().lock() else {
        return;
    };
    let _disk_wr = cover_disk_lock().write();
    if let Ok(mut idx) = cover_index().lock() {
        idx.reset(new_epoch);
    }
    let dir = cache_dir_path();
    for attempt in 0..3 {
        match fs::remove_dir_all(dir) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => {}
        }
    }
}

#[inline]
fn put_str(buf: &mut Vec<u8>, s: &str) {
    let mut len = s.len().min(u16::MAX as usize);
    // Never slice mid-UTF-8 character!
    while len > 0 && !s.is_char_boundary(len) {
        len -= 1;
    }
    buf.extend_from_slice(&(len as u16).to_le_bytes());
    buf.extend_from_slice(&s.as_bytes()[..len]);
}

#[inline]
fn put_opt_str(buf: &mut Vec<u8>, s: Option<&str>) {
    put_str(buf, s.unwrap_or(""));
}

#[inline]
fn read_u16(data: &[u8], pos: &mut usize) -> Option<u16> {
    let s = data.get(*pos..*pos + 2)?;
    *pos += 2;
    Some(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn read_u32(data: &[u8], pos: &mut usize) -> Option<u32> {
    let s = data.get(*pos..*pos + 4)?;
    *pos += 4;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn read_i64(data: &[u8], pos: &mut usize) -> Option<i64> {
    let s = data.get(*pos..*pos + 8)?;
    *pos += 8;
    Some(i64::from_le_bytes(s.try_into().ok()?))
}

#[inline]
fn read_str(data: &[u8], pos: &mut usize) -> Option<Box<str>> {
    let len = read_u16(data, pos)? as usize;
    let s = data.get(*pos..*pos + len)?;
    *pos += len;
    Some(std::str::from_utf8(s).ok()?.into())
}

#[inline]
fn read_opt_str(data: &[u8], pos: &mut usize) -> Option<Option<Box<str>>> {
    let s = read_str(data, pos)?;
    Some((!s.is_empty()).then_some(s))
}

pub fn save_playlists(playlists: &[Playlist]) {
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let mut buf = Vec::with_capacity(8 + playlists.len() * 48);
    buf.extend_from_slice(PLAYLISTS_MAGIC);
    buf.extend_from_slice(&(playlists.len() as u32).to_le_bytes());
    for pl in playlists {
        buf.extend_from_slice(&pl.id.to_le_bytes());
        buf.extend_from_slice(&pl.owner_id.to_le_bytes());
        buf.push(u8::from(pl.is_mix));
        put_str(&mut buf, &pl.access_hash);
        put_str(&mut buf, &pl.title);
        put_opt_str(&mut buf, pl.cover_url.as_deref());
    }
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) == epoch {
        let _ = atomic_write(&playlists_path(), &buf);
    }
}

pub fn load_playlists() -> Option<Vec<Playlist>> {
    let data = fs::read(playlists_path()).ok()?;
    let v3 = data.len() >= 8 && &data[0..4] == PLAYLISTS_MAGIC;
    if !v3 && (data.len() < 8 || &data[0..4] != PLAYLISTS_MAGIC_V2) {
        return None;
    }
    let mut pos = 4;
    let count = read_u32(&data, &mut pos)? as usize;
    let max_possible = (data.len().saturating_sub(pos)) / 21;
    if count == 0 || count > 2000 || count > max_possible {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_i64(&data, &mut pos)?;
        let owner_id = read_i64(&data, &mut pos)?;
        let is_mix = *data.get(pos)? != 0;
        pos += 1;
        let access_hash = read_str(&data, &mut pos)?;
        let title = read_str(&data, &mut pos)?;
        let cover_url = if v3 {
            read_opt_str(&data, &mut pos)?
        } else {
            None
        };
        out.push(Playlist {
            id,
            owner_id,
            access_hash,
            title,
            is_mix,
            cover_url,
        });
    }
    Some(out)
}

pub fn save_tracks(owner_id: i64, playlist_id: i64, tracks: &[Track]) {
    let epoch = CACHE_EPOCH.load(Ordering::SeqCst);
    let mut buf = Vec::with_capacity(8 + tracks.len() * 192);
    buf.extend_from_slice(TRACKS_MAGIC);
    buf.extend_from_slice(&(tracks.len() as u32).to_le_bytes());
    for t in tracks {
        buf.extend_from_slice(&t.id.to_le_bytes());
        buf.extend_from_slice(&t.owner_id.to_le_bytes());
        buf.extend_from_slice(&t.duration.to_le_bytes());
        put_str(&mut buf, &t.title);
        put_str(&mut buf, &t.artist);
        put_str(&mut buf, &t.full_id);
        put_opt_str(&mut buf, t.add_hash.as_deref());
        put_opt_str(&mut buf, t.cover_url.as_deref());
    }
    let Ok(_disk_rd) = cover_disk_lock().read() else {
        return;
    };
    if CACHE_EPOCH.load(Ordering::SeqCst) == epoch {
        let _ = atomic_write(&tracks_path(owner_id, playlist_id), &buf);
    }
}

pub fn load_tracks(owner_id: i64, playlist_id: i64) -> Option<Vec<Track>> {
    let data = fs::read(tracks_path(owner_id, playlist_id)).ok()?;
    if data.len() < 8 || &data[0..4] != TRACKS_MAGIC {
        return None;
    }
    let mut pos = 4;
    let count = read_u32(&data, &mut pos)? as usize;
    // Each track takes at least 30 bytes (8+8+4 + 5*2 length prefixes)
    let max_possible = (data.len().saturating_sub(pos)) / 30;
    if count > 50_000 || count > max_possible {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let id = read_i64(&data, &mut pos)?;
        let owner_id = read_i64(&data, &mut pos)?;
        let duration = read_u32(&data, &mut pos)?;
        let title = read_str(&data, &mut pos)?;
        let artist = read_str(&data, &mut pos)?;
        let full_id = read_str(&data, &mut pos)?;
        let add_hash = read_opt_str(&data, &mut pos)?;
        let cover_url = read_opt_str(&data, &mut pos)?;
        out.push(Track {
            id,
            owner_id,
            duration,
            title,
            artist,
            full_id,
            add_hash,
            cover_url,
            initial_url: None,
        });
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cover_filenames() {
        assert_eq!(parse_hash_filename("h_0123456789abcdef.raw"), Some(0x0123_4567_89ab_cdef));
        assert_eq!(parse_hash_filename("123_456.raw"), None);
        assert_eq!(parse_hash_filename("h_short.raw"), None);
        assert_eq!(parse_legacy_filename("123_456.raw"), Some((123, 456)));
        assert_eq!(parse_legacy_filename("-123_456.raw"), Some((-123, 456)));
        assert_eq!(parse_legacy_filename("h_0123456789abcdef.raw"), None);
    }

    #[test]
    fn roundtrips_tracks_binary_format() {
        let orig = vec![Track {
            id: 111,
            owner_id: 222,
            duration: 185,
            title: "Название трека".into(),
            artist: "Исполнитель".into(),
            full_id: "222_111_act_url".into(),
            add_hash: Some("addhash123".into()),
            cover_url: Some("https://cdn.example/c.jpg".into()),
            initial_url: Some("https://expired.example/x".into()),
        }];

        let mut buf = Vec::new();
        buf.extend_from_slice(TRACKS_MAGIC);
        buf.extend_from_slice(&(orig.len() as u32).to_le_bytes());
        for t in &orig {
            buf.extend_from_slice(&t.id.to_le_bytes());
            buf.extend_from_slice(&t.owner_id.to_le_bytes());
            buf.extend_from_slice(&t.duration.to_le_bytes());
            put_str(&mut buf, &t.title);
            put_str(&mut buf, &t.artist);
            put_str(&mut buf, &t.full_id);
            put_opt_str(&mut buf, t.add_hash.as_deref());
            put_opt_str(&mut buf, t.cover_url.as_deref());
        }

        let mut pos = 4;
        assert_eq!(read_u32(&buf, &mut pos).unwrap(), 1);
        assert_eq!(read_i64(&buf, &mut pos).unwrap(), 111);
        assert_eq!(read_i64(&buf, &mut pos).unwrap(), 222);
        assert_eq!(read_u32(&buf, &mut pos).unwrap(), 185);
        assert_eq!(read_str(&buf, &mut pos).unwrap().as_ref(), "Название трека");
        assert_eq!(read_str(&buf, &mut pos).unwrap().as_ref(), "Исполнитель");
        assert_eq!(read_str(&buf, &mut pos).unwrap().as_ref(), "222_111_act_url");
        assert_eq!(read_opt_str(&buf, &mut pos).unwrap().as_deref(), Some("addhash123"));
        assert_eq!(
            read_opt_str(&buf, &mut pos).unwrap().as_deref(),
            Some("https://cdn.example/c.jpg")
        );
    }
}
