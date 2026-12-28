//! Direct lock-free VK audio client (`vk.ru` / `m.vk.ru`), zero album covers, compact `Box<str>` tracks.

use crate::config::SessionData;
use crate::vk_decoder::decode_audio_url;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use ureq::tls::{TlsConfig, TlsProvider};

pub const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Compact track representation (`Box<str>` avoids `String` capacity overhead across 3,000+ tracks).
#[derive(Clone, Debug)]
pub struct Track {
    pub id: i64,
    pub owner_id: i64,
    pub duration: u32,
    pub title: Box<str>,
    pub artist: Box<str>,
    pub full_id: Box<str>,
    pub initial_url: Option<Box<str>>,
}

impl Track {
    pub fn display_name(&self) -> String {
        format!("{} — {}", self.artist, self.title)
    }

    pub fn duration_str(&self) -> String {
        format!("{}:{:02}", self.duration / 60, self.duration % 60)
    }
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: i64, // -1 for "Вся музыка"
    pub owner_id: i64,
    pub access_hash: Box<str>,
    pub title: Box<str>,
}

pub fn build_http_agent(timeout_secs: u64, follow_redirects: bool) -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    let mut b = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .http_status_as_error(false);
    if !follow_redirects {
        b = b.max_redirects(0);
    }
    b.build().into()
}

/// Long progressive stream agent: NO global or recv_body deadline (ureq 3.x recv_body is total-body!).
pub fn build_streaming_http_agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(None)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(12)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Short-request agent for HLS `.m3u8` / AES keys / ~6s `.ts` segments (15s cap prevents stalled sockets).
pub fn build_segment_http_agent() -> ureq::Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(15)))
        .timeout_connect(Some(Duration::from_secs(8)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Reads an HTTP body and decodes UTF-8 or Windows-1251 (`al_audio.php` returns CP1251 JSON).
fn read_vk_body_text(resp: ureq::http::Response<ureq::Body>) -> Result<String, String> {
    let is_cp1251 = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.to_ascii_lowercase().contains("1251"));

    let mut bytes = Vec::new();
    resp.into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Read body: {e}"))?;

    if is_cp1251 {
        return Ok(decode_cp1251(&bytes));
    }
    match String::from_utf8(bytes) {
        Ok(s) => Ok(s),
        Err(e) => Ok(decode_cp1251(e.as_bytes())),
    }
}

fn decode_cp1251(bytes: &[u8]) -> String {
    const TABLE: [char; 128] = [
        '\u{0402}', '\u{0403}', '\u{201A}', '\u{0453}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
        '\u{20AC}', '\u{2030}', '\u{0409}', '\u{2039}', '\u{040A}', '\u{040C}', '\u{040B}', '\u{040F}',
        '\u{0452}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
        '\u{0098}', '\u{2122}', '\u{0459}', '\u{203A}', '\u{045A}', '\u{045C}', '\u{045B}', '\u{045F}',
        '\u{00A0}', '\u{040E}', '\u{045E}', '\u{0408}', '\u{00A4}', '\u{0490}', '\u{00A6}', '\u{00A7}',
        '\u{0401}', '\u{00A9}', '\u{0404}', '\u{00AB}', '\u{00AC}', '\u{00AD}', '\u{00AE}', '\u{0407}',
        '\u{00B0}', '\u{00B1}', '\u{0406}', '\u{0456}', '\u{0491}', '\u{00B5}', '\u{00B6}', '\u{00B7}',
        '\u{0451}', '\u{2116}', '\u{0454}', '\u{00BB}', '\u{0458}', '\u{0405}', '\u{0455}', '\u{0457}',
        'А', 'Б', 'В', 'Г', 'Д', 'Е', 'Ж', 'З', 'И', 'Й', 'К', 'Л', 'М', 'Н', 'О', 'П',
        'Р', 'С', 'Т', 'У', 'Ф', 'Х', 'Ц', 'Ч', 'Ш', 'Щ', 'Ъ', 'Ы', 'Ь', 'Э', 'Ю', 'Я',
        'а', 'б', 'в', 'г', 'д', 'е', 'ж', 'з', 'и', 'й', 'к', 'л', 'м', 'н', 'о', 'п',
        'р', 'с', 'т', 'у', 'ф', 'х', 'ц', 'ч', 'ш', 'щ', 'ъ', 'ы', 'ь', 'э', 'ю', 'я',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        out.push(if b < 0x80 {
            b as char
        } else {
            TABLE[(b - 0x80) as usize]
        });
    }
    out
}

pub struct VkClient {
    agent: ureq::Agent,
    no_redirect_agent: ureq::Agent,
    cookie_header: String,
    user_agent: String,
    user_id: AtomicI64,
    preferred_reload: AtomicUsize,
    url_cache: Mutex<HashMap<(i64, i64), (String, Instant)>>,
}

impl VkClient {
    pub fn new(session: &SessionData) -> Self {
        let ua = if session.user_agent.is_empty() {
            DESKTOP_UA.to_string()
        } else {
            session.user_agent.clone()
        };
        Self {
            agent: build_http_agent(20, true),
            no_redirect_agent: build_http_agent(15, false),
            cookie_header: session.cookie_header(),
            user_agent: ua,
            user_id: AtomicI64::new(session.user_id),
            preferred_reload: AtomicUsize::new(0),
            url_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn user_id(&self) -> i64 {
        self.user_id.load(Ordering::Relaxed)
    }

    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    pub fn cookie_header(&self) -> &str {
        &self.cookie_header
    }

    /// Auto-detects the logged-in account's `user_id` directly from `vk.ru` (zero hardcoded IDs).
    pub fn ensure_user_id(&self) -> Result<i64, String> {
        let cur = self.user_id();
        if cur > 0 {
            return Ok(cur);
        }

        let mut diag = Vec::new();
        for probe in ["https://vk.ru/audio", "https://m.vk.ru/audio"] {
            match self
                .no_redirect_agent
                .get(probe)
                .header("User-Agent", &self.user_agent)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .call()
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
                    {
                        if let Some(uid) = extract_audios_id_from_str(loc) {
                            self.user_id.store(uid, Ordering::Relaxed);
                            return Ok(uid);
                        }
                        diag.push(format!("{probe}: HTTP {status} -> {loc}"));
                    } else if let Ok(body) = read_vk_body_text(resp) {
                        if let Some(uid) = extract_user_id_from_html(&body) {
                            self.user_id.store(uid, Ordering::Relaxed);
                            return Ok(uid);
                        }
                        diag.push(format!("{probe}: HTTP {status}, len={}", body.len()));
                    }
                }
                Err(e) => diag.push(format!("{probe}: {e}")),
            }
        }

        for url in ["https://vk.ru/feed", "https://m.vk.ru/feed"] {
            match self
                .agent
                .get(url)
                .header("User-Agent", &self.user_agent)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .call()
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    match read_vk_body_text(resp) {
                        Ok(body) => {
                            if let Some(uid) = extract_user_id_from_html(&body) {
                                self.user_id.store(uid, Ordering::Relaxed);
                                return Ok(uid);
                            }
                            diag.push(format!("{url}: HTTP {status}, len={}", body.len()));
                        }
                        Err(e) => diag.push(format!("{url} read: {e}")),
                    }
                }
                Err(e) => diag.push(format!("{url}: {e}")),
            }
        }

        Err(format!(
            "ВК не принял сессию (не найден ID аккаунта).\nСкопируйте Copy as cURL из F12 → Network → Doc → F5.\n\nДетали:\n{}",
            diag.join("\n")
        ))
    }

    pub fn load_playlists(&self) -> Result<Vec<Playlist>, String> {
        let uid = self.ensure_user_id()?;
        let mut playlists = vec![Playlist {
            id: -1,
            owner_id: uid,
            access_hash: "".into(),
            title: "Вся музыка".into(),
        }];
        let mut seen: HashSet<(i64, i64)> = HashSet::from([(uid, -1)]);
        let uid_s = uid.to_string();

        for (endpoint, is_al, section_name) in [
            ("https://vk.ru/al_audio.php", true, "playlists"),
            ("https://m.vk.ru/audio", false, "playlists"),
            ("https://vk.ru/al_audio.php", true, "all"),
        ] {
            let mut form = vec![
                ("act", "section"),
                ("claim", "0"),
                ("is_layer", "0"),
                ("owner_id", uid_s.as_str()),
                ("section", section_name),
            ];
            if is_al {
                form.push(("al", "1"));
            }
            let origin = if is_al { "https://vk.ru" } else { "https://m.vk.ru" };
            let referer = format!("{origin}/audios{uid}?section={section_name}");

            if let Ok(resp) = self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &referer)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                if let Ok(text) = read_vk_body_text(resp) {
                    if let Ok(val) = parse_vk_json(&text) {
                        let mut found = Vec::new();
                        collect_playlists_from_json(&val, &mut found);
                        for pl in found {
                            if seen.insert((pl.owner_id, pl.id)) {
                                playlists.push(pl);
                            }
                        }
                        let mut html_chunks = Vec::new();
                        collect_large_strings(&val, &mut html_chunks);
                        for html in html_chunks {
                            for pl in parse_playlists_from_any_html(html) {
                                if seen.insert((pl.owner_id, pl.id)) {
                                    playlists.push(pl);
                                }
                            }
                        }
                    } else {
                        for pl in parse_playlists_from_any_html(&text) {
                            if seen.insert((pl.owner_id, pl.id)) {
                                playlists.push(pl);
                            }
                        }
                    }
                }
            }
            if playlists.len() > 1 && section_name == "playlists" {
                break;
            }
        }

        if playlists.len() == 1 {
            for url in [
                format!("https://m.vk.ru/audios{uid}?section=playlists"),
                format!("https://vk.ru/audios{uid}?section=playlists"),
            ] {
                if let Ok(resp) = self
                    .agent
                    .get(&url)
                    .header("User-Agent", &self.user_agent)
                    .header("Accept-Language", "ru-RU,ru;q=0.9")
                    .header("Cookie", &self.cookie_header)
                    .call()
                {
                    if let Ok(html) = read_vk_body_text(resp) {
                        for pl in parse_playlists_from_any_html(&html) {
                            if seen.insert((pl.owner_id, pl.id)) {
                                playlists.push(pl);
                            }
                        }
                    }
                }
                if playlists.len() > 1 {
                    break;
                }
            }
        }

        Ok(playlists)
    }

    pub fn load_playlist_tracks<F>(
        &self,
        playlist: &Playlist,
        mut on_progress: F,
    ) -> Result<Vec<Track>, String>
    where
        F: FnMut(usize),
    {
        let uid = self.ensure_user_id()?;
        let owner_id = if playlist.owner_id != 0 {
            playlist.owner_id
        } else {
            uid
        };

        match self.load_section_paginated(
            owner_id,
            playlist.id,
            &playlist.access_hash,
            false,
            &mut on_progress,
        ) {
            Ok(tracks) if !tracks.is_empty() => Ok(tracks),
            mobile_res => match self.load_section_paginated(
                owner_id,
                playlist.id,
                &playlist.access_hash,
                true,
                &mut on_progress,
            ) {
                Ok(tracks) if !tracks.is_empty() => Ok(tracks),
                desktop_res => match (mobile_res, desktop_res) {
                    (Err(me), Err(de)) => Err(format!("m.vk.ru: {me}\nvk.ru: {de}")),
                    (_, Err(de)) => Err(de),
                    (m, _) => m,
                },
            },
        }
    }

    fn load_section_paginated<F>(
        &self,
        owner_id: i64,
        playlist_id: i64,
        access_hash: &str,
        desktop: bool,
        on_progress: &mut F,
    ) -> Result<Vec<Track>, String>
    where
        F: FnMut(usize),
    {
        let (endpoint, origin, referer) = if desktop {
            (
                "https://vk.ru/al_audio.php",
                "https://vk.ru",
                format!("https://vk.ru/audios{owner_id}?section=all"),
            )
        } else {
            (
                "https://m.vk.ru/audio",
                "https://m.vk.ru",
                format!("https://m.vk.ru/audios{owner_id}"),
            )
        };

        let mut tracks = Vec::new();
        let mut seen: HashSet<(i64, i64)> = HashSet::new();
        let mut offset: usize = 0;
        let owner_s = owner_id.to_string();
        let pl_s = playlist_id.to_string();

        for _ in 0..40 {
            let offset_s = offset.to_string();
            let mut form = vec![
                ("act", "load_section"),
                ("owner_id", owner_s.as_str()),
                ("playlist_id", pl_s.as_str()),
                ("offset", offset_s.as_str()),
                ("type", "playlist"),
                ("access_hash", access_hash),
                ("is_loading_all", "1"),
            ];
            if desktop {
                form.push(("al", "1"));
                form.push(("claim", "0"));
            }

            let resp = self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &referer)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .send_form(form)
                .map_err(|e| format!("Сетевая ошибка ({origin}): {e}"))?;

            let status = resp.status().as_u16();
            let text = read_vk_body_text(resp)?;

            if !desktop
                && (status == 302 || status == 401 || status == 403 || text.contains("login?act="))
            {
                return Err(format!(
                    "HTTP {status} — требуется повторный вход (обновите Cookie)."
                ));
            }

            let val = parse_vk_json(&text).map_err(|e| {
                let snip: String = text.chars().take(120).collect();
                format!("{e} (HTTP {status}: {snip})")
            })?;
            let section = extract_section_obj(&val).ok_or_else(|| {
                let snip: String = text.chars().take(120).collect();
                format!("Нет объекта раздела в ответе ({snip})")
            })?;
            let list = section
                .get("list")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "В ответе нет списка треков.".to_string())?;

            if list.is_empty() {
                break;
            }

            let mut added = 0usize;
            for item in list {
                if let Some(t) = parse_track_tuple(item) {
                    if seen.insert((t.owner_id, t.id)) {
                        tracks.push(t);
                        added += 1;
                    }
                }
            }
            on_progress(tracks.len());

            let has_more = section
                .get("hasMore")
                .map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0))
                .unwrap_or(false);
            if !has_more || added == 0 {
                break;
            }

            let next_offset = section
                .get("nextOffset")
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .map(|n| n as usize)
                .unwrap_or(offset + list.len());
            if next_offset <= offset {
                break;
            }
            offset = next_offset;
            std::thread::sleep(Duration::from_millis(200));
        }

        tracks.shrink_to_fit();
        Ok(tracks)
    }

    pub fn invalidate_cached_url(&self, owner_id: i64, id: i64) {
        if let Ok(mut cache) = self.url_cache.lock() {
            cache.remove(&(owner_id, id));
        }
    }

    pub fn get_cached_url(&self, owner_id: i64, id: i64) -> Option<String> {
        let cache = self.url_cache.lock().ok()?;
        let (url, ts) = cache.get(&(owner_id, id))?;
        (ts.elapsed() < Duration::from_secs(25 * 60)).then(|| url.clone())
    }

    fn put_cached_url(&self, owner_id: i64, id: i64, url: String) {
        if let Ok(mut cache) = self.url_cache.lock() {
            if cache.len() > 128 {
                cache.clear();
            }
            cache.insert((owner_id, id), (url, Instant::now()));
        }
    }

    /// Resolves a single track's streaming URL (caches for 25 min, remembers fastest endpoint).
    pub fn resolve_track(&self, track: &Track) -> Result<String, String> {
        if let Some(cached) = self.get_cached_url(track.owner_id, track.id) {
            return Ok(cached);
        }

        const ENDPOINTS: [(&str, &str, bool); 3] = [
            ("https://m.vk.ru/audio", "reload_audio", false),
            ("https://vk.ru/al_audio.php", "reload_audios", true),
            ("https://vk.ru/al_audio.php", "reload_audio", true),
        ];

        let pref = self.preferred_reload.load(Ordering::Relaxed) % ENDPOINTS.len();
        let order = [pref, (pref + 1) % 3, (pref + 2) % 3];
        let mut last_err = String::new();

        for idx in order {
            let (endpoint, act, is_al) = ENDPOINTS[idx];
            let mut form = vec![("act", act), ("ids", track.full_id.as_ref())];
            if is_al {
                form.push(("al", "1"));
            }

            let origin = if is_al { "https://vk.ru" } else { "https://m.vk.ru" };
            let referer = if is_al {
                format!("https://vk.ru/audios{}?section=all", track.owner_id)
            } else {
                format!("https://m.vk.ru/audios{}", track.owner_id)
            };

            let resp = match self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &referer)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("{endpoint}: {e}");
                    continue;
                }
            };

            let text = match read_vk_body_text(resp) {
                Ok(t) => t,
                Err(e) => {
                    last_err = format!("{endpoint} read: {e}");
                    continue;
                }
            };

            if let Ok(val) = parse_vk_json(&text) {
                let mut pairs = Vec::new();
                extract_all_reloaded_urls(&val, &mut pairs);
                for (oid, aid, raw_url) in pairs {
                    if let Ok(decoded) = decode_audio_url(&raw_url, self.user_id()) {
                        if decoded.starts_with("http://") || decoded.starts_with("https://") {
                            self.put_cached_url(oid, aid, decoded.clone());
                            if oid == track.owner_id && aid == track.id {
                                self.preferred_reload.store(idx, Ordering::Relaxed);
                                return Ok(decoded);
                            }
                        }
                    }
                }
            }
            last_err = format!("Трек недоступен ({endpoint})");
        }

        if let Some(ref init) = track.initial_url {
            let decoded = decode_audio_url(init, self.user_id())?;
            if decoded.starts_with("http://") || decoded.starts_with("https://") {
                self.put_cached_url(track.owner_id, track.id, decoded.clone());
                return Ok(decoded);
            }
        }

        Err(if last_err.is_empty() {
            "Не удалось получить ссылку на аудиопоток.".to_string()
        } else {
            last_err
        })
    }
}

fn collect_large_strings<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
    match val {
        Value::String(s) if s.len() > 80 && (s.contains('<') || s.contains("playlist")) => {
            out.push(s.as_str());
        }
        Value::Array(arr) => arr.iter().for_each(|v| collect_large_strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_large_strings(v, out)),
        _ => {}
    }
}

fn safe_slice(s: &str, start: usize, end: usize) -> &str {
    let len = s.len();
    let mut a = start.min(len);
    while a > 0 && !s.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = end.min(len);
    while b > a && !s.is_char_boundary(b) {
        b -= 1;
    }
    if b < a {
        ""
    } else {
        &s[a..b]
    }
}

fn parse_playlists_from_any_html(html: &str) -> Vec<Playlist> {
    let mut out = Vec::new();
    let mut seen: HashSet<(i64, i64)> = HashSet::new();

    for prefix in [
        "/music/playlist/",
        r"\/music\/playlist\/",
        "/music/album/",
        r"\/music\/album\/",
        "audio_playlist",
    ] {
        let mut from = 0usize;
        while let Some(rel) = html[from..].find(prefix) {
            let pos = from + rel;
            from = pos + prefix.len();

            let token: String = safe_slice(html, from, from + 120)
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            let parts: Vec<&str> = token.split('_').collect();
            if parts.len() < 2 {
                continue;
            }
            let (Ok(owner_id), Ok(id)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) else {
                continue;
            };
            if id <= 0 || !seen.insert((owner_id, id)) {
                continue;
            }

            let mut access_hash = parts.get(2).copied().unwrap_or("").to_string();
            let window = safe_slice(html, pos.saturating_sub(250), pos + 1400);
            let forward = safe_slice(html, pos, pos + 1400);
            if access_hash.is_empty() {
                if let Some(ah_pos) = window.find("access_hash=") {
                    access_hash = window[ah_pos + 12..]
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                }
            }

            let title = extract_playlist_title_near(forward)
                .unwrap_or_else(|| format!("Плейлист #{id}"));
            out.push(Playlist {
                id,
                owner_id,
                access_hash: access_hash.into_boxed_str(),
                title: title.into_boxed_str(),
            });
        }
    }

    let mut from = 0usize;
    while let Some(rel) = html[from..].find("showAudioPlaylist(") {
        let pos = from + rel;
        from = pos + 18;
        let args = safe_slice(html, from, from + 100);
        let Some(end) = args.find(')') else {
            continue;
        };
        let parts: Vec<&str> = args[..end].split(',').map(str::trim).collect();
        if parts.len() < 2 {
            continue;
        }
        let (Ok(owner_id), Ok(id)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) else {
            continue;
        };
        if id <= 0 || !seen.insert((owner_id, id)) {
            continue;
        }
        let access_hash = parts
            .get(2)
            .map(|s| {
                s.trim_matches(|c| c == '\'' || c == '"' || c == ' ')
                    .replace("&#39;", "")
                    .replace("&apos;", "")
            })
            .unwrap_or_default();
        let title = extract_playlist_title_near(safe_slice(html, pos, pos + 1200))
            .unwrap_or_else(|| format!("Плейлист #{id}"));
        out.push(Playlist {
            id,
            owner_id,
            access_hash: access_hash.into_boxed_str(),
            title: title.into_boxed_str(),
        });
    }

    for hash_key in ["\"access_hash\":\"", "\"accessHash\":\"", "\"access_key\":\""] {
        let mut from = 0usize;
        while let Some(rel) = html[from..].find(hash_key) {
            let pos = from + rel;
            from = pos + hash_key.len();

            let val_slice = safe_slice(html, from, from + 80);
            let Some(q_end) = val_slice.find('"') else {
                continue;
            };
            let access_hash = &val_slice[..q_end];

            let win_start = pos.saturating_sub(1000);
            let obj_win = safe_slice(html, win_start, pos + 600);
            let rel_pos = pos - win_start;
            let obj_start = safe_slice(obj_win, 0, rel_pos).rfind('{').unwrap_or(0);
            let obj_end = safe_slice(obj_win, rel_pos, obj_win.len())
                .find('}')
                .map(|i| rel_pos + i + 1)
                .unwrap_or(obj_win.len());
            let obj_str = safe_slice(obj_win, obj_start, obj_end);

            if obj_str.contains("\"duration\":") && obj_str.contains("\"artist\":") {
                continue;
            }
            let id = extract_json_int_field(obj_str, "\"id\":")
                .or_else(|| extract_json_int_field(obj_str, "\"playlist_id\":"));
            let owner_id = extract_json_int_field(obj_str, "\"owner_id\":")
                .or_else(|| extract_json_int_field(obj_str, "\"ownerId\":"));
            let title = extract_json_str_field(obj_str, "\"title\":\"");

            if let (Some(id), Some(owner_id), Some(title)) = (id, owner_id, title) {
                if id > 0 && !title.is_empty() && seen.insert((owner_id, id)) {
                    out.push(Playlist {
                        id,
                        owner_id,
                        access_hash: access_hash.into(),
                        title: clean_html_text(&title).into_boxed_str(),
                    });
                }
            }
        }
    }

    out
}

fn extract_json_int_field(s: &str, key: &str) -> Option<i64> {
    let pos = s.find(key)?;
    let rest = s[pos + key.len()..].trim_start().trim_start_matches('"');
    let digits: String = rest
        .chars()
        .enumerate()
        .take_while(|&(i, c)| c.is_ascii_digit() || (i == 0 && c == '-'))
        .map(|(_, c)| c)
        .collect();
    digits.parse().ok()
}

fn extract_json_str_field(s: &str, key: &str) -> Option<String> {
    let pos = s.find(key)?;
    let mut raw = String::new();
    let mut escaped = false;
    for c in s[pos + key.len()..].chars() {
        if escaped {
            raw.push('\\');
            raw.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' {
            break;
        } else {
            raw.push(c);
        }
    }
    serde_json::from_str::<String>(&format!("\"{raw}\"")).ok()
}

fn extract_playlist_title_near(forward: &str) -> Option<String> {
    for cls in [
        "audio_pl__title",
        "audio_item__title",
        "audioPlaylistsPage__title",
        "audioPlaylistSnippet__title",
        "AudioPlaylistSnippet__title",
        "CatalogBlock__itemTitle",
    ] {
        if let Some(p) = forward.find(cls) {
            if let Some(gt) = forward[p..].find('>') {
                let s = &forward[p + gt + 1..];
                if let Some(lt) = s.find('<') {
                    let t = clean_html_text(&s[..lt]);
                    if !t.is_empty() && t.len() <= 160 {
                        return Some(t);
                    }
                }
            }
        }
    }

    let tag = forward
        .find('>')
        .map(|e| &forward[..e])
        .unwrap_or_else(|| safe_slice(forward, 0, 300));
    for attr in ["aria-label=\"", "title=\""] {
        if let Some(p) = tag.find(attr) {
            let s = &tag[p + attr.len()..];
            if let Some(end) = s.find('"') {
                let t = clean_html_text(&s[..end]);
                if !t.is_empty() && t.len() <= 160 && !t.starts_with("http") {
                    return Some(t);
                }
            }
        }
    }

    if let Some(tag_end) = forward.find('>') {
        let after_gt = &forward[tag_end + 1..];
        if let Some(close_a) = after_gt.find("</a>") {
            let inner = clean_html_text(safe_slice(after_gt, 0, close_a.min(300)));
            if !inner.is_empty() && inner.len() <= 160 {
                return Some(inner);
            }
        }
    }

    None
}

fn json_i64(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn collect_playlists_from_json(val: &Value, out: &mut Vec<Playlist>) {
    match val {
        Value::Object(map) => {
            let id_opt = map
                .get("id")
                .or_else(|| map.get("playlist_id"))
                .and_then(json_i64);
            let owner_opt = map
                .get("owner_id")
                .or_else(|| map.get("ownerId"))
                .and_then(json_i64);
            let title_opt = map.get("title").and_then(|v| v.as_str());

            if let (Some(id), Some(owner_id), Some(title)) = (id_opt, owner_opt, title_opt) {
                let is_track = map.contains_key("duration")
                    && (map.contains_key("artist") || map.contains_key("performer"));
                if id > 0 && !title.trim().is_empty() && !is_track {
                    let access_hash = map
                        .get("access_hash")
                        .or_else(|| map.get("accessHash"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    out.push(Playlist {
                        id,
                        owner_id,
                        access_hash: access_hash.into(),
                        title: clean_html_text(title).into_boxed_str(),
                    });
                }
            }
            for v in map.values() {
                collect_playlists_from_json(v, out);
            }
        }
        Value::Array(arr) => arr
            .iter()
            .for_each(|v| collect_playlists_from_json(v, out)),
        _ => {}
    }
}

fn parse_vk_json(text: &str) -> Result<Value, String> {
    let s = text.trim();
    let s = s.strip_prefix("<!--").unwrap_or(s);
    let s = s.strip_suffix("-->").unwrap_or(s).trim();
    serde_json::from_str(s).map_err(|e| format!("JSON parse error: {e}"))
}

fn extract_section_obj(val: &Value) -> Option<&Value> {
    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        if let Some(obj) = arr
            .iter()
            .find(|item| item.is_object() && item.get("list").is_some())
        {
            return Some(obj);
        }
    }
    if let Some(inner) = val
        .get("payload")
        .and_then(|v| v.as_array())
        .and_then(|p| p.get(1))
    {
        if let Some(obj) = find_object_with_key(inner, "list") {
            return Some(obj);
        }
    }
    find_object_with_key(val, "list")
}

fn find_object_with_key<'a>(val: &'a Value, key: &str) -> Option<&'a Value> {
    match val {
        Value::Object(map) => {
            if map.contains_key(key) {
                return Some(val);
            }
            map.values().find_map(|v| find_object_with_key(v, key))
        }
        Value::Array(arr) => arr.iter().find_map(|v| find_object_with_key(v, key)),
        _ => None,
    }
}

fn extract_all_reloaded_urls(v: &Value, out: &mut Vec<(i64, i64, String)>) {
    if let Some(arr) = v.as_array() {
        if arr.len() >= 6
            && arr[0].is_i64()
            && arr[1].is_i64()
            && arr[2].is_string()
            && arr[3].is_string()
            && arr[4].is_string()
        {
            let aid = arr[0].as_i64().unwrap_or(0);
            let oid = arr[1].as_i64().unwrap_or(0);
            let u = arr[2].as_str().unwrap_or("");
            if !u.is_empty() {
                out.push((oid, aid, u.to_string()));
                return;
            }
        }
        for item in arr {
            extract_all_reloaded_urls(item, out);
        }
    } else if let Some(map) = v.as_object() {
        for item in map.values() {
            extract_all_reloaded_urls(item, out);
        }
    }
}

fn parse_track_tuple(item: &Value) -> Option<Track> {
    let arr = item.as_array()?;
    if arr.len() < 6 {
        return None;
    }
    let id = arr.first()?.as_i64()?;
    let owner_id = arr.get(1)?.as_i64()?;
    let init_raw = arr.get(2).and_then(|v| v.as_str()).unwrap_or("");
    let initial_url = (!init_raw.is_empty()).then(|| init_raw.into());
    let raw_title = arr.get(3).and_then(|v| v.as_str()).unwrap_or("");
    let raw_artist = arr.get(4).and_then(|v| v.as_str()).unwrap_or("");
    let duration = arr.get(5).and_then(|v| v.as_u64()).unwrap_or(0) as u32;

    let mut title = clean_html_text(raw_title);
    if let Some(sub) = arr.get(16).and_then(|v| v.as_str()) {
        let sub_clean = clean_html_text(sub);
        if !sub_clean.is_empty() && !title.contains(&sub_clean) {
            title.push_str(" (");
            title.push_str(&sub_clean);
            title.push(')');
        }
    }
    let artist = clean_html_text(raw_artist);

    let hashes = arr.get(13).and_then(|v| v.as_str()).unwrap_or("");
    let mut hp = hashes.split('/');
    let action_hash = hp.nth(2).unwrap_or("");
    let url_hash = hp.nth(2).unwrap_or("");
    let full_id = if !action_hash.is_empty() && !url_hash.is_empty() {
        format!("{owner_id}_{id}_{action_hash}_{url_hash}")
    } else {
        format!("{owner_id}_{id}")
    };

    Some(Track {
        id,
        owner_id,
        duration,
        title: title.into_boxed_str(),
        artist: artist.into_boxed_str(),
        full_id: full_id.into_boxed_str(),
        initial_url,
    })
}

fn extract_audios_id_from_str(s: &str) -> Option<i64> {
    let pos = s.find("audios")?;
    let digits: String = s[pos + 6..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<i64>().ok().filter(|&id| id > 0)
}

pub fn extract_user_id_from_html(html: &str) -> Option<i64> {
    if let Some(pos) = html.find("var vk = {") {
        let slice = safe_slice(html, pos, pos + 600);
        for needle in ["\"id\":", "id: ", "id:", "\"uid\":"] {
            if let Some(p2) = slice.find(needle) {
                let digits: String = slice[p2 + needle.len()..]
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(id) = digits.parse::<i64>() {
                    if id > 0 {
                        return Some(id);
                    }
                }
            }
        }
    }
    for needle in ["\"user_id\":", "\"vk_id\":", "\"uid\":", "/audios"] {
        if let Some(pos) = html.find(needle) {
            let digits: String = html[pos + needle.len()..]
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(id) = digits.parse::<i64>() {
                if id > 1000 {
                    return Some(id);
                }
            }
        }
    }
    None
}

pub fn clean_html_text(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => no_tags.push(c),
            _ => {}
        }
    }

    if !no_tags.contains('&') {
        return no_tags.trim().to_string();
    }

    let mut out = String::with_capacity(no_tags.len());
    let chars: Vec<char> = no_tags.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some(semi_rel) = chars[i + 1..].iter().take(12).position(|&c| c == ';') {
                let entity: String = chars[i + 1..i + 1 + semi_rel].iter().collect();
                let decoded = match entity.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "laquo" => Some('«'),
                    "raquo" => Some('»'),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(ch) = decoded {
                    out.push(ch);
                    i += semi_rel + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cyrillic_playlists_without_utf8_panic() {
        let pad = "я".repeat(300);
        let html = format!(
            "{pad}<a href=\"/music/playlist/12345_67_ab12cd\" class=\"audio_pl__title\">Мой плейлист с кириллицей</a>{pad}"
        );
        let pls = parse_playlists_from_any_html(&html);
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].owner_id, 12345);
        assert_eq!(pls[0].id, 67);
        assert_eq!(pls[0].access_hash.as_ref(), "ab12cd");
        assert_eq!(pls[0].title.as_ref(), "Мой плейлист с кириллицей");
    }

    #[test]
    fn https_native_tls_connects_to_vk() {
        let agent = build_http_agent(15, false);
        let resp = agent
            .get("https://m.vk.ru/audio")
            .header("User-Agent", DESKTOP_UA)
            .call()
            .expect("NativeTls HTTPS request to m.vk.ru must succeed");
        let status = resp.status().as_u16();
        assert!(status == 200 || status == 302, "Unexpected HTTP status: {status}");
        let body = read_vk_body_text(resp).expect("Body must decode cleanly");
        assert!(!body.is_empty());
    }
}
