//! Ultra-compact binary disk cache for playlists and tracks (`%LOCALAPPDATA%\VkMusicLite\cache\`).
//! - Zero serde overhead: loads 3,200+ tracks in ~1–2 ms.
//! - Tiny footprint: omits expiring `initial_url`.
//! - Atomic writes + safe magic/version header: corrupted or outdated files are simply ignored and rebuilt.

use crate::config::{app_data_dir, atomic_write};
use crate::vk_api::{Playlist, Track};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;

const PLAYLISTS_MAGIC: &[u8; 4] = b"VKP2";
const TRACKS_MAGIC: &[u8; 4] = b"VKT2";
const QUEUE_MAGIC: &[u8; 4] = b"VKQ1";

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

#[inline]
fn cover_thumb_path(owner_id: i64, track_id: i64) -> PathBuf {
    covers_dir_path().join(format!("{owner_id}_{track_id}.raw"))
}

const MAX_DISK_COVERS: usize = 5_000; // ~45 MB max on disk

/// Returns the set of `(owner_id, track_id)` cover thumbnails currently cached on disk
/// with exact valid size using a single `fs::read_dir` scan.
pub fn list_cached_cover_keys() -> HashSet<(i64, i64)> {
    let mut out = HashSet::new();
    let Ok(rd) = fs::read_dir(covers_dir_path()) else {
        return out;
    };
    let want = crate::cover::THUMB_BYTES as u64;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        let Some(stem) = s.strip_suffix(".raw") else {
            continue;
        };
        let Some((oid_s, tid_s)) = stem.split_once('_') else {
            continue;
        };
        let (Ok(oid), Ok(tid)) = (oid_s.parse::<i64>(), tid_s.parse::<i64>()) else {
            continue;
        };
        if entry.metadata().is_ok_and(|m| m.len() == want) {
            out.insert((oid, tid));
        }
    }
    out
}

pub fn load_cover_thumb(owner_id: i64, track_id: i64) -> Option<Box<[u8]>> {
    let p = cover_thumb_path(owner_id, track_id);
    // Open once via handle so size validation + bounded read use a single NTFS lookup (race-safe).
    let file = File::open(&p).ok()?;
    let want = crate::cover::THUMB_BYTES;
    let len = file.metadata().ok()?.len();
    if len != want as u64 {
        drop(file);
        let _ = fs::remove_file(&p);
        return None;
    }
    let mut data = Vec::with_capacity(want);
    file.take((want + 1) as u64).read_to_end(&mut data).ok()?;
    if data.len() != want {
        return None;
    }
    Some(data.into_boxed_slice())
}

pub fn save_cover_thumb(owner_id: i64, track_id: i64, bgra: &[u8]) {
    if bgra.len() != crate::cover::THUMB_BYTES {
        return;
    }
    let _ = atomic_write(&cover_thumb_path(owner_id, track_id), bgra);
}

pub fn delete_cover_thumb(owner_id: i64, track_id: i64) {
    let _ = fs::remove_file(cover_thumb_path(owner_id, track_id));
}

/// Removes outdated cover files from previous resolutions, orphaned `.tmp` files,
/// and trims oldest entries if the disk cache ever exceeds `MAX_DISK_COVERS`.
pub fn clear_legacy_covers() {
    let Ok(rd) = fs::read_dir(covers_dir_path()) else {
        return;
    };
    let want = crate::cover::THUMB_BYTES as u64;
    let mut valid: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        match p.extension().and_then(|e| e.to_str()) {
            Some("raw") => {
                if let Ok(meta) = entry.metadata() {
                    if meta.len() != want {
                        let _ = fs::remove_file(p);
                    } else {
                        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                        valid.push((mtime, p));
                    }
                }
            }
            Some("tmp") => {
                // Only clean orphaned `.tmp` files older than 60s so concurrent `atomic_write()` calls
                // from thumbnail workers are never unlinked before their rename finishes!
                let is_stale = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age > std::time::Duration::from_secs(60));
                if is_stale {
                    let _ = fs::remove_file(p);
                }
            }
            _ => {}
        }
    }
    if valid.len() > MAX_DISK_COVERS {
        valid.sort_unstable_by_key(|(ts, _)| *ts);
        let drop_n = valid.len() - MAX_DISK_COVERS;
        for (_, p) in valid.into_iter().take(drop_n) {
            let _ = fs::remove_file(p);
        }
    }
}

pub fn save_queue(saved: &SavedQueue) {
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
    let _ = atomic_write(&queue_path(), &buf);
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
    let _ = fs::remove_dir_all(cache_dir_path());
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
    let mut buf = Vec::with_capacity(8 + playlists.len() * 48);
    buf.extend_from_slice(PLAYLISTS_MAGIC);
    buf.extend_from_slice(&(playlists.len() as u32).to_le_bytes());
    for pl in playlists {
        buf.extend_from_slice(&pl.id.to_le_bytes());
        buf.extend_from_slice(&pl.owner_id.to_le_bytes());
        buf.push(u8::from(pl.is_mix));
        put_str(&mut buf, &pl.access_hash);
        put_str(&mut buf, &pl.title);
    }
    let _ = atomic_write(&playlists_path(), &buf);
}

pub fn load_playlists() -> Option<Vec<Playlist>> {
    let data = fs::read(playlists_path()).ok()?;
    if data.len() < 8 || &data[0..4] != PLAYLISTS_MAGIC {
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
        out.push(Playlist {
            id,
            owner_id,
            access_hash,
            title,
            is_mix,
        });
    }
    Some(out)
}

pub fn save_tracks(owner_id: i64, playlist_id: i64, tracks: &[Track]) {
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
    let _ = atomic_write(&tracks_path(owner_id, playlist_id), &buf);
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
