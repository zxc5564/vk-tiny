//! Native GTK4 (Wayland + X11) frontend for VK Tiny on Linux.
//! Reuses 100% of the pure-Rust backend (`vk_api`, `audio`, `hls`, `cache`, `queue`,
//! `config`, `cover`, `discord_rpc`, `listenbrainz`, `vk_qr`, `i18n`).

mod dialogs;
mod mpris;
mod style;

use crate::audio::{AudioEngine, PlayerEvent};
use crate::cache;
use crate::config::{self, AppConfig, SessionData};
use crate::cover;
use crate::discord_rpc::DiscordRpc;
use crate::i18n;
use crate::listenbrainz::{self, ListenBrainzClient};
use crate::queue::{PlayQueue, QueueItemKind};
use crate::vk_api::{self, Playlist, SyncResult, Track, VkClient};
use dialogs::LbAction;
use gtk4::gdk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    Align, Application, ApplicationWindow, Box as GtkBox, Button, Entry, GestureClick, Label,
    ListItem, ListView, Orientation, Paned, Picture, Popover, Scale, ScrolledWindow, Separator,
    SignalListItemFactory, SingleSelection, StringList, StringObject,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

enum UiMsg {
    PlaylistsLoaded(Result<Vec<Playlist>, String>, i64),
    TracksLoaded {
        gen: u64,
        owner_id: i64,
        playlist_id: i64,
        res: Result<Vec<Track>, String>,
    },
    TracksSynced {
        gen: u64,
        owner_id: i64,
        playlist_id: i64,
        res: Result<SyncResult, String>,
    },
    UrlResolved {
        url: Result<String, String>,
        cookie_header: String,
        user_agent: String,
        duration_sec: u32,
        request_id: u64,
        track_key: (i64, i64),
        title: String,
    },
    VkSearchDone {
        gen: u64,
        res: Result<Vec<Track>, String>,
    },
    CoverLoaded {
        key: (i64, i64),
        bgra: Option<Box<[u8]>>,
        for_player: bool,
        epoch: u64,
    },
    LibraryActionDone {
        added: bool,
        orig_key: (i64, i64),
        new_key: Option<(i64, i64)>,
        res: Result<(), String>,
    },
    ExportDone {
        title: String,
        res: Result<(), String>,
    },
    UpdateChecked(Result<Option<(String, String)>, String>, bool),
    ListenBrainzStatus(Result<&'static str, String>),
    Player(PlayerEvent),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarRow {
    PlaylistsHeader,
    ForYouHeader,
    Playlist(usize),
}

#[allow(dead_code)]
struct Widgets {
    win: ApplicationWindow,
    top_bar: GtkBox,
    btn_shuffle_all: Button,
    btn_refresh: Button,
    lbl_search: Label,
    edit_search: Entry,
    btn_settings: Button,
    paned_main: Paned,
    paned_mid: Paned,
    pl_model: StringList,
    tr_hdr: Label,
    tr_model: StringList,
    vk_box: GtkBox,
    vk_hdr: Label,
    vk_model: StringList,
    q_hdr: Label,
    edit_q_search: Entry,
    q_model: StringList,
    player_cover: Picture,
    lbl_now_title: Label,
    lbl_status: Label,
    lbl_time: Label,
    seek_scale: Scale,
    btn_prev: Button,
    btn_play: Button,
    btn_next: Button,
    btn_shuffle: Button,
    btn_repeat: Button,
    btn_lib: Button,
    vol_scale: Scale,
}

struct LinuxApp {
    w: Widgets,
    cfg: AppConfig,
    session: Option<SessionData>,
    vk_client: Option<Arc<VkClient>>,
    audio: Option<AudioEngine>,
    playlists: Vec<Playlist>,
    sidebar_rows: Vec<SidebarRow>,
    active_playlist_idx: usize,
    playlist_load_gen: u64,
    last_playlist_sync: HashMap<(i64, i64), Instant>,
    user_library_ids: HashSet<(i64, i64)>,
    all_tracks: Arc<[Track]>,
    filtered_indices: Vec<usize>,
    filtered_cover_rows: HashMap<(i64, i64), Vec<usize>>,
    vk_search_tracks: Vec<Track>,
    vk_search_gen: u64,
    vk_search_debounce_ticks: u8,
    vk_search_pending_query: String,
    current_external_track: Option<Track>,
    queue: PlayQueue,
    queue_filter_rows: Option<Vec<usize>>,
    current_generation: u64,
    audio_track_key: Option<(i64, i64)>,
    play_request_id: u64,
    active_req_atomic: Arc<AtomicU64>,
    prefetched_for_gen: u64,
    retried_current_track: bool,
    consecutive_errors: u32,
    session_restored: bool,
    pending_resume_ms: Option<u64>,
    status_override: Option<String>,
    status_clear_ticks: u8,
    last_time_text: String,
    seek_dragging: bool,
    discord: DiscordRpc,
    last_discord_key: (i64, i64, bool),
    last_broadcast_key: (i64, i64, bool),
    listenbrainz: ListenBrainzClient,
    lb_has_token: bool,
    last_lb_now_key: (i64, i64, u64),
    lb_play_gen: u64,
    lb_played_ms: u64,
    lb_last_tick: Option<Instant>,
    lb_scrobbled_gen: u64,
    stats_started_gen: u64,
    stats_reported_gen: u64,
    cover_cache: HashMap<(i64, i64), gdk::MemoryTexture>,
    cover_inflight: HashSet<(i64, i64)>,
    cover_missing: HashSet<(i64, i64)>,
    cover_pending: VecDeque<((i64, i64), String)>,
    cover_pending_set: HashSet<(i64, i64)>,
    cache_epoch: Arc<AtomicU64>,
    self_weak: Weak<RefCell<LinuxApp>>,
    dirty_pl_model: bool,
    dirty_tr_model: bool,
    dirty_vk_model: bool,
    dirty_q_model: bool,
    dirty_tr_rows: HashSet<usize>,
    dirty_q_rows: HashSet<usize>,
    dirty_flush_scheduled: bool,
    is_mini: bool,
    saved_size: (i32, i32),
    mpris: Option<mpris::MprisController>,
    ui_queue: Arc<Mutex<VecDeque<UiMsg>>>,
}

fn push_msg(q: &Arc<Mutex<VecDeque<UiMsg>>>, msg: UiMsg) {
    if let Ok(mut g) = q.lock() {
        g.push_back(msg);
    }
}

fn make_texture_from_bgra(bgra: Box<[u8]>, px: i32) -> Option<gdk::MemoryTexture> {
    let need = (px as usize).checked_mul(px as usize)?.checked_mul(4)?;
    if bgra.len() != need {
        return None;
    }
    let bytes = glib::Bytes::from_owned(bgra.into_vec());
    Some(gdk::MemoryTexture::new(
        px,
        px,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &bytes,
        (px * 4) as usize,
    ))
}

fn replace_model_indices(model: &StringList, len: usize) {
    let owned: Vec<String> = (0..len).map(|i| i.to_string()).collect();
    let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
    model.splice(0, model.n_items(), &refs);
}

fn flush_pending_models(st: &Rc<RefCell<LinuxApp>>) {
    let (
        pl_model,
        pl_len,
        tr_model,
        tr_len,
        tr_rows,
        vk_model,
        vk_len,
        q_model,
        q_len,
        q_rows,
    ) = {
        let Ok(mut b) = st.try_borrow_mut() else {
            let st2 = st.clone();
            glib::idle_add_local_once(move || flush_pending_models(&st2));
            return;
        };
        b.dirty_flush_scheduled = false;
        let pl = if b.dirty_pl_model {
            b.dirty_pl_model = false;
            Some((b.w.pl_model.clone(), b.sidebar_rows.len()))
        } else {
            None
        };
        let (tr, tr_rows) = if b.dirty_tr_model {
            b.dirty_tr_model = false;
            b.dirty_tr_rows.clear();
            (
                Some((b.w.tr_model.clone(), b.filtered_indices.len())),
                Vec::new(),
            )
        } else {
            let rows: Vec<usize> = b.dirty_tr_rows.drain().collect();
            ((!rows.is_empty()).then(|| (b.w.tr_model.clone(), 0)), rows)
        };
        let vk = if b.dirty_vk_model {
            b.dirty_vk_model = false;
            Some((b.w.vk_model.clone(), b.vk_search_tracks.len()))
        } else {
            None
        };
        let q_total = b
            .queue_filter_rows
            .as_ref()
            .map_or_else(|| b.queue.display_len(), Vec::len);
        let (q, q_rows) = if b.dirty_q_model {
            b.dirty_q_model = false;
            b.dirty_q_rows.clear();
            (Some((b.w.q_model.clone(), q_total)), Vec::new())
        } else {
            let rows: Vec<usize> = b.dirty_q_rows.drain().collect();
            ((!rows.is_empty()).then(|| (b.w.q_model.clone(), 0)), rows)
        };
        (
            pl.as_ref().map(|x| x.0.clone()),
            pl.map_or(0, |x| x.1),
            tr.as_ref().map(|x| x.0.clone()),
            tr.map_or(0, |x| x.1),
            tr_rows,
            vk.as_ref().map(|x| x.0.clone()),
            vk.map_or(0, |x| x.1),
            q.as_ref().map(|x| x.0.clone()),
            q.map_or(0, |x| x.1),
            q_rows,
        )
    };

    // All borrows are dropped before any `StringList::splice` emits `items-changed`.
    if let Some(m) = pl_model {
        replace_model_indices(&m, pl_len);
    }
    if let Some(m) = tr_model {
        if tr_rows.is_empty() {
            replace_model_indices(&m, tr_len);
        } else {
            let n = m.n_items();
            for vrow in tr_rows {
                if let Ok(pos) = u32::try_from(vrow) {
                    if pos < n {
                        let s = vrow.to_string();
                        m.splice(pos, 1, &[s.as_str()]);
                    }
                }
            }
        }
    }
    if let Some(m) = vk_model {
        replace_model_indices(&m, vk_len);
    }
    if let Some(m) = q_model {
        if q_rows.is_empty() {
            replace_model_indices(&m, q_len);
        } else {
            let n = m.n_items();
            for vrow in q_rows {
                if let Ok(pos) = u32::try_from(vrow) {
                    if pos < n {
                        let s = vrow.to_string();
                        m.splice(pos, 1, &[s.as_str()]);
                    }
                }
            }
        }
    }
}

impl LinuxApp {
    fn schedule_model_flush(&mut self) {
        if self.dirty_flush_scheduled {
            return;
        }
        let Some(st) = self.self_weak.upgrade() else {
            return;
        };
        self.dirty_flush_scheduled = true;
        glib::idle_add_local_once(move || flush_pending_models(&st));
    }

    fn format_err(&self, e: String) -> String {
        if e == vk_api::AUTH_EXPIRED_ERR {
            i18n::tr(self.cfg.english).session_expired.to_string()
        } else {
            e
        }
    }
    fn active_track(&self) -> Option<&Track> {
        if let Some(ref ext) = self.current_external_track {
            return Some(ext);
        }
        let idx = self.queue.current()?;
        self.all_tracks.get(idx)
    }

    fn is_playing(&self) -> bool {
        self.audio.as_ref().is_some_and(|a| {
            a.state.is_playing.load(Ordering::Relaxed)
                && !a.state.is_paused.load(Ordering::Relaxed)
        })
    }

    fn show_toast(&mut self, msg: String) {
        self.status_override = Some(msg);
        self.status_clear_ticks = 16;
        self.refresh_status();
    }

    fn refresh_status(&self) {
        if let Some(ref msg) = self.status_override {
            self.w.lbl_status.set_text(msg);
            return;
        }
        let s = i18n::tr(self.cfg.english);
        let text = if let Some(t) = self.active_track() {
            t.artist.to_string()
        } else {
            s.ready_hint.to_string()
        };
        self.w.lbl_status.set_text(&text);
    }

    fn refresh_play_button(&self) {
        self.w.btn_play.set_label(if self.is_playing() { "⏸" } else { "▶" });
    }

    fn refresh_lib_button(&self) {
        let in_lib = self
            .active_track()
            .is_some_and(|t| self.user_library_ids.contains(&(t.owner_id, t.id)));
        self.w.btn_lib.set_label(if in_lib { "🗑" } else { "+" });
    }

    fn refresh_queue_header(&self) {
        let s = i18n::tr(self.cfg.english);
        let total = self.queue.display_len();
        self.w.q_hdr.set_text(&format!("{} ({total})", s.queue_hdr));
    }

    fn rebuild_sidebar(&mut self) {
        let mut rows = Vec::new();
        let mut has_pl_hdr = false;
        let mut has_mix_hdr = false;
        for (i, p) in self.playlists.iter().enumerate() {
            if p.id == -1 {
                rows.push(SidebarRow::Playlist(i));
            } else if p.is_mix {
                if !has_mix_hdr {
                    has_mix_hdr = true;
                    rows.push(SidebarRow::ForYouHeader);
                }
                rows.push(SidebarRow::Playlist(i));
            } else {
                if !has_pl_hdr {
                    has_pl_hdr = true;
                    rows.push(SidebarRow::PlaylistsHeader);
                }
                rows.push(SidebarRow::Playlist(i));
            }
        }
        self.sidebar_rows = rows;
        self.dirty_pl_model = true;
        self.schedule_model_flush();
    }

    fn rebuild_filter(&mut self) {
        let q = self.w.edit_search.text().trim().to_lowercase();
        if q.is_empty() {
            self.vk_search_debounce_ticks = 0;
            self.vk_search_pending_query.clear();
            self.vk_search_gen = self.vk_search_gen.wrapping_add(1);
            self.filtered_indices = (0..self.all_tracks.len()).collect();
            self.w.vk_box.set_visible(false);
            self.vk_search_tracks.clear();
            self.dirty_vk_model = true;
        } else {
            self.filtered_indices = self
                .all_tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    t.artist.to_lowercase().contains(&q) || t.title.to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect();
            self.w.vk_box.set_visible(true);
        }
        self.filtered_cover_rows.clear();
        for (vrow, &tidx) in self.filtered_indices.iter().enumerate() {
            if let Some(t) = self.all_tracks.get(tidx) {
                if t.cover_url.as_deref().is_some_and(|u| !u.is_empty()) {
                    self.filtered_cover_rows
                        .entry((t.owner_id, t.id))
                        .or_default()
                        .push(vrow);
                }
            }
        }
        self.dirty_tr_model = true;
        self.schedule_model_flush();
    }

    fn rebuild_queue_filter(&mut self) {
        let q = self.w.edit_q_search.text().trim().to_lowercase();
        let total = self.queue.display_len();
        if q.is_empty() {
            self.queue_filter_rows = None;
        } else {
            let mut rows = Vec::new();
            for row in 0..total {
                if let Some((tidx, _)) = self.queue.display_item_at(row) {
                    if let Some(t) = self.all_tracks.get(tidx) {
                        if t.artist.to_lowercase().contains(&q)
                            || t.title.to_lowercase().contains(&q)
                        {
                            rows.push(row);
                        }
                    }
                }
            }
            self.queue_filter_rows = Some(rows);
        }
        self.dirty_q_model = true;
        self.schedule_model_flush();
        self.refresh_queue_header();
    }

    fn drain_pending_covers(&mut self) {
        if !self.cfg.two_line_lists || !self.cfg.show_list_covers {
            self.cover_pending.clear();
            self.cover_pending_set.clear();
            return;
        }
        while self.cover_inflight.len() < 6 {
            let Some((key, url)) = self.cover_pending.pop_front() else {
                break;
            };
            self.cover_pending_set.remove(&key);
            if self.cover_cache.contains_key(&key)
                || self.cover_inflight.contains(&key)
                || self.cover_missing.contains(&key)
            {
                continue;
            }
            self.request_cover(key, Some(&url), false);
        }
    }

    fn request_cover(&mut self, key: (i64, i64), url: Option<&str>, for_player: bool) {
        if !for_player && (!self.cfg.two_line_lists || !self.cfg.show_list_covers) {
            return;
        }
        if self.cover_cache.contains_key(&key) {
            if for_player {
                if let Some(tex) = self.cover_cache.get(&key) {
                    self.w.player_cover.set_paintable(Some(tex));
                }
            }
            return;
        }
        if self.cover_inflight.contains(&key) || self.cover_missing.contains(&key) {
            return;
        }
        let Some(url_str) = url.filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        else {
            return;
        };
        if !for_player && self.cover_inflight.len() >= 6 {
            if self.cover_pending_set.insert(key) {
                if self.cover_pending.len() >= 128 {
                    if let Some((old_key, _)) = self.cover_pending.pop_front() {
                        self.cover_pending_set.remove(&old_key);
                    }
                }
                self.cover_pending.push_back((key, url_str.to_string()));
            }
            return;
        }
        self.cover_inflight.insert(key);
        let url_owned = url_str.to_string();
        let ua = self
            .vk_client
            .as_ref()
            .map(|c| c.user_agent().to_string())
            .unwrap_or_default();
        let q = self.ui_queue.clone();
        let cache_epoch = self.cache_epoch.clone();
        let start_epoch = cache_epoch.load(Ordering::SeqCst);
        thread::spawn(move || {
            let encoded = cache::load_cover_encoded(key.0, key.1).or_else(|| {
                let raw = cover::fetch_cover_bytes_raw(&url_owned, &ua)?;
                if cache_epoch.load(Ordering::SeqCst) == start_epoch {
                    cache::save_cover_encoded(key.0, key.1, &raw);
                }
                Some(raw)
            });
            let px = if for_player {
                cover::PLAYER_PX
            } else {
                cover::LIST_PX
            };
            let bgra = encoded.and_then(|raw| {
                cover::decode_cover_to_bgra(&raw, px, cover::corner_radius_for_px(px))
            });
            push_msg(
                &q,
                UiMsg::CoverLoaded {
                    key,
                    bgra,
                    for_player,
                    epoch: start_epoch,
                },
            );
        });
    }

    fn apply_language(&mut self) {
        let s = i18n::tr(self.cfg.english);
        self.w.btn_shuffle_all.set_label(s.shuffle_all);
        self.w.lbl_search.set_text(s.search_label);
        self.w.edit_q_search.set_placeholder_text(Some(s.queue_cue));
        self.w.tr_hdr.set_text(&if self.cfg.two_line_lists {
            s.col_title_artist.to_string()
        } else {
            format!("  #   {} / {}   {}", s.col_artist, s.col_title, s.col_time)
        });
        self.w.vk_hdr.set_text(s.vk_search_hdr);
        self.refresh_queue_header();
        if self.active_track().is_none() {
            self.w.lbl_now_title.set_text(s.nothing_playing);
        }
        self.refresh_status();
    }

    fn set_session_and_reload(&mut self, sess: SessionData) {
        let _ = config::save_session(&sess);
        let client = Arc::new(VkClient::new(&sess));
        self.session = Some(sess);
        self.vk_client = Some(client.clone());
        self.load_playlists_async(client);
    }

    fn load_playlists_async(&mut self, client: Arc<VkClient>) {
        let q = self.ui_queue.clone();
        thread::spawn(move || {
            let res = client.load_playlists();
            let uid = client.user_id();
            push_msg(&q, UiMsg::PlaylistsLoaded(res, uid));
        });
    }

    fn select_playlist(&mut self, pl_idx: usize, force_refresh: bool) {
        let Some(pl) = self.playlists.get(pl_idx).cloned() else {
            return;
        };
        self.active_playlist_idx = pl_idx;
        self.playlist_load_gen = self.playlist_load_gen.wrapping_add(1);
        let gen = self.playlist_load_gen;
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        if !force_refresh {
            if let Some(cached) = cache::load_tracks(pl.owner_id, pl.id) {
                let len = cached.len();
                if self.current_external_track.is_none() && self.audio_track_key.is_some() {
                    if let Some(cur_t) = self.active_track().cloned() {
                        self.current_external_track = Some(cur_t);
                    }
                }
                self.queue.clear_all();
                self.all_tracks = Arc::from(cached.into_boxed_slice());
                if pl.id == -1 {
                    self.user_library_ids = self.all_tracks.iter().map(|t| (t.owner_id, t.id)).collect();
                }
                self.rebuild_filter();
                self.rebuild_queue_filter();
                self.try_restore_session();
                self.show_toast(format!("{} ({len})", pl.title));
                let recently = self
                    .last_playlist_sync
                    .get(&(pl.owner_id, pl.id))
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(180));
                if !recently {
                    self.last_playlist_sync.insert((pl.owner_id, pl.id), Instant::now());
                    let existing = self.all_tracks.clone();
                    let q = self.ui_queue.clone();
                    let pl_bg = pl.clone();
                    thread::spawn(move || {
                        let res = if pl_bg.is_mix {
                            Ok(SyncResult {
                                tracks: Vec::new(),
                                added_count: 0,
                                changed: false,
                            })
                        } else {
                            client.sync_playlist_incremental(&pl_bg, &existing)
                        };
                        push_msg(
                            &q,
                            UiMsg::TracksSynced {
                                gen,
                                owner_id: pl_bg.owner_id,
                                playlist_id: pl_bg.id,
                                res,
                            },
                        );
                    });
                }
                return;
            }
        }
        self.show_toast(format!("{} {}...", i18n::tr(self.cfg.english).loading_playlist, pl.title));
        let q = self.ui_queue.clone();
        thread::spawn(move || {
            let res = client.load_playlist_tracks(&pl, |_| {});
            push_msg(
                &q,
                UiMsg::TracksLoaded {
                    gen,
                    owner_id: pl.owner_id,
                    playlist_id: pl.id,
                    res,
                },
            );
        });
    }

    fn play_track_index(&mut self, idx: usize) {
        self.retried_current_track = false;
        self.play_track_index_inner(idx);
    }

    fn play_track_index_inner(&mut self, idx: usize) {
        let Some(track) = self.all_tracks.get(idx).cloned() else {
            return;
        };
        if !track.is_playable() {
            self.show_toast(i18n::tr(self.cfg.english).track_unavailable.to_string());
            self.consecutive_errors += 1;
            if self.consecutive_errors < 5 {
                self.play_next(false);
            } else {
                self.audio_track_key = None;
                self.refresh_play_button();
            }
            return;
        }
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        if self.cfg.last_track_owner_id != track.owner_id
            || self.cfg.last_track_id != track.id
        {
            self.pending_resume_ms = None;
        }
        self.current_external_track = None;
        self.queue.select_from_list(idx, &self.filtered_indices, self.cfg.shuffle);
        self.rebuild_queue_filter();
        self.play_request_id = self.play_request_id.wrapping_add(1);
        let req_id = self.play_request_id;
        self.active_req_atomic.store(req_id, Ordering::Relaxed);
        self.prefetched_for_gen = 0;
        self.last_time_text.clear();

        self.w.lbl_now_title.set_text(&track.title);
        self.w.lbl_status.set_text(&track.artist);
        self.refresh_lib_button();
        if let Some(ref cu) = track.cover_url {
            self.request_cover((track.owner_id, track.id), Some(cu), true);
        }

        if let Some(cached_url) = client.get_cached_url(track.owner_id, track.id) {
            if let Some(ref audio) = self.audio {
                self.current_generation = audio.play(
                    cached_url,
                    client.cookie_header().to_string(),
                    client.user_agent().to_string(),
                    track.duration,
                );
                if let Some(resume) = self.pending_resume_ms.take() {
                    let matches_saved = self.cfg.last_track_owner_id == track.owner_id
                        && self.cfg.last_track_id == track.id;
                    if matches_saved && resume > 1500 && resume + 3000 < track.duration as u64 * 1000
                    {
                        audio.seek(resume as f64 / 1000.0);
                    }
                }
                self.audio_track_key = Some((track.owner_id, track.id));
                self.refresh_play_button();
                self.sync_integrations(true);
            }
            return;
        }
        let q = self.ui_queue.clone();
        let dur = track.duration;
        let track_key = (track.owner_id, track.id);
        let title = track.title.to_string();
        thread::spawn(move || {
            let url = client.resolve_track(&track);
            push_msg(
                &q,
                UiMsg::UrlResolved {
                    url,
                    cookie_header: client.cookie_header().to_string(),
                    user_agent: client.user_agent().to_string(),
                    duration_sec: dur,
                    request_id: req_id,
                    track_key,
                    title,
                },
            );
        });
    }

    fn play_external_track(&mut self, track: Track) {
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        self.pending_resume_ms = None;
        self.retried_current_track = false;
        self.consecutive_errors = 0;
        self.prefetched_for_gen = 0;
        self.last_time_text.clear();
        self.w.lbl_time.set_text("0:00 / 0:00");
        self.current_external_track = Some(track.clone());
        self.play_request_id = self.play_request_id.wrapping_add(1);
        let req_id = self.play_request_id;
        self.active_req_atomic.store(req_id, Ordering::Relaxed);
        self.w.lbl_now_title.set_text(&track.title);
        self.w.lbl_status.set_text(&track.artist);
        self.refresh_lib_button();
        if let Some(ref cu) = track.cover_url {
            self.request_cover((track.owner_id, track.id), Some(cu), true);
        }
        let q = self.ui_queue.clone();
        let dur = track.duration;
        let track_key = (track.owner_id, track.id);
        let title = track.title.to_string();
        thread::spawn(move || {
            let url = client.resolve_track(&track);
            push_msg(
                &q,
                UiMsg::UrlResolved {
                    url,
                    cookie_header: client.cookie_header().to_string(),
                    user_agent: client.user_agent().to_string(),
                    duration_sec: dur,
                    request_id: req_id,
                    track_key,
                    title,
                },
            );
        });
    }

    fn play_from_queue_row(&mut self, row: usize) {
        if let Some(idx) = self.queue.jump_to_display_row(row) {
            self.consecutive_errors = 0;
            self.rebuild_queue_filter();
            self.play_track_index(idx);
        }
    }

    fn toggle_play_pause(&mut self) {
        let Some(ref audio) = self.audio else {
            return;
        };
        if !audio.state.is_playing.load(Ordering::Relaxed) {
            if let Some(idx) = self.queue.current().or_else(|| self.filtered_indices.first().copied()) {
                self.consecutive_errors = 0;
                self.play_track_index(idx);
            }
            return;
        }
        let now_playing = audio.toggle_pause();
        self.refresh_play_button();
        self.sync_integrations(now_playing);
    }

    fn play_next(&mut self, user_initiated: bool) {
        if user_initiated {
            self.consecutive_errors = 0;
        }
        if let Some(idx) = self.queue.advance_next(
            &self.filtered_indices,
            self.cfg.shuffle,
            self.cfg.repeat_mode,
            !user_initiated,
        ) {
            self.rebuild_queue_filter();
            self.play_track_index(idx);
        } else if !user_initiated {
            self.refresh_play_button();
            self.sync_integrations(false);
        }
    }

    fn play_prev(&mut self) {
        self.consecutive_errors = 0;
        if let Some(idx) = self.queue.step_prev(&self.filtered_indices, self.cfg.shuffle) {
            self.rebuild_queue_filter();
            self.play_track_index(idx);
        }
    }

    fn shuffle_all_and_play(&mut self) {
        if self.filtered_indices.is_empty() {
            return;
        }
        self.consecutive_errors = 0;
        self.cfg.shuffle = true;
        self.w.btn_shuffle.add_css_class("vk-btn-accent");
        config::save_config(&self.cfg);
        if let Some(idx) = self.queue.shuffle_all_start(&self.filtered_indices) {
            self.rebuild_queue_filter();
            self.play_track_index(idx);
        }
    }

    fn trigger_vk_search(&mut self, query: String) {
        let Some(client) = self.vk_client.clone() else {
            return;
        };
        let q_trim = query.trim().to_string();
        if q_trim.is_empty() {
            self.w.vk_box.set_visible(false);
            return;
        }
        self.vk_search_gen = self.vk_search_gen.wrapping_add(1);
        let gen = self.vk_search_gen;
        self.w.vk_hdr.set_text(i18n::tr(self.cfg.english).vk_search_busy);
        self.w.vk_box.set_visible(true);
        let ui_q = self.ui_queue.clone();
        thread::spawn(move || {
            let res = client.search_vk(&q_trim);
            push_msg(&ui_q, UiMsg::VkSearchDone { gen, res });
        });
    }

    fn sync_integrations(&mut self, playing: bool) {
        let track_opt = self.active_track().cloned();
        let (pos_ms, dur_ms) = self
            .audio
            .as_ref()
            .map(|a| {
                (
                    a.state.position_ms.load(Ordering::Relaxed),
                    a.state.duration_ms.load(Ordering::Relaxed),
                )
            })
            .unwrap_or((0, 0));
        let eff_dur = if dur_ms > 0 {
            dur_ms
        } else {
            track_opt.as_ref().map_or(0, |t| t.duration as u64 * 1000)
        };

        if let Some(ref mut mp) = self.mpris {
            let active = self.audio_track_key.is_some() || playing;
            mp.update(
                track_opt.as_ref(),
                active,
                playing,
                pos_ms,
                eff_dur,
                self.cfg.volume as f64,
                self.cfg.shuffle,
                self.cfg.repeat_mode,
            );
        }

        if self.cfg.discord_rpc {
            if let Some(ref t) = track_opt {
                let key = (t.owner_id, t.id, playing);
                if key != self.last_discord_key {
                    self.last_discord_key = key;
                    self.discord.set_track(
                        &self.cfg.discord_client_id,
                        &t.artist,
                        &t.title,
                        t.cover_url.as_deref(),
                        t.duration,
                        pos_ms,
                        playing,
                    );
                }
            } else {
                self.last_discord_key = (0, 0, false);
                self.discord.disconnect();
            }
        } else if self.last_discord_key.2 {
            self.last_discord_key = (0, 0, false);
            self.discord.disconnect();
        }

        if self.cfg.listenbrainz && self.listenbrainz.has_token() {
            if let Some(ref t) = track_opt {
                if playing {
                    let key = (t.owner_id, t.id, self.current_generation);
                    if key != self.last_lb_now_key {
                        self.last_lb_now_key = key;
                        self.listenbrainz
                            .submit_playing_now(&t.artist, &t.title, eff_dur);
                    }
                } else {
                    self.lb_last_tick = None;
                }
            } else {
                self.last_lb_now_key = (0, 0, 0);
                self.lb_last_tick = None;
            }
        } else {
            self.last_lb_now_key = (0, 0, 0);
            self.lb_last_tick = None;
        }

        if self.cfg.vk_broadcast {
            if let (Some(ref t), Some(ref client)) = (&track_opt, &self.vk_client) {
                let key = (t.owner_id, t.id, playing);
                if key != self.last_broadcast_key {
                    self.last_broadcast_key = key;
                    let c = client.clone();
                    let seq = c.next_broadcast_seq();
                    let arg = playing.then_some((t.owner_id, t.id));
                    thread::spawn(move || {
                        let _ = c.set_broadcast_seq(arg, seq);
                    });
                }
            } else if self.last_broadcast_key.2 {
                self.last_broadcast_key = (0, 0, false);
                if let Some(ref client) = self.vk_client {
                    let c = client.clone();
                    let seq = c.next_broadcast_seq();
                    thread::spawn(move || {
                        let _ = c.set_broadcast_seq(None, seq);
                    });
                }
            }
        } else if self.last_broadcast_key.2 {
            self.last_broadcast_key = (0, 0, false);
            if let Some(ref client) = self.vk_client {
                let c = client.clone();
                let seq = c.next_broadcast_seq();
                thread::spawn(move || {
                    let _ = c.set_broadcast_seq(None, seq);
                });
            }
        }
    }

    fn toggle_mini_mode(&mut self) {
        if !self.is_mini {
            self.saved_size = (self.w.win.width().max(480), self.w.win.height().max(320));
            self.is_mini = true;
            self.w.top_bar.set_visible(false);
            self.w.paned_main.set_visible(false);
            self.w.win.set_default_size(340, 128);
            self.w.win.queue_resize();
        } else {
            self.is_mini = false;
            self.w.top_bar.set_visible(true);
            self.w.paned_main.set_visible(true);
            self.w.win.set_default_size(self.saved_size.0, self.saved_size.1);
            self.w.win.queue_resize();
        }
    }

    fn save_current_mp3(&self) {
        let (Some(track), Some(client)) = (self.active_track().cloned(), self.vk_client.clone()) else {
            return;
        };
        let suggested = format!("{} - {}.mp3", track.artist, track.title)
            .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        let dlg = gtk4::FileDialog::builder()
            .title(i18n::tr(self.cfg.english).menu_save_mp3)
            .initial_name(&suggested)
            .build();
        let q = self.ui_queue.clone();
        dlg.save(
            Some(&self.w.win),
            gtk4::gio::Cancellable::NONE,
            move |res| {
                let Ok(file) = res else {
                    return;
                };
                let Some(path) = file.path() else {
                    return;
                };
                let title = track.display_name();
                let q2 = q.clone();
                let c = client.clone();
                let t = track.clone();
                thread::spawn(move || {
                    let r = c.download_track_to_file(&t, &path);
                    push_msg(&q2, UiMsg::ExportDone { title, res: r });
                });
            },
        );
    }

    fn on_tick(&mut self) {
        // Drain background worker messages
        let batch: Vec<UiMsg> = self
            .ui_queue
            .lock()
            .ok()
            .map(|mut g| g.drain(..).collect())
            .unwrap_or_default();
        for msg in batch {
            self.handle_msg(msg);
        }

        if self.vk_search_debounce_ticks > 0 {
            self.vk_search_debounce_ticks -= 1;
            if self.vk_search_debounce_ticks == 0 {
                let q = self.vk_search_pending_query.clone();
                self.trigger_vk_search(q);
            }
        }
        if self.status_clear_ticks > 0 {
            self.status_clear_ticks -= 1;
            if self.status_clear_ticks == 0 {
                self.status_override = None;
                self.refresh_status();
            }
        }

        // Responsive adaptation on resize (no toggles!)
        if !self.is_mini {
            let ww = self.w.win.width();
            let wh = self.w.win.height();
            if ww > 0 && wh > 0 {
                let show_top = wh >= 260;
                if self.w.top_bar.is_visible() != show_top {
                    self.w.top_bar.set_visible(show_top);
                }
                let show_main = wh >= 196;
                if self.w.paned_main.is_visible() != show_main {
                    self.w.paned_main.set_visible(show_main);
                }
                let show_sidebar = ww >= 640;
                if let Some(sc) = self.w.paned_main.start_child() {
                    if sc.is_visible() != show_sidebar {
                        sc.set_visible(show_sidebar);
                    }
                }
                let s = i18n::tr(self.cfg.english);
                let want_mix = ww < 760;
                let want_lbl = if want_mix { s.mix_short } else { s.shuffle_all };
                if self.w.btn_shuffle_all.label().as_deref() != Some(want_lbl) {
                    self.w.btn_shuffle_all.set_label(want_lbl);
                }
            }
        }

        if self
            .audio
            .as_ref()
            .is_some_and(|a| a.state.device_lost.load(Ordering::Relaxed))
        {
            if let Some(audio) = self.audio.as_mut() {
                audio.poll_output_device();
            }
        }

        if self.is_playing() {
            if let Some(ref audio) = self.audio {
                let pos_ms = audio.state.position_ms.load(Ordering::Relaxed);
                let dur_ms = audio.state.duration_ms.load(Ordering::Relaxed).max(1);
                if let Some(ref mp) = self.mpris {
                    mp.set_position_us(pos_ms);
                }
                if pos_ms >= 3000 && self.consecutive_errors > 0 {
                    self.consecutive_errors = 0;
                }
                if pos_ms >= 1000
                    && self.current_generation != 0
                    && self.stats_started_gen != self.current_generation
                {
                    self.stats_started_gen = self.current_generation;
                    if let (Some(t), Some(c)) = (self.active_track().cloned(), self.vk_client.clone())
                    {
                        let (oid, aid) = (t.owner_id, t.id);
                        thread::spawn(move || c.send_audio_sts_event(oid, aid, 0, false));
                    }
                }
                let thr = ((dur_ms as f64) * 0.60).max(20_000.0) as u64;
                if pos_ms >= thr
                    && self.current_generation != 0
                    && self.stats_reported_gen != self.current_generation
                {
                    self.stats_reported_gen = self.current_generation;
                    if let (Some(t), Some(c)) = (self.active_track().cloned(), self.vk_client.clone())
                    {
                        let (oid, aid) = (t.owner_id, t.id);
                        let sec = (pos_ms / 1000) as u32;
                        thread::spawn(move || c.send_audio_sts_event(oid, aid, sec, true));
                    }
                }
                if self.cfg.listenbrainz
                    && self.listenbrainz.has_token()
                    && self.current_generation != 0
                {
                    let now = Instant::now();
                    if self.lb_play_gen != self.current_generation {
                        self.lb_play_gen = self.current_generation;
                        self.lb_played_ms = 0;
                        self.lb_last_tick = Some(now);
                    } else if let Some(prev) = self.lb_last_tick.replace(now) {
                        let dt = (now.saturating_duration_since(prev).as_millis() as u64).min(2000);
                        self.lb_played_ms = self.lb_played_ms.saturating_add(dt);
                    }
                    if self.lb_scrobbled_gen != self.current_generation {
                        let meta = self.active_track().map(|t| {
                            let ed = if dur_ms > 1 {
                                dur_ms
                            } else {
                                t.duration as u64 * 1000
                            };
                            (t.artist.clone(), t.title.clone(), ed)
                        });
                        if let Some((artist, title, ed)) = meta {
                            if let Some(lb_thr) = listenbrainz::scrobble_threshold_ms(ed) {
                                if self.lb_played_ms >= lb_thr {
                                    self.lb_scrobbled_gen = self.current_generation;
                                    self.listenbrainz.submit_single(&artist, &title, ed);
                                }
                            }
                        }
                    }
                } else {
                    self.lb_last_tick = None;
                }
                if !self.seek_dragging {
                    let ratio = (pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0);
                    self.w.seek_scale.set_value(ratio);
                    let (ps, ds) = ((pos_ms / 1000).min(dur_ms / 1000), dur_ms / 1000);
                    let txt = format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60);
                    if txt != self.last_time_text {
                        self.w.lbl_time.set_text(&txt);
                        self.last_time_text = txt;
                    }
                }
                // Prefetch next track once we're past 3s
                if self.prefetched_for_gen != self.current_generation
                    && pos_ms >= 3000
                    && self.current_external_track.is_none()
                    && self.cfg.repeat_mode != config::RepeatMode::One
                {
                    if let (Some(next_idx), Some(client), Some(ref audio)) = (
                        self.queue.peek_next(),
                        self.vk_client.clone(),
                        &self.audio,
                    ) {
                        self.prefetched_for_gen = self.current_generation;
                        if let Some(nt) = self.all_tracks.get(next_idx).cloned() {
                            if nt.is_playable() {
                                if let Some(cached_url) = client.get_cached_url(nt.owner_id, nt.id) {
                                    audio.prefetch_next(
                                        cached_url,
                                        client.cookie_header().to_string(),
                                        client.user_agent().to_string(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        } else {
            self.lb_last_tick = None;
        }
    }

    fn handle_msg(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::PlaylistsLoaded(Ok(pls), uid) => {
                if uid != 0 {
                    if let Some(ref mut sess) = self.session {
                        if sess.user_id != uid {
                            sess.user_id = uid;
                            let _ = config::save_session(sess);
                        }
                    }
                }
                if !pls.is_empty() {
                    let prev_key = self
                        .playlists
                        .get(self.active_playlist_idx)
                        .map(|p| (p.owner_id, p.id));
                    let _ = cache::save_playlists(&pls);
                    self.playlists = pls;
                    self.rebuild_sidebar();
                    let keep_idx = prev_key.and_then(|(oid, pid)| {
                        self.playlists
                            .iter()
                            .position(|p| p.owner_id == oid && p.id == pid)
                    });
                    if let Some(ki) = keep_idx {
                        self.active_playlist_idx = ki;
                        if self.all_tracks.is_empty() {
                            self.select_playlist(ki, false);
                        }
                    } else {
                        self.select_playlist(0, false);
                    }
                }
            }
            UiMsg::PlaylistsLoaded(Err(e), _) => {
                let m = self.format_err(e);
                self.show_toast(m);
            }
            UiMsg::TracksLoaded {
                gen,
                owner_id,
                playlist_id,
                res,
            } => {
                if gen != self.playlist_load_gen {
                    return;
                }
                match res {
                    Ok(tracks) => {
                        let _ = cache::save_tracks(owner_id, playlist_id, &tracks);
                        if playlist_id == -1 {
                            self.user_library_ids =
                                tracks.iter().map(|t| (t.owner_id, t.id)).collect();
                        }
                        if self.current_external_track.is_none() && self.audio_track_key.is_some() {
                            if let Some(cur_t) = self.active_track().cloned() {
                                self.current_external_track = Some(cur_t);
                            }
                        }
                        self.queue.clear_all();
                        self.all_tracks = Arc::from(tracks.into_boxed_slice());
                        self.rebuild_filter();
                        self.rebuild_queue_filter();
                        self.try_restore_session();
                        self.show_toast(format!(
                            "{}: {}",
                            i18n::tr(self.cfg.english).loaded_tracks,
                            self.all_tracks.len()
                        ));
                    }
                    Err(e) => {
                        let m = self.format_err(e);
                        self.show_toast(m);
                    }
                }
            }
            UiMsg::TracksSynced {
                gen,
                owner_id,
                playlist_id,
                res: Ok(sync),
            } => {
                if gen == self.playlist_load_gen && sync.changed {
                    let _ = cache::save_tracks(owner_id, playlist_id, &sync.tracks);
                    if playlist_id == -1 {
                        self.user_library_ids =
                            sync.tracks.iter().map(|t| (t.owner_id, t.id)).collect();
                    }
                    let added = sync.added_count;
                    let old_tracks = self.all_tracks.clone();
                    let prev_keys: Vec<(bool, (i64, i64), bool)> = if added == 0 {
                        let (prev_entries, prev_cur) = self.queue.export_entries();
                        prev_entries
                            .iter()
                            .enumerate()
                            .filter_map(|(pos, e)| {
                                let t = old_tracks.get(e.track_idx())?;
                                Some((prev_cur == Some(pos), (t.owner_id, t.id), e.is_manual()))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    self.all_tracks = Arc::from(sync.tracks.into_boxed_slice());
                    if added > 0 {
                        let empty_search = self.w.edit_search.text().trim().is_empty();
                        if empty_search {
                            self.queue.prepend_synced_auto(added);
                        } else {
                            self.queue.shift_indices(added);
                        }
                        self.rebuild_filter();
                        self.show_toast(if self.cfg.english {
                            format!("+{added} new tracks")
                        } else {
                            format!("+{added} новых треков")
                        });
                    } else {
                        self.rebuild_filter();
                        let mut by_id: HashMap<(i64, i64), usize> =
                            HashMap::with_capacity(self.all_tracks.len());
                        for (i, t) in self.all_tracks.iter().enumerate() {
                            by_id.insert((t.owner_id, t.id), i);
                        }
                        let mut new_entries = Vec::with_capacity(prev_keys.len());
                        let mut new_cur = None;
                        for (is_cur, key, manual) in prev_keys {
                            if let Some(&ni) = by_id.get(&key) {
                                if is_cur {
                                    new_cur = Some(new_entries.len());
                                }
                                new_entries.push(crate::queue::QueueEntry::new(ni, manual));
                            } else if is_cur && self.current_external_track.is_none() {
                                if let Some(t) = old_tracks
                                    .iter()
                                    .find(|t| (t.owner_id, t.id) == key)
                                    .cloned()
                                {
                                    self.current_external_track = Some(t);
                                }
                            }
                        }
                        self.queue.restore_entries(new_entries, new_cur);
                    }
                    self.prefetched_for_gen = 0;
                    self.rebuild_queue_filter();
                }
            }
            UiMsg::TracksSynced { .. } => {}
            UiMsg::UrlResolved {
                url,
                cookie_header,
                user_agent,
                duration_sec,
                request_id,
                track_key,
                title,
            } => {
                if request_id != self.play_request_id {
                    return;
                }
                match url {
                    Ok(u) => {
                        if let Some(ref audio) = self.audio {
                            self.current_generation =
                                audio.play(u, cookie_header, user_agent, duration_sec);
                            self.audio_track_key = Some(track_key);
                            if self
                                .active_track()
                                .is_some_and(|t| (t.owner_id, t.id) == track_key)
                            {
                                self.w.lbl_now_title.set_text(&title);
                            }
                            if let Some(resume) = self.pending_resume_ms.take() {
                                let matches_saved = track_key.0 == self.cfg.last_track_owner_id
                                    && track_key.1 == self.cfg.last_track_id;
                                if matches_saved
                                    && resume > 1500
                                    && resume + 3000 < duration_sec as u64 * 1000
                                {
                                    audio.seek(resume as f64 / 1000.0);
                                }
                            }
                            self.refresh_play_button();
                            self.sync_integrations(true);
                        }
                    }
                    Err(e) => {
                        if e == vk_api::AUTH_EXPIRED_ERR {
                            self.audio_track_key = None;
                            self.refresh_play_button();
                            self.show_toast(
                                i18n::tr(self.cfg.english).session_expired.to_string(),
                            );
                            return;
                        }
                        self.show_toast(e);
                        self.consecutive_errors += 1;
                        if self.consecutive_errors < 5 {
                            self.play_next(false);
                        } else {
                            self.audio_track_key = None;
                            self.refresh_play_button();
                        }
                    }
                }
            }
            UiMsg::VkSearchDone { gen, res } => {
                if gen != self.vk_search_gen {
                    return;
                }
                self.w.vk_hdr.set_text(i18n::tr(self.cfg.english).vk_search_hdr);
                match res {
                    Ok(list) => {
                        self.vk_search_tracks = list;
                        self.dirty_vk_model = true;
                        self.schedule_model_flush();
                    }
                    Err(e) => {
                        self.vk_search_tracks.clear();
                        self.dirty_vk_model = true;
                        self.schedule_model_flush();
                        let m = self.format_err(e);
                        self.show_toast(m);
                    }
                }
            }
            UiMsg::CoverLoaded {
                key,
                bgra,
                for_player,
                epoch,
            } => {
                if epoch != self.cache_epoch.load(Ordering::SeqCst) {
                    return;
                }
                self.cover_inflight.remove(&key);
                self.drain_pending_covers();
                if self.session.is_none() {
                    return;
                }
                if let Some(bytes) = bgra {
                    let px = if for_player {
                        cover::PLAYER_PX as i32
                    } else {
                        cover::LIST_PX as i32
                    };
                    if let Some(tex) = make_texture_from_bgra(bytes, px) {
                        if for_player && self.active_track().is_some_and(|t| (t.owner_id, t.id) == key)
                        {
                            self.w.player_cover.set_paintable(Some(&tex));
                        }
                        if self.cover_cache.len() > 512 && !self.cfg.all_covers_in_ram {
                            let drop_keys: Vec<(i64, i64)> =
                                self.cover_cache.keys().copied().take(128).collect();
                            for dk in drop_keys {
                                self.cover_cache.remove(&dk);
                            }
                        }
                        self.cover_cache.insert(key, tex);
                        // O(1) lookup via reverse cover index; deferred outside RefMut!
                        if let Some(rows) = self.filtered_cover_rows.get(&key) {
                            for &vrow in rows {
                                self.dirty_tr_rows.insert(vrow);
                            }
                            self.schedule_model_flush();
                        }
                        let q_len = self
                            .queue_filter_rows
                            .as_ref()
                            .map_or_else(|| self.queue.display_len(), |v| v.len());
                        let mut q_dirty = false;
                        for vrow in 0..q_len {
                            let actual = self
                                .queue_filter_rows
                                .as_ref()
                                .and_then(|v| v.get(vrow).copied())
                                .unwrap_or(vrow);
                            if let Some((tidx, _)) = self.queue.display_item_at(actual) {
                                if self
                                    .all_tracks
                                    .get(tidx)
                                    .is_some_and(|t| (t.owner_id, t.id) == key)
                                {
                                    self.dirty_q_rows.insert(vrow);
                                    q_dirty = true;
                                }
                            }
                        }
                        if q_dirty {
                            self.schedule_model_flush();
                        }
                    }
                } else {
                    self.cover_missing.insert(key);
                }
            }
            UiMsg::LibraryActionDone {
                added,
                orig_key,
                new_key,
                res,
            } => {
                let s = i18n::tr(self.cfg.english);
                match res {
                    Ok(()) => {
                        if added {
                            self.user_library_ids.insert(orig_key);
                            if let Some(nk) = new_key {
                                self.user_library_ids.insert(nk);
                            }
                            self.show_toast(s.lib_added.to_string());
                        } else {
                            self.user_library_ids.remove(&orig_key);
                            thread::spawn(move || {
                                cache::delete_cover_thumb(orig_key.0, orig_key.1);
                                cache::flush_cover_index();
                            });
                            self.show_toast(s.lib_deleted.to_string());
                        }
                        self.refresh_lib_button();
                    }
                    Err(e) => self.show_toast(e),
                }
            }
            UiMsg::ExportDone { title, res } => match res {
                Ok(()) => self.show_toast(format!("✓ {title}")),
                Err(e) => self.show_toast(e),
            },
            UiMsg::UpdateChecked(Ok(Some((tag, url))), _) => {
                let title = if self.cfg.english {
                    format!("Update available: {tag}")
                } else {
                    format!("Доступно обновление: {tag}")
                };
                let url_open = url.clone();
                dialogs::confirm_yes_no(&self.w.win, &title, &url, move || {
                    dialogs::open_uri(&url_open);
                });
            }
            UiMsg::UpdateChecked(Ok(None), false) => {
                self.show_toast(format!("✓ v{} (latest)", env!("CARGO_PKG_VERSION")));
            }
            UiMsg::UpdateChecked(Err(e), false) => self.show_toast(e),
            UiMsg::UpdateChecked(_, true) => {}
            UiMsg::ListenBrainzStatus(Ok("single")) => {
                self.show_toast("✓ ListenBrainz: scrobble".to_string());
            }
            UiMsg::ListenBrainzStatus(Ok(_)) => {}
            UiMsg::ListenBrainzStatus(Err(e)) => self.show_toast(format!("ListenBrainz: {e}")),
            UiMsg::Player(ev) => match ev {
                PlayerEvent::TrackEnded(gen) if gen == self.current_generation => {
                    self.consecutive_errors = 0;
                    self.play_next(false);
                }
                PlayerEvent::TrackError(gen, message) if gen == self.current_generation => {
                    if message == vk_api::AUTH_EXPIRED_ERR {
                        self.audio_track_key = None;
                        self.refresh_play_button();
                        self.show_toast(i18n::tr(self.cfg.english).session_expired.to_string());
                        return;
                    }
                    if !self.retried_current_track {
                        if let (Some(t), Some(c)) =
                            (self.active_track().cloned(), self.vk_client.clone())
                        {
                            self.retried_current_track = true;
                            c.invalidate_cached_url(t.owner_id, t.id);
                            if let Some(idx) = self.queue.current() {
                                if self.current_external_track.is_none() {
                                    self.play_track_index_inner(idx);
                                    return;
                                }
                            }
                        }
                    }
                    self.show_toast(message);
                    self.consecutive_errors += 1;
                    if self.consecutive_errors < 5 {
                        self.play_next(false);
                    } else {
                        self.audio_track_key = None;
                        self.refresh_play_button();
                    }
                }
                _ => {}
            },
        }
    }

    fn try_restore_session(&mut self) {
        if self.session_restored || self.queue.current().is_some() {
            return;
        }
        let mut restored_queue = false;
        let active_pl_key = self
            .playlists
            .get(self.active_playlist_idx)
            .map(|p| (p.owner_id, p.id));
        if let Some(sq) = cache::load_queue() {
            if active_pl_key == Some((sq.playlist_owner_id, sq.playlist_id)) {
                let mut by_id: HashMap<(i64, i64), usize> =
                    HashMap::with_capacity(self.all_tracks.len());
                for (i, t) in self.all_tracks.iter().enumerate() {
                    by_id.insert((t.owner_id, t.id), i);
                }
                let mut entries = Vec::with_capacity(sq.entries.len());
                let mut mapped_cur = None;
                for (raw_pos, (oid, tid, manual)) in sq.entries.into_iter().enumerate() {
                    if let Some(&idx) = by_id.get(&(oid, tid)) {
                        if sq.current_pos == Some(raw_pos) {
                            mapped_cur = Some(entries.len());
                        }
                        entries.push(crate::queue::QueueEntry::new(idx, manual));
                    }
                }
                if !entries.is_empty() {
                    self.queue.restore_entries(entries, mapped_cur);
                    restored_queue = true;
                }
            }
        }
        if !restored_queue {
            let (oid, tid) = (self.cfg.last_track_owner_id, self.cfg.last_track_id);
            if tid == 0 {
                self.session_restored = true;
                return;
            }
            if let Some(idx) = self
                .all_tracks
                .iter()
                .position(|t| t.owner_id == oid && t.id == tid)
            {
                self.queue
                    .select_from_list(idx, &self.filtered_indices, self.cfg.shuffle);
            } else {
                return;
            }
        }
        self.session_restored = true;
        self.rebuild_queue_filter();
        if let Some(t) = self.active_track().cloned() {
            self.w.lbl_now_title.set_text(&t.title);
            self.w.lbl_status.set_text(&t.artist);
            let dur_ms = (t.duration as u64 * 1000).max(1);
            let pos_ms = self.cfg.last_position_ms.min(dur_ms);
            self.pending_resume_ms =
                (pos_ms > 1500 && pos_ms + 3000 < dur_ms).then_some(pos_ms);
            self.w.seek_scale.set_value((pos_ms as f64 / dur_ms as f64).clamp(0.0, 1.0));
            let (ps, ds) = (pos_ms / 1000, dur_ms / 1000);
            let txt = format!("{}:{:02} / {}:{:02}", ps / 60, ps % 60, ds / 60, ds % 60);
            self.w.lbl_time.set_text(&txt);
            self.last_time_text = txt;
            if let Some(ref cu) = t.cover_url {
                self.request_cover((t.owner_id, t.id), Some(cu), true);
            }
        }
    }

    fn save_state(&mut self) {
        cache::flush_cover_index();
        if let Some((oid, tid)) = self.active_track().map(|t| (t.owner_id, t.id)) {
            self.cfg.last_track_owner_id = oid;
            self.cfg.last_track_id = tid;
            self.cfg.last_position_ms = self
                .audio
                .as_ref()
                .map_or(0, |a| a.state.position_ms.load(Ordering::Relaxed));
        }
        if self.cfg.remember_window_size && !self.is_mini {
            let ww = self.w.win.width();
            let wh = self.w.win.height();
            if ww >= 320 && wh >= 120 {
                self.cfg.window_width = ww;
                self.cfg.window_height = wh;
            }
            let pl_pos = self.w.paned_main.position();
            if pl_pos >= 100 && pl_pos <= 400 {
                self.cfg.playlist_width = pl_pos;
            }
            let mid_w = self.w.paned_mid.width();
            let mid_pos = self.w.paned_mid.position();
            if mid_w > mid_pos + 100 {
                self.cfg.queue_width = (mid_w - mid_pos).clamp(110, 500);
            }
        }
        config::save_config(&self.cfg);
        if let Some(pl) = self.playlists.get(self.active_playlist_idx) {
            let (entries, cur_pos) = self.queue.export_entries();
            if !entries.is_empty() {
                let saved_entries: Vec<(i64, i64, bool)> = entries
                    .iter()
                    .filter_map(|e| {
                        let t = self.all_tracks.get(e.track_idx())?;
                        Some((t.owner_id, t.id, e.is_manual()))
                    })
                    .collect();
                cache::save_queue(&cache::SavedQueue {
                    playlist_owner_id: pl.owner_id,
                    playlist_id: pl.id,
                    current_pos: cur_pos.filter(|&p| p < saved_entries.len()),
                    entries: saved_entries,
                });
            }
        }
    }
}

fn add_menu_item(menu_box: &GtkBox, popover: &Popover, label: &str, cb: impl Fn() + 'static) {
    let b = Button::with_label(label);
    b.add_css_class("vk-menu-item");
    b.set_halign(Align::Fill);
    if let Some(lbl) = b.child().and_downcast::<Label>() {
        lbl.set_xalign(0.0);
    }
    let pop = popover.downgrade();
    b.connect_clicked(move |_| {
        if let Some(p) = pop.upgrade() {
            p.popdown();
        }
        cb();
    });
    menu_box.append(&b);
}

fn add_menu_sep(menu_box: &GtkBox) {
    let sep = Separator::new(Orientation::Horizontal);
    sep.add_css_class("vk-menu-sep");
    menu_box.append(&sep);
}

pub fn run_main_player() {
    let app = Application::builder()
        .application_id("com.zxc5564.vktiny")
        .build();
    app.connect_activate(build_ui);
    let _ = app.run();
}

fn build_ui(app: &Application) {
    if let Some(existing) = app.active_window() {
        existing.present();
        return;
    }
    // Load VK Tiny dark stylesheet
    if let Some(display) = gdk::Display::default() {
        let provider = gtk4::CssProvider::new();
        provider.load_from_data(style::DARK_CSS);
        gtk4::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let mut cfg = config::load_config();
    let s = i18n::tr(cfg.english);
    let session = config::load_session();
    let vk_client = session.as_ref().map(|ss| Arc::new(VkClient::new(ss)));

    let mut lb_has_token = config::has_listenbrainz_token();
    let mut lb = ListenBrainzClient::new();
    let ui_queue: Arc<Mutex<VecDeque<UiMsg>>> = Arc::new(Mutex::new(VecDeque::new()));
    {
        let q = ui_queue.clone();
        lb.set_status_callback(Arc::new(move |r| {
            push_msg(&q, UiMsg::ListenBrainzStatus(r));
        }));
    }
    if cfg.listenbrainz {
        if let Some(tok) = config::load_listenbrainz_token() {
            lb.set_token(Some(tok));
            lb_has_token = lb.has_token();
        }
        if !lb_has_token {
            cfg.listenbrainz = false;
        }
    }

    let audio = {
        let q = ui_queue.clone();
        AudioEngine::new(
            cfg.volume,
            Arc::new(move |ev| push_msg(&q, UiMsg::Player(ev))),
        )
        .ok()
    };

    let init_w = if cfg.remember_window_size {
        cfg.window_width.max(320)
    } else {
        1060
    };
    let init_h = if cfg.remember_window_size {
        cfg.window_height.max(120)
    } else {
        620
    };

    let win = ApplicationWindow::builder()
        .application(app)
        .title("VK Tiny")
        .default_width(init_w)
        .default_height(init_h)
        .build();

    let root = GtkBox::new(Orientation::Vertical, 6);
    root.set_margin_top(8);
    root.set_margin_bottom(8);
    root.set_margin_start(8);
    root.set_margin_end(8);
    root.add_css_class("vk-panel");

    // Top bar
    let top_bar = GtkBox::new(Orientation::Horizontal, 6);
    let btn_shuffle_all = Button::with_label(s.shuffle_all);
    btn_shuffle_all.add_css_class("vk-btn");
    btn_shuffle_all.add_css_class("vk-btn-accent");
    let btn_refresh = Button::with_label("↻");
    btn_refresh.add_css_class("vk-btn");
    btn_refresh.add_css_class("vk-btn-icon");
    let lbl_search = Label::new(Some(s.search_label));
    lbl_search.add_css_class("vk-muted");
    let edit_search = Entry::new();
    edit_search.set_hexpand(true);
    edit_search.add_css_class("vk-entry");
    let btn_settings = Button::with_label("⚙");
    btn_settings.add_css_class("vk-btn");
    btn_settings.add_css_class("vk-btn-icon");
    top_bar.append(&btn_shuffle_all);
    top_bar.append(&btn_refresh);
    top_bar.append(&lbl_search);
    top_bar.append(&edit_search);
    top_bar.append(&btn_settings);

    // Playlists pane
    let pl_model = StringList::new(&[]);
    let pl_sel = SingleSelection::new(Some(pl_model.clone()));
    let pl_factory = SignalListItemFactory::new();
    let pl_lv = ListView::new(Some(pl_sel), Some(pl_factory.clone()));
    pl_lv.add_css_class("vk-list");
    pl_lv.set_single_click_activate(true);
    let pl_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&pl_lv)
        .build();
    pl_scroll.set_size_request(110, -1);

    // Tracks pane
    let tr_col = GtkBox::new(Orientation::Vertical, 4);
    let tr_hdr_text = if cfg.two_line_lists {
        s.col_title_artist.to_string()
    } else {
        format!("  #   {} / {}   {}", s.col_artist, s.col_title, s.col_time)
    };
    let tr_hdr = Label::new(Some(&tr_hdr_text));
    tr_hdr.set_xalign(0.0);
    tr_hdr.add_css_class("vk-header");
    let tr_model = StringList::new(&[]);
    let tr_sel = SingleSelection::new(Some(tr_model.clone()));
    let tr_factory = SignalListItemFactory::new();
    let tr_lv = ListView::new(Some(tr_sel), Some(tr_factory.clone()));
    tr_lv.add_css_class("vk-list");
    tr_lv.set_single_click_activate(true);
    let tr_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&tr_lv)
        .build();

    // Global VK search split box
    let vk_box = GtkBox::new(Orientation::Vertical, 3);
    vk_box.set_visible(false);
    let vk_hdr = Label::new(Some(s.vk_search_hdr));
    vk_hdr.set_xalign(0.0);
    vk_hdr.add_css_class("vk-header");
    let vk_model = StringList::new(&[]);
    let vk_sel = SingleSelection::new(Some(vk_model.clone()));
    let vk_factory = SignalListItemFactory::new();
    let vk_lv = ListView::new(Some(vk_sel), Some(vk_factory.clone()));
    vk_lv.add_css_class("vk-list");
    vk_lv.set_single_click_activate(true);
    let vk_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&vk_lv)
        .build();
    vk_scroll.set_size_request(-1, 140);
    vk_box.append(&vk_hdr);
    vk_box.append(&vk_scroll);

    tr_col.append(&tr_hdr);
    tr_col.append(&tr_scroll);
    tr_col.append(&vk_box);

    // Queue pane
    let q_col = GtkBox::new(Orientation::Vertical, 4);
    let q_hdr_bar = GtkBox::new(Orientation::Horizontal, 6);
    q_hdr_bar.add_css_class("vk-header");
    let q_hdr = Label::new(Some(s.queue_hdr));
    q_hdr.set_xalign(0.0);
    q_hdr.set_hexpand(true);
    let edit_q_search = Entry::builder().placeholder_text(s.queue_cue).build();
    edit_q_search.add_css_class("vk-entry");
    edit_q_search.add_css_class("vk-entry-compact");
    edit_q_search.set_width_chars(10);
    q_hdr_bar.append(&q_hdr);
    q_hdr_bar.append(&edit_q_search);

    let q_model = StringList::new(&[]);
    let q_sel = SingleSelection::new(Some(q_model.clone()));
    let q_factory = SignalListItemFactory::new();
    let q_lv = ListView::new(Some(q_sel), Some(q_factory.clone()));
    q_lv.add_css_class("vk-list");
    q_lv.set_single_click_activate(true);
    let q_scroll = ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .vexpand(true)
        .child(&q_lv)
        .build();
    q_col.append(&q_hdr_bar);
    q_col.append(&q_scroll);

    let paned_mid = Paned::new(Orientation::Horizontal);
    paned_mid.set_start_child(Some(&tr_col));
    paned_mid.set_end_child(Some(&q_col));
    paned_mid.set_position((init_w - cfg.playlist_width - cfg.queue_width).max(260));
    paned_mid.set_hexpand(true);
    paned_mid.set_vexpand(true);

    let paned_main = Paned::new(Orientation::Horizontal);
    paned_main.set_start_child(Some(&pl_scroll));
    paned_main.set_end_child(Some(&paned_mid));
    paned_main.set_position(cfg.playlist_width.clamp(110, 260));
    paned_main.set_hexpand(true);
    paned_main.set_vexpand(true);

    // Bottom player bar
    let player_bar = GtkBox::new(Orientation::Vertical, 4);
    player_bar.add_css_class("vk-player-bar");

    let info_row = GtkBox::new(Orientation::Horizontal, 8);
    let cover_wrap = GtkBox::new(Orientation::Vertical, 0);
    cover_wrap.add_css_class("vk-cover-box");
    cover_wrap.set_size_request(48, 48);
    let player_cover = Picture::new();
    player_cover.set_size_request(48, 48);
    player_cover.set_can_shrink(true);
    cover_wrap.append(&player_cover);

    let text_col = GtkBox::new(Orientation::Vertical, 1);
    text_col.set_valign(Align::Center);
    text_col.set_hexpand(true);
    let lbl_now_title = Label::new(Some(s.nothing_playing));
    lbl_now_title.set_xalign(0.0);
    lbl_now_title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    lbl_now_title.add_css_class("vk-now-title");
    let lbl_status = Label::new(Some(s.ready_hint));
    lbl_status.set_xalign(0.0);
    lbl_status.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    lbl_status.add_css_class("vk-muted");
    text_col.append(&lbl_now_title);
    text_col.append(&lbl_status);
    info_row.append(&cover_wrap);
    info_row.append(&text_col);

    let seek_row = GtkBox::new(Orientation::Horizontal, 8);
    let seek_scale = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.001);
    seek_scale.set_draw_value(false);
    seek_scale.set_hexpand(true);
    let lbl_time = Label::new(Some("0:00 / 0:00"));
    lbl_time.add_css_class("vk-row-time");
    seek_row.append(&seek_scale);
    seek_row.append(&lbl_time);

    let ctrl_row = GtkBox::new(Orientation::Horizontal, 6);
    let btn_prev = Button::with_label("⏮");
    let btn_play = Button::with_label("▶");
    let btn_next = Button::with_label("⏭");
    let btn_shuffle = Button::with_label("🔀");
    let btn_repeat = Button::with_label("🔁");
    let btn_lib = Button::with_label("+");
    for b in [&btn_prev, &btn_play, &btn_next, &btn_shuffle, &btn_repeat, &btn_lib] {
        b.add_css_class("vk-btn");
        b.add_css_class("vk-btn-icon");
    }
    if cfg.shuffle {
        btn_shuffle.add_css_class("vk-btn-accent");
    }
    if cfg.repeat_mode != config::RepeatMode::Off {
        btn_repeat.add_css_class("vk-btn-accent");
    }
    if cfg.repeat_mode == config::RepeatMode::One {
        btn_repeat.set_label("🔂");
    }
    let spacer = GtkBox::new(Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let vol_icon = Label::new(Some("🔊"));
    vol_icon.add_css_class("vk-muted");
    let vol_scale = Scale::with_range(Orientation::Horizontal, 0.0, 1.0, 0.01);
    vol_scale.set_draw_value(false);
    vol_scale.set_value(cfg.volume.clamp(0.0, 1.0) as f64);
    vol_scale.set_size_request(110, -1);

    ctrl_row.append(&btn_prev);
    ctrl_row.append(&btn_play);
    ctrl_row.append(&btn_next);
    ctrl_row.append(&btn_shuffle);
    ctrl_row.append(&btn_repeat);
    ctrl_row.append(&btn_lib);
    ctrl_row.append(&spacer);
    ctrl_row.append(&vol_icon);
    ctrl_row.append(&vol_scale);

    player_bar.append(&info_row);
    player_bar.append(&seek_row);
    player_bar.append(&ctrl_row);

    root.append(&top_bar);
    root.append(&paned_main);
    root.append(&player_bar);
    win.set_child(Some(&root));

    let init_pls = if session.as_ref().is_some_and(|ss| ss.is_valid()) {
        cache::load_playlists().unwrap_or_default()
    } else {
        Vec::new()
    };

    let state = Rc::new(RefCell::new(LinuxApp {
        w: Widgets {
            win: win.clone(),
            top_bar,
            btn_shuffle_all: btn_shuffle_all.clone(),
            btn_refresh: btn_refresh.clone(),
            lbl_search,
            edit_search: edit_search.clone(),
            btn_settings: btn_settings.clone(),
            paned_main,
            paned_mid,
            pl_model: pl_model.clone(),
            tr_hdr,
            tr_model: tr_model.clone(),
            vk_box,
            vk_hdr,
            vk_model: vk_model.clone(),
            q_hdr,
            edit_q_search: edit_q_search.clone(),
            q_model: q_model.clone(),
            player_cover,
            lbl_now_title,
            lbl_status,
            lbl_time,
            seek_scale: seek_scale.clone(),
            btn_prev: btn_prev.clone(),
            btn_play: btn_play.clone(),
            btn_next: btn_next.clone(),
            btn_shuffle: btn_shuffle.clone(),
            btn_repeat: btn_repeat.clone(),
            btn_lib: btn_lib.clone(),
            vol_scale: vol_scale.clone(),
        },
        cfg,
        session,
        vk_client: vk_client.clone(),
        audio,
        playlists: init_pls,
        sidebar_rows: Vec::new(),
        active_playlist_idx: 0,
        playlist_load_gen: 0,
        last_playlist_sync: HashMap::new(),
        user_library_ids: HashSet::new(),
        all_tracks: Arc::from([]),
        filtered_indices: Vec::new(),
        filtered_cover_rows: HashMap::new(),
        vk_search_tracks: Vec::new(),
        vk_search_gen: 0,
        vk_search_debounce_ticks: 0,
        vk_search_pending_query: String::new(),
        current_external_track: None,
        queue: PlayQueue::new(),
        queue_filter_rows: None,
        current_generation: 0,
        audio_track_key: None,
        play_request_id: 0,
        active_req_atomic: Arc::new(AtomicU64::new(0)),
        prefetched_for_gen: 0,
        retried_current_track: false,
        consecutive_errors: 0,
        session_restored: false,
        pending_resume_ms: None,
        status_override: None,
        status_clear_ticks: 0,
        last_time_text: String::new(),
        seek_dragging: false,
        discord: DiscordRpc::new(),
        last_discord_key: (0, 0, false),
        last_broadcast_key: (0, 0, false),
        listenbrainz: lb,
        lb_has_token,
        last_lb_now_key: (0, 0, 0),
        lb_play_gen: 0,
        lb_played_ms: 0,
        lb_last_tick: None,
        lb_scrobbled_gen: 0,
        stats_started_gen: 0,
        stats_reported_gen: 0,
        cover_cache: HashMap::new(),
        cover_inflight: HashSet::new(),
        cover_missing: HashSet::new(),
        cover_pending: VecDeque::new(),
        cover_pending_set: HashSet::new(),
        cache_epoch: Arc::new(AtomicU64::new(0)),
        self_weak: Weak::new(),
        dirty_pl_model: false,
        dirty_tr_model: false,
        dirty_vk_model: false,
        dirty_q_model: false,
        dirty_tr_rows: HashSet::new(),
        dirty_q_rows: HashSet::new(),
        dirty_flush_scheduled: false,
        is_mini: false,
        saved_size: (init_w, init_h),
        mpris: None,
        ui_queue,
    }));
    state.borrow_mut().self_weak = Rc::downgrade(&state);

    // Install native MPRIS2 D-Bus controller (0 extra crates!)
    {
        let weak = Rc::downgrade(&state);
        let mp = mpris::MprisController::install(move |cmd| {
            let Some(st) = weak.upgrade() else {
                return;
            };
            // Handle widgets whose signals synchronously re-enter `st.borrow_mut()` AFTER dropping `b`!
            enum PostAct {
                None,
                SetVol(f64),
                Raise,
                Quit,
            }
            let post = {
                let Ok(mut b) = st.try_borrow_mut() else {
                    return;
                };
                match cmd {
                    mpris::MprisCommand::Play => {
                        if !b.is_playing() {
                            b.toggle_play_pause();
                        }
                        PostAct::None
                    }
                    mpris::MprisCommand::Pause => {
                        if b.is_playing() {
                            b.toggle_play_pause();
                        }
                        PostAct::None
                    }
                    mpris::MprisCommand::PlayPause => {
                        b.toggle_play_pause();
                        PostAct::None
                    }
                    mpris::MprisCommand::Stop => {
                        if let Some(ref a) = b.audio {
                            a.stop();
                        }
                        b.audio_track_key = None;
                        b.pending_resume_ms = None;
                        b.last_time_text.clear();
                        b.refresh_play_button();
                        b.sync_integrations(false);
                        PostAct::None
                    }
                    mpris::MprisCommand::Next => {
                        b.play_next(true);
                        PostAct::None
                    }
                    mpris::MprisCommand::Previous => {
                        b.play_prev();
                        PostAct::None
                    }
                    mpris::MprisCommand::SeekRelativeUs(off_us) => {
                        if let Some(ref a) = b.audio {
                            let dur = a.state.duration_ms.load(Ordering::Relaxed);
                            if dur > 0 {
                                let cur = a.state.position_ms.load(Ordering::Relaxed) as i64;
                                let max_dur = dur.min(i64::MAX as u64) as i64;
                                let target =
                                    cur.saturating_add(off_us / 1000).clamp(0, max_dur) as f64
                                        / 1000.0;
                                a.seek(target);
                                if let Some(ref mp) = b.mpris {
                                    mp.set_position_us((target * 1000.0).max(0.0) as u64);
                                }
                            }
                        }
                        PostAct::None
                    }
                    mpris::MprisCommand::SetVolume(v) => {
                        if v.is_finite() {
                            let vc = v.clamp(0.0, 1.0);
                            b.cfg.volume = vc as f32;
                            if let Some(ref a) = b.audio {
                                a.set_volume(vc as f32);
                            }
                            PostAct::SetVol(vc)
                        } else {
                            PostAct::None
                        }
                    }
                    mpris::MprisCommand::Raise => PostAct::Raise,
                    mpris::MprisCommand::Quit => PostAct::Quit,
                }
            };
            match post {
                PostAct::None => {}
                PostAct::SetVol(vc) => {
                    let vs = st.try_borrow().ok().map(|b| b.w.vol_scale.clone());
                    if let Some(vs) = vs {
                        vs.set_value(vc);
                    }
                }
                PostAct::Raise => {
                    let win = st.try_borrow().ok().map(|b| b.w.win.clone());
                    if let Some(win) = win {
                        win.present();
                    }
                }
                PostAct::Quit => {
                    let win = st.try_borrow().ok().map(|b| b.w.win.clone());
                    if let Some(win) = win {
                        win.close();
                    }
                }
            }
        });
        state.borrow_mut().mpris = Some(mp);
    }

    // Bind Playlist ListView
    pl_factory.connect_setup(|_, obj| {
        let item = obj.downcast_ref::<ListItem>().unwrap();
        let lbl = Label::new(None);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        item.set_child(Some(&lbl));
    });
    {
        let st = state.clone();
        pl_factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().unwrap();
            let Some(so) = item.item().and_downcast::<StringObject>() else {
                return;
            };
            let Ok(ridx) = so.string().parse::<usize>() else {
                return;
            };
            let Some(lbl) = item.child().and_downcast::<Label>() else {
                return;
            };
            let Ok(b) = st.try_borrow() else {
                return;
            };
            lbl.remove_css_class("vk-section-hdr");
            lbl.remove_css_class("vk-mix-label");
            match b.sidebar_rows.get(ridx).copied() {
                Some(SidebarRow::PlaylistsHeader) => {
                    lbl.set_text(i18n::tr(b.cfg.english).playlists);
                    lbl.add_css_class("vk-section-hdr");
                }
                Some(SidebarRow::ForYouHeader) => {
                    lbl.set_text(i18n::tr(b.cfg.english).for_you);
                    lbl.add_css_class("vk-section-hdr");
                }
                Some(SidebarRow::Playlist(pi)) => {
                    if let Some(p) = b.playlists.get(pi) {
                        let prefix = if p.id == -1 {
                            "♪ "
                        } else if p.is_mix {
                            "✦ "
                        } else {
                            "≡ "
                        };
                        lbl.set_text(&format!("{prefix}{}", p.title));
                        if p.is_mix {
                            lbl.add_css_class("vk-mix-label");
                        }
                    }
                }
                None => lbl.set_text(""),
            }
        });
    }

    // Bind Track ListView (supports modern 2-line + covers AND classic 1-line!)
    {
        let st = state.clone();
        tr_factory.connect_setup(move |_, obj| {
        let item = obj.downcast_ref::<ListItem>().unwrap();
        let row = GtkBox::new(Orientation::Horizontal, 8);
        let num = Label::new(None);
        num.add_css_class("vk-row-num");
        num.set_width_chars(3);
        let pic = Picture::new();
        pic.set_size_request(32, 32);
        pic.set_can_shrink(true);
        let mid = GtkBox::new(Orientation::Vertical, 0);
        mid.set_hexpand(true);
        let t1 = Label::new(None);
        t1.set_xalign(0.0);
        t1.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        t1.add_css_class("vk-row-title");
        let t2 = Label::new(None);
        t2.set_xalign(0.0);
        t2.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        t2.add_css_class("vk-row-artist");
        mid.append(&t1);
        mid.append(&t2);
        let dur = Label::new(None);
        dur.add_css_class("vk-row-time");
        row.append(&num);
        row.append(&pic);
        row.append(&mid);
        row.append(&dur);
        // Right-click directly on this row -> enqueue THAT exact track next
        let g = GestureClick::builder().button(3).build();
        let row_cl = row.clone();
        let st_rc = st.clone();
        g.connect_pressed(move |_, _, _, _| {
            let Ok(vrow) = row_cl.widget_name().parse::<usize>() else {
                return;
            };
            let Ok(mut b) = st_rc.try_borrow_mut() else {
                return;
            };
            if let Some(&tidx) = b.filtered_indices.get(vrow) {
                b.queue.add_manual(tidx);
                b.prefetched_for_gen = 0;
                let name = b
                    .all_tracks
                    .get(tidx)
                    .map(|t| t.display_name())
                    .unwrap_or_default();
                b.rebuild_queue_filter();
                let prefix = i18n::tr(b.cfg.english).added_to_queue;
                b.show_toast(format!("{prefix}: {name}"));
            }
        });
        row.add_controller(g);
        item.set_child(Some(&row));
    });
    }
    {
        let st = state.clone();
        tr_factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().unwrap();
            let Some(so) = item.item().and_downcast::<StringObject>() else {
                return;
            };
            let Ok(vrow) = so.string().parse::<usize>() else {
                return;
            };
            let Some(row_box) = item.child().and_downcast::<GtkBox>() else {
                return;
            };
            row_box.set_widget_name(&vrow.to_string());
            let (num, pic, mid, dur) = (
                row_box.first_child().and_downcast::<Label>().unwrap(),
                row_box.first_child().unwrap().next_sibling().and_downcast::<Picture>().unwrap(),
                row_box.first_child().unwrap().next_sibling().unwrap().next_sibling().and_downcast::<GtkBox>().unwrap(),
                row_box.last_child().and_downcast::<Label>().unwrap(),
            );
            let t1 = mid.first_child().and_downcast::<Label>().unwrap();
            let t2 = mid.last_child().and_downcast::<Label>().unwrap();

            let mut need_cover = None;
            {
                let Ok(b) = st.try_borrow() else {
                    return;
                };
                let Some(&tidx) = b.filtered_indices.get(vrow) else {
                    return;
                };
                let Some(t) = b.all_tracks.get(tidx) else {
                    return;
                };
                let is_cur = b.current_external_track.is_none() && b.queue.current() == Some(tidx);
                row_box.remove_css_class("vk-row-active");
                t1.remove_css_class("vk-row-title-active");
                if is_cur {
                    row_box.add_css_class("vk-row-active");
                    t1.add_css_class("vk-row-title-active");
                }
                num.set_visible(b.cfg.show_col_num);
                num.set_width_chars(if b.filtered_indices.len() >= 1000 { 4 } else { 2 });
                num.set_text(&if is_cur {
                    if b.is_playing() { "▶" } else { "||" }.to_string()
                } else {
                    (vrow + 1).to_string()
                });
                dur.set_visible(b.cfg.show_col_time);
                dur.set_text(&t.duration_str());
                if b.cfg.two_line_lists {
                    t1.set_text(&t.title);
                    t2.set_text(&t.artist);
                    t2.set_visible(true);
                    if b.cfg.show_list_covers {
                        pic.set_visible(true);
                        if let Some(tex) = b.cover_cache.get(&(t.owner_id, t.id)) {
                            pic.set_paintable(Some(tex));
                        } else {
                            pic.set_paintable(gdk::Paintable::NONE);
                            if let Some(ref cu) = t.cover_url {
                                need_cover = Some(((t.owner_id, t.id), cu.to_string()));
                            }
                        }
                    } else {
                        pic.set_visible(false);
                    }
                } else {
                    pic.set_visible(false);
                    t2.set_visible(false);
                    t1.set_text(&format!("{} — {}", t.artist, t.title));
                }
            }
            if let Some((key, url)) = need_cover {
                if let Ok(mut b) = st.try_borrow_mut() {
                    b.request_cover(key, Some(&url), false);
                }
            }
        });
    }

    // Bind VK Search ListView
    vk_factory.connect_setup(|_, obj| {
        let item = obj.downcast_ref::<ListItem>().unwrap();
        let lbl = Label::new(None);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        item.set_child(Some(&lbl));
    });
    {
        let st = state.clone();
        vk_factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().unwrap();
            let Some(so) = item.item().and_downcast::<StringObject>() else {
                return;
            };
            let Ok(r) = so.string().parse::<usize>() else {
                return;
            };
            if let Some(lbl) = item.child().and_downcast::<Label>() {
                let Ok(b) = st.try_borrow() else {
                    return;
                };
                if let Some(t) = b.vk_search_tracks.get(r) {
                    lbl.set_text(&format!("{} — {}  ({})", t.artist, t.title, t.duration_str()));
                }
            }
        });
    }

    // Bind Queue ListView (with per-row right-click remove + drag-and-drop reorder!)
    {
        let st = state.clone();
        q_factory.connect_setup(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().unwrap();
            let row = GtkBox::new(Orientation::Horizontal, 6);
            let pic = Picture::new();
            pic.set_size_request(28, 28);
            pic.set_can_shrink(true);
            let mid = GtkBox::new(Orientation::Vertical, 0);
            mid.set_hexpand(true);
            let t1 = Label::new(None);
            t1.set_xalign(0.0);
            t1.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            t1.add_css_class("vk-row-title");
            let t2 = Label::new(None);
            t2.set_xalign(0.0);
            t2.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            t2.add_css_class("vk-row-artist");
            mid.append(&t1);
            mid.append(&t2);
            row.append(&pic);
            row.append(&mid);

            // Right-click directly on this row -> remove THAT exact item
            let g = GestureClick::builder().button(3).build();
            let row_rc = row.clone();
            let st_rc = st.clone();
            g.connect_pressed(move |_, _, _, _| {
                let Ok(vrow) = row_rc.widget_name().parse::<usize>() else {
                    return;
                };
                let Ok(mut b) = st_rc.try_borrow_mut() else {
                    return;
                };
                let actual = b
                    .queue_filter_rows
                    .as_ref()
                    .and_then(|v| v.get(vrow).copied())
                    .unwrap_or(vrow);
                if b.queue.remove_display_row(actual) == Some(true) {
                    b.prefetched_for_gen = 0;
                }
                b.rebuild_queue_filter();
            });
            row.add_controller(g);

            // Drag-and-drop reorder upcoming queue rows
            let drag = gtk4::DragSource::builder()
                .actions(gdk::DragAction::MOVE)
                .build();
            let row_dg = row.clone();
            drag.connect_prepare(move |_, _, _| {
                let vrow = row_dg.widget_name().parse::<i64>().ok()?;
                Some(gdk::ContentProvider::for_value(&vrow.to_value()))
            });
            row.add_controller(drag);

            let drop = gtk4::DropTarget::new(i64::static_type(), gdk::DragAction::MOVE);
            let row_dp = row.clone();
            let st_dp = st.clone();
            drop.connect_drop(move |_, val, _, _| {
                let (Ok(from_v), Ok(to_v)) = (
                    val.get::<i64>(),
                    row_dp.widget_name().parse::<usize>(),
                ) else {
                    return false;
                };
                let Ok(mut b) = st_dp.try_borrow_mut() else {
                    return false;
                };
                let from_idx = usize::try_from(from_v).ok();
                let (Some(from_actual), Some(to_actual)) = (
                    match &b.queue_filter_rows {
                        Some(v) => from_idx.and_then(|i| v.get(i).copied()),
                        None => from_idx,
                    },
                    match &b.queue_filter_rows {
                        Some(v) => v.get(to_v).copied(),
                        None => Some(to_v),
                    },
                ) else {
                    return false;
                };
                if let Some(next_changed) = b.queue.move_upcoming_row(from_actual, to_actual) {
                    if next_changed {
                        b.prefetched_for_gen = 0;
                    }
                    b.rebuild_queue_filter();
                    true
                } else {
                    false
                }
            });
            row.add_controller(drop);

            item.set_child(Some(&row));
        });
    }
    {
        let st = state.clone();
        q_factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<ListItem>().unwrap();
            let Some(so) = item.item().and_downcast::<StringObject>() else {
                return;
            };
            let Ok(vrow) = so.string().parse::<usize>() else {
                return;
            };
            let Some(row_box) = item.child().and_downcast::<GtkBox>() else {
                return;
            };
            row_box.set_widget_name(&vrow.to_string());
            let pic = row_box.first_child().and_downcast::<Picture>().unwrap();
            let mid = row_box.last_child().and_downcast::<GtkBox>().unwrap();
            let t1 = mid.first_child().and_downcast::<Label>().unwrap();
            let t2 = mid.last_child().and_downcast::<Label>().unwrap();

            let mut need_cover = None;
            {
                let Ok(b) = st.try_borrow() else {
                    return;
                };
                let actual_row = b
                    .queue_filter_rows
                    .as_ref()
                    .and_then(|v| v.get(vrow).copied())
                    .unwrap_or(vrow);
                let Some((tidx, kind)) = b.queue.display_item_at(actual_row) else {
                    return;
                };
                let Some(t) = b.all_tracks.get(tidx) else {
                    return;
                };
                let is_cur = kind == QueueItemKind::Current;
                row_box.remove_css_class("vk-row-active");
                t1.remove_css_class("vk-row-title-active");
                if is_cur {
                    row_box.add_css_class("vk-row-active");
                    t1.add_css_class("vk-row-title-active");
                }
                let prefix = if is_cur {
                    if b.is_playing() { "▶ " } else { "|| " }
                } else {
                    ""
                };
                if b.cfg.two_line_lists {
                    t1.set_text(&format!("{}. {prefix}{}", actual_row + 1, t.title));
                    t2.set_text(&t.artist);
                    t2.set_visible(true);
                    if b.cfg.show_list_covers {
                        pic.set_visible(true);
                        if let Some(tex) = b.cover_cache.get(&(t.owner_id, t.id)) {
                            pic.set_paintable(Some(tex));
                        } else {
                            pic.set_paintable(gdk::Paintable::NONE);
                            if let Some(ref cu) = t.cover_url {
                                need_cover = Some(((t.owner_id, t.id), cu.to_string()));
                            }
                        }
                    } else {
                        pic.set_visible(false);
                    }
                } else {
                    pic.set_visible(false);
                    t2.set_visible(false);
                    t1.set_text(&format!("{}. {prefix}{} — {}", actual_row + 1, t.artist, t.title));
                }
            }
            if let Some((key, url)) = need_cover {
                if let Ok(mut b) = st.try_borrow_mut() {
                    b.request_cover(key, Some(&url), false);
                }
            }
        });
    }

    // Activations
    {
        let st = state.clone();
        pl_lv.connect_activate(move |_, pos| {
            let pi = {
                let b = st.borrow();
                match b.sidebar_rows.get(pos as usize).copied() {
                    Some(SidebarRow::Playlist(pi)) => Some(pi),
                    _ => None,
                }
            };
            if let Some(pi) = pi {
                st.borrow_mut().select_playlist(pi, false);
            }
        });
    }
    {
        let st = state.clone();
        tr_lv.connect_activate(move |_, pos| {
            let idx = st.borrow().filtered_indices.get(pos as usize).copied();
            if let Some(i) = idx {
                let mut b = st.borrow_mut();
                b.consecutive_errors = 0;
                b.play_track_index(i);
            }
        });
    }
    {
        let st = state.clone();
        vk_lv.connect_activate(move |_, pos| {
            let tr = st.borrow().vk_search_tracks.get(pos as usize).cloned();
            if let Some(t) = tr {
                st.borrow_mut().play_external_track(t);
            }
        });
    }
    {
        let st = state.clone();
        q_lv.connect_activate(move |_, pos| {
            let actual = {
                let b = st.borrow();
                b.queue_filter_rows
                    .as_ref()
                    .and_then(|v| v.get(pos as usize).copied())
                    .unwrap_or(pos as usize)
            };
            st.borrow_mut().play_from_queue_row(actual);
        });
    }

    // Right-click on track header -> toggle `#` and `Time` columns
    {
        let st = state.clone();
        let hdr_lbl = state.borrow().w.tr_hdr.clone();
        let g = GestureClick::builder().button(3).build();
        let hdr_cl = hdr_lbl.clone();
        g.connect_pressed(move |_, _, x, y| {
            let pop = Popover::new();
            pop.set_parent(&hdr_cl);
            pop.connect_closed(|p| p.unparent());
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            let bx = GtkBox::new(Orientation::Vertical, 2);
            let (en, sn, stime) = {
                let b = st.borrow();
                (b.cfg.english, b.cfg.show_col_num, b.cfg.show_col_time)
            };
            let s = i18n::tr(en);
            let st1 = st.clone();
            add_menu_item(
                &bx,
                &pop,
                if sn { "✓ #" } else { "   #" },
                move || {
                    let mut b = st1.borrow_mut();
                    b.cfg.show_col_num = !b.cfg.show_col_num;
                    config::save_config(&b.cfg);
                    b.dirty_tr_model = true;
                    b.schedule_model_flush();
                },
            );
            let st2 = st.clone();
            let t_lbl = if stime {
                format!("✓ {}", s.col_time)
            } else {
                format!("   {}", s.col_time)
            };
            add_menu_item(&bx, &pop, &t_lbl, move || {
                let mut b = st2.borrow_mut();
                b.cfg.show_col_time = !b.cfg.show_col_time;
                config::save_config(&b.cfg);
                b.dirty_tr_model = true;
                b.schedule_model_flush();
            });
            pop.set_child(Some(&bx));
            pop.popup();
        });
        hdr_lbl.add_controller(g);
    }

    // Right-click on player bar (Save MP3, Shuffle all, Mini/Full)
    {
        let st = state.clone();
        let g = GestureClick::builder().button(3).build();
        let bar_cl = player_bar.clone();
        g.connect_pressed(move |_, _, x, y| {
            let pop = Popover::new();
            pop.set_parent(&bar_cl);
            pop.connect_closed(|p| p.unparent());
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            let bx = GtkBox::new(Orientation::Vertical, 2);
            let (en, has_tr) = {
                let b = st.borrow();
                (b.cfg.english, b.active_track().is_some())
            };
            let s = i18n::tr(en);
            if has_tr {
                let st1 = st.clone();
                add_menu_item(&bx, &pop, s.menu_save_mp3, move || st1.borrow().save_current_mp3());
                add_menu_sep(&bx);
            }
            let st2 = st.clone();
            add_menu_item(&bx, &pop, s.shuffle_all, move || st2.borrow_mut().shuffle_all_and_play());
            let st3 = st.clone();
            add_menu_item(&bx, &pop, s.menu_mini, move || st3.borrow_mut().toggle_mini_mode());
            pop.set_child(Some(&bx));
            pop.popup();
        });
        player_bar.add_controller(g);
    }

    // Top controls
    {
        let st = state.clone();
        btn_shuffle_all.connect_clicked(move |_| st.borrow_mut().shuffle_all_and_play());
    }
    {
        let st = state.clone();
        btn_refresh.connect_clicked(move |_| {
            let mut b = st.borrow_mut();
            let pi = b.active_playlist_idx;
            b.select_playlist(pi, true);
        });
    }
    {
        let st = state.clone();
        edit_search.connect_changed(move |e| {
            let Ok(mut b) = st.try_borrow_mut() else {
                return;
            };
            b.rebuild_filter();
            let txt = e.text().to_string();
            if !txt.trim().is_empty() {
                b.vk_search_pending_query = txt;
                b.vk_search_debounce_ticks = 3;
            }
        });
    }
    {
        let st = state.clone();
        edit_search.connect_activate(move |e| {
            let txt = e.text().to_string();
            let mut b = st.borrow_mut();
            b.vk_search_debounce_ticks = 0;
            b.trigger_vk_search(txt);
        });
    }
    {
        let st = state.clone();
        edit_q_search.connect_changed(move |_| {
            if let Ok(mut b) = st.try_borrow_mut() {
                b.rebuild_queue_filter();
            }
        });
    }

    // Bottom controls
    {
        let st = state.clone();
        btn_prev.connect_clicked(move |_| st.borrow_mut().play_prev());
    }
    {
        let st = state.clone();
        btn_play.connect_clicked(move |_| st.borrow_mut().toggle_play_pause());
    }
    {
        let st = state.clone();
        btn_next.connect_clicked(move |_| st.borrow_mut().play_next(true));
    }
    {
        let st = state.clone();
        btn_shuffle.connect_clicked(move |btn| {
            let mut b = st.borrow_mut();
            b.cfg.shuffle = !b.cfg.shuffle;
            config::save_config(&b.cfg);
            if b.cfg.shuffle {
                btn.add_css_class("vk-btn-accent");
            } else {
                btn.remove_css_class("vk-btn-accent");
            }
            if let Some(cur) = b.queue.current() {
                let app = &mut *b;
                app.queue
                    .rebuild_auto(&app.filtered_indices, app.cfg.shuffle, Some(cur));
                app.prefetched_for_gen = 0;
                app.rebuild_queue_filter();
            }
            let pl = b.is_playing();
            b.sync_integrations(pl);
        });
    }
    {
        let st = state.clone();
        btn_repeat.connect_clicked(move |btn| {
            let mut b = st.borrow_mut();
            b.cfg.repeat_mode = b.cfg.repeat_mode.cycle();
            b.prefetched_for_gen = 0;
            config::save_config(&b.cfg);
            match b.cfg.repeat_mode {
                config::RepeatMode::Off => {
                    btn.set_label("🔁");
                    btn.remove_css_class("vk-btn-accent");
                }
                config::RepeatMode::All => {
                    btn.set_label("🔁");
                    btn.add_css_class("vk-btn-accent");
                }
                config::RepeatMode::One => {
                    btn.set_label("🔂");
                    btn.add_css_class("vk-btn-accent");
                }
            }
            let pl = b.is_playing();
            b.sync_integrations(pl);
        });
    }
    {
        let st = state.clone();
        btn_lib.connect_clicked(move |_| {
            let prep = (|| {
                let b = st.borrow();
                let t = b.active_track()?.clone();
                let c = b.vk_client.clone()?;
                let in_lib = b.user_library_ids.contains(&(t.owner_id, t.id));
                Some((t, c, in_lib, b.ui_queue.clone(), b.w.win.clone(), b.cfg.english))
            })();
            let Some((track, client, in_lib, q, win_cl, en)) = prep else {
                return;
            };
            let run = Rc::new(move || {
                let c = client.clone();
                let t = track.clone();
                let q2 = q.clone();
                let orig = (t.owner_id, t.id);
                thread::spawn(move || {
                    if in_lib {
                        let r = c.delete_track(&t);
                        push_msg(
                            &q2,
                            UiMsg::LibraryActionDone {
                                added: false,
                                orig_key: orig,
                                new_key: None,
                                res: r,
                            },
                        );
                    } else {
                        match c.add_track(&t) {
                            Ok(nk) => push_msg(
                                &q2,
                                UiMsg::LibraryActionDone {
                                    added: true,
                                    orig_key: orig,
                                    new_key: Some(nk),
                                    res: Ok(()),
                                },
                            ),
                            Err(e) => push_msg(
                                &q2,
                                UiMsg::LibraryActionDone {
                                    added: true,
                                    orig_key: orig,
                                    new_key: None,
                                    res: Err(e),
                                },
                            ),
                        }
                    }
                });
            });
            if in_lib {
                let s = i18n::tr(en);
                dialogs::confirm_yes_no(&win_cl, s.confirm_delete_title, s.confirm_delete_prefix, move || run());
            } else {
                run();
            }
        });
    }
    {
        let st = state.clone();
        seek_scale.connect_change_value(move |_, _, val| {
            let mut b = st.borrow_mut();
            if let Some(ref audio) = b.audio {
                let dur_ms = audio.state.duration_ms.load(Ordering::Relaxed);
                if dur_ms > 0 {
                    let target = val.clamp(0.0, 1.0) * dur_ms as f64 / 1000.0;
                    audio.seek(target);
                    if let Some(ref mp) = b.mpris {
                        mp.set_position_us((target * 1000.0).max(0.0) as u64);
                    }
                }
            }
            b.seek_dragging = false;
            glib::Propagation::Proceed
        });
    }
    {
        let st = state.clone();
        vol_scale.connect_value_changed(move |sc| {
            let mut b = st.borrow_mut();
            let v = sc.value().clamp(0.0, 1.0) as f32;
            b.cfg.volume = v;
            if let Some(ref audio) = b.audio {
                audio.set_volume(v);
            }
        });
    }

    // Settings popover (⚙)
    {
        let st = state.clone();
        let btn_cl = btn_settings.clone();
        btn_settings.connect_clicked(move |_| {
            let pop = Popover::new();
            pop.set_parent(&btn_cl);
            pop.connect_closed(|p| p.unparent());
            let bx = GtkBox::new(Orientation::Vertical, 2);
            let (en, drpc, lb_on, lb_tok, vkb, two, cov, rem) = {
                let b = st.borrow();
                (
                    b.cfg.english,
                    b.cfg.discord_rpc,
                    b.cfg.listenbrainz && b.lb_has_token,
                    b.lb_has_token,
                    b.cfg.vk_broadcast,
                    b.cfg.two_line_lists,
                    b.cfg.two_line_lists && b.cfg.show_list_covers,
                    b.cfg.remember_window_size,
                )
            };
            let s = i18n::tr(en);
            let chk = |on: bool, txt: &str| {
                if on {
                    format!("✓ {txt}")
                } else {
                    format!("   {txt}")
                }
            };

            let st1 = st.clone();
            add_menu_item(&bx, &pop, &chk(drpc, s.menu_discord), move || {
                let mut b = st1.borrow_mut();
                b.cfg.discord_rpc = !b.cfg.discord_rpc;
                config::save_config(&b.cfg);
                let pl = b.is_playing();
                b.sync_integrations(pl);
            });

            let st2 = st.clone();
            add_menu_item(&bx, &pop, &chk(lb_on, s.menu_listenbrainz), move || {
                let open_dlg = {
                    let mut b = st2.borrow_mut();
                    if b.cfg.listenbrainz && b.lb_has_token {
                        b.cfg.listenbrainz = false;
                        b.listenbrainz.reset();
                        b.last_lb_now_key = (0, 0, 0);
                        b.lb_last_tick = None;
                        config::save_config(&b.cfg);
                        let m = i18n::tr(b.cfg.english).lb_removed.to_string();
                        b.show_toast(m);
                        None
                    } else if b.lb_has_token {
                        if let Some(tok) = config::load_listenbrainz_token() {
                            b.listenbrainz.set_token(Some(tok));
                        }
                        b.cfg.listenbrainz = true;
                        config::save_config(&b.cfg);
                        let pl = b.is_playing();
                        b.sync_integrations(pl);
                        let m = i18n::tr(b.cfg.english).lb_connected.to_string();
                        b.show_toast(m);
                        None
                    } else {
                        Some((b.w.win.clone(), b.cfg.english, false))
                    }
                };
                if let Some((win_cl, en_cl, has_t)) = open_dlg {
                    let st_cb = st2.clone();
                    dialogs::show_listenbrainz_dialog(
                        &win_cl,
                        en_cl,
                        has_t,
                        Rc::new(move |act| apply_lb_action(&st_cb, act)),
                    );
                }
            });

            if lb_on && lb_tok {
                let st2b = st.clone();
                add_menu_item(&bx, &pop, s.menu_listenbrainz_token, move || {
                    let (win_cl, en_cl, has_t) = {
                        let b = st2b.borrow();
                        (b.w.win.clone(), b.cfg.english, b.lb_has_token)
                    };
                    let st_cb = st2b.clone();
                    dialogs::show_listenbrainz_dialog(
                        &win_cl,
                        en_cl,
                        has_t,
                        Rc::new(move |act| apply_lb_action(&st_cb, act)),
                    );
                });
            }

            let st3 = st.clone();
            add_menu_item(&bx, &pop, &chk(vkb, s.menu_vk_broadcast), move || {
                let mut b = st3.borrow_mut();
                b.cfg.vk_broadcast = !b.cfg.vk_broadcast;
                config::save_config(&b.cfg);
                let pl = b.is_playing();
                b.sync_integrations(pl);
            });

            let st4 = st.clone();
            add_menu_item(&bx, &pop, &chk(two, s.menu_two_line_lists), move || {
                let mut b = st4.borrow_mut();
                b.cfg.two_line_lists = !b.cfg.two_line_lists;
                config::save_config(&b.cfg);
                b.apply_language();
                b.dirty_tr_model = true;
                b.rebuild_queue_filter();
            });

            let st5 = st.clone();
            add_menu_item(&bx, &pop, &chk(cov, s.menu_list_covers), move || {
                let mut b = st5.borrow_mut();
                b.cfg.show_list_covers = !b.cfg.show_list_covers;
                if b.cfg.show_list_covers && !b.cfg.two_line_lists {
                    b.cfg.two_line_lists = true;
                }
                config::save_config(&b.cfg);
                b.apply_language();
                b.dirty_tr_model = true;
                b.rebuild_queue_filter();
            });

            let (all_ram, ram_lbl) = {
                let b = st.borrow();
                let on = b.cfg.all_covers_in_ram && b.cfg.two_line_lists && b.cfg.show_list_covers;
                let list_bytes = (cover::LIST_PX * cover::LIST_PX * 4) as f64;
                let mb = if on {
                    (b.cover_cache.len() as f64 * list_bytes) / (1024.0 * 1024.0)
                } else {
                    (b.all_tracks.len() as f64 * list_bytes) / (1024.0 * 1024.0)
                };
                let lbl = if b.cfg.english {
                    if on {
                        format!("All covers in RAM ({mb:.1} MB)")
                    } else {
                        format!("All covers in RAM (+~{mb:.1} MB)")
                    }
                } else if on {
                    format!("Все обложки в ОЗУ ({mb:.1} МБ)")
                } else {
                    format!("Все обложки в ОЗУ (+~{mb:.1} МБ)")
                };
                (on, lbl)
            };
            let st5b = st.clone();
            add_menu_item(&bx, &pop, &chk(all_ram, &ram_lbl), move || {
                let mut b = st5b.borrow_mut();
                b.cfg.all_covers_in_ram = !b.cfg.all_covers_in_ram;
                if b.cfg.all_covers_in_ram {
                    b.cfg.two_line_lists = true;
                    b.cfg.show_list_covers = true;
                } else if b.cover_cache.len() > 512 {
                    let drop_n = b.cover_cache.len() - 512;
                    let drop_keys: Vec<(i64, i64)> =
                        b.cover_cache.keys().copied().take(drop_n).collect();
                    for dk in drop_keys {
                        b.cover_cache.remove(&dk);
                    }
                }
                config::save_config(&b.cfg);
                b.dirty_tr_model = true;
                b.rebuild_queue_filter();
            });

            let st6 = st.clone();
            add_menu_item(&bx, &pop, &chk(rem, s.menu_remember_size), move || {
                let mut b = st6.borrow_mut();
                b.cfg.remember_window_size = !b.cfg.remember_window_size;
                config::save_config(&b.cfg);
            });

            let st7 = st.clone();
            add_menu_item(&bx, &pop, &chk(en, s.menu_lang), move || {
                let mut b = st7.borrow_mut();
                b.cfg.english = !b.cfg.english;
                config::save_config(&b.cfg);
                b.apply_language();
                b.rebuild_sidebar();
            });

            add_menu_sep(&bx);

            let st8 = st.clone();
            add_menu_item(&bx, &pop, s.menu_relogin, move || {
                let (win_cl, en_cl) = {
                    let b = st8.borrow();
                    (b.w.win.clone(), b.cfg.english)
                };
                let st_cb = st8.clone();
                dialogs::show_qr_login_dialog(
                    &win_cl,
                    en_cl,
                    Rc::new(move |sess| st_cb.borrow_mut().set_session_and_reload(sess)),
                );
            });

            let st9 = st.clone();
            add_menu_item(&bx, &pop, s.menu_logout, move || {
                let (ed_s, ed_q) = {
                    let mut b = st9.borrow_mut();
                    if let Some(ref a) = b.audio {
                        a.stop();
                    }
                    if b.last_broadcast_key.2 {
                        b.last_broadcast_key = (0, 0, false);
                        if let Some(c) = b.vk_client.clone() {
                            thread::spawn(move || c.clear_broadcast_once());
                        }
                    }
                    // Bump cache_epoch BEFORE wiping disk cache so in-flight cover workers cannot recreate files.
                    b.cache_epoch.fetch_add(1, Ordering::SeqCst);
                    b.discord.disconnect();
                    b.listenbrainz.reset();
                    b.playlist_load_gen = b.playlist_load_gen.wrapping_add(1);
                    b.vk_search_gen = b.vk_search_gen.wrapping_add(1);
                    b.play_request_id = b.play_request_id.wrapping_add(1);
                    b.active_req_atomic.store(b.play_request_id, Ordering::Relaxed);
                    b.current_generation = 0;
                    b.audio_track_key = None;
                    b.current_external_track = None;
                    b.pending_resume_ms = None;
                    b.prefetched_for_gen = 0;
                    b.retried_current_track = false;
                    b.consecutive_errors = 0;
                    b.session_restored = false;
                    b.active_playlist_idx = 0;
                    b.status_override = None;
                    b.status_clear_ticks = 0;
                    b.last_time_text.clear();
                    b.cfg.last_track_owner_id = 0;
                    b.cfg.last_track_id = 0;
                    b.cfg.last_position_ms = 0;
                    config::save_config(&b.cfg);
                    b.vk_search_pending_query.clear();
                    b.vk_search_debounce_ticks = 0;
                    b.vk_search_tracks.clear();
                    b.user_library_ids.clear();
                    b.last_playlist_sync.clear();
                    b.cover_cache.clear();
                    b.cover_inflight.clear();
                    b.cover_missing.clear();
                    b.cover_pending.clear();
                    b.cover_pending_set.clear();
                    b.last_discord_key = (0, 0, false);
                    b.last_lb_now_key = (0, 0, 0);
                    b.lb_play_gen = 0;
                    b.lb_played_ms = 0;
                    b.lb_last_tick = None;
                    b.lb_scrobbled_gen = 0;
                    b.stats_started_gen = 0;
                    b.stats_reported_gen = 0;
                    b.w.player_cover.set_paintable(None::<&gdk::MemoryTexture>);
                    b.w.lbl_now_title
                        .set_text(i18n::tr(b.cfg.english).nothing_playing);
                    b.w.lbl_time.set_text("0:00 / 0:00");
                    b.w.seek_scale.set_value(0.0);
                    b.w.vk_box.set_visible(false);
                    config::clear_session();
                    cache::clear_all();
                    b.session = None;
                    b.vk_client = None;
                    b.playlists.clear();
                    b.all_tracks = Arc::from([]);
                    b.filtered_indices.clear();
                    b.filtered_cover_rows.clear();
                    b.queue.clear_all();
                    b.queue_filter_rows = None;
                    b.rebuild_sidebar();
                    b.dirty_tr_model = true;
                    b.dirty_vk_model = true;
                    b.rebuild_queue_filter();
                    b.refresh_status();
                    b.refresh_lib_button();
                    b.refresh_play_button();
                    b.sync_integrations(false);
                    (b.w.edit_search.clone(), b.w.edit_q_search.clone())
                };
                ed_s.set_text("");
                ed_q.set_text("");
            });

            let st10 = st.clone();
            add_menu_item(&bx, &pop, s.menu_check_update, move || {
                let q = st10.borrow().ui_queue.clone();
                thread::spawn(move || {
                    let res = vk_api::check_github_update(env!("CARGO_PKG_VERSION"));
                    push_msg(&q, UiMsg::UpdateChecked(res, false));
                });
            });

            pop.set_child(Some(&bx));
            pop.popup();
        });
    }

    // Save state cleanly on exit
    {
        let st = state.clone();
        win.connect_close_request(move |_| {
            let mut b = st.borrow_mut();
            b.save_state();
            if let Some(ref a) = b.audio {
                a.stop();
            }
            b.discord.disconnect();
            let rx_opt = if b.last_broadcast_key.2 {
                b.last_broadcast_key = (0, 0, false);
                b.vk_client.clone().map(|c| {
                    let (tx, rx) = std::sync::mpsc::channel::<()>();
                    thread::spawn(move || {
                        c.clear_broadcast_once();
                        let _ = tx.send(());
                    });
                    rx
                })
            } else {
                None
            };
            drop(b);
            if let Some(rx) = rx_opt {
                let _ = rx.recv_timeout(Duration::from_millis(250));
            }
            glib::Propagation::Proceed
        });
    }

    // 250ms UI tick loop
    {
        let st = state.clone();
        glib::timeout_add_local(Duration::from_millis(250), move || {
            st.borrow_mut().on_tick();
            glib::ControlFlow::Continue
        });
    }

    // Kick off initial data load + silent update check + background cover cleanup
    {
        let mut b = state.borrow_mut();
        if !b.playlists.is_empty() {
            b.rebuild_sidebar();
            b.select_playlist(0, false);
        }
        if let Some(client) = b.vk_client.clone() {
            b.load_playlists_async(client);
        }
        let q_upd = b.ui_queue.clone();
        thread::spawn(move || {
            cache::prune_unused_covers();
            let res = vk_api::check_github_update(env!("CARGO_PKG_VERSION"));
            if matches!(res, Ok(Some(_))) {
                push_msg(&q_upd, UiMsg::UpdateChecked(res, true));
            }
        });
    }

    win.present();

    // If no saved session, open QR login immediately
    let need_login = state.borrow().vk_client.is_none();
    if need_login {
        let st_cb = state.clone();
        let en = state.borrow().cfg.english;
        dialogs::show_qr_login_dialog(
            &win,
            en,
            Rc::new(move |sess| st_cb.borrow_mut().set_session_and_reload(sess)),
        );
    }
}

fn apply_lb_action(st: &Rc<RefCell<LinuxApp>>, act: LbAction) {
    let mut b = st.borrow_mut();
    match act {
        LbAction::Save(token, user) => {
            if let Err(e) = config::save_listenbrainz_token(&token) {
                b.show_toast(e);
                return;
            }
            b.listenbrainz.set_token(Some(token));
            b.lb_has_token = true;
            b.cfg.listenbrainz = true;
            b.last_lb_now_key = (0, 0, 0);
            b.lb_play_gen = 0;
            b.lb_played_ms = 0;
            b.lb_last_tick = None;
            config::save_config(&b.cfg);
            let pl = b.is_playing();
            b.sync_integrations(pl);
            let prefix = i18n::tr(b.cfg.english).lb_connected;
            b.show_toast(format!("{prefix}: {user}"));
        }
        LbAction::Remove => {
            config::clear_listenbrainz_token();
            b.listenbrainz.set_token(None);
            b.lb_has_token = false;
            b.cfg.listenbrainz = false;
            b.last_lb_now_key = (0, 0, 0);
            b.lb_last_tick = None;
            config::save_config(&b.cfg);
            let m = i18n::tr(b.cfg.english).lb_removed.to_string();
            b.show_toast(m);
        }
    }
}
