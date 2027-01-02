//! Direct lock-free VK audio client (`vk.ru` / `m.vk.ru`) with compact `Box<str>` tracks.

use crate::config::SessionData;
use crate::http::{self, Agent as HttpAgent, Response as HttpResponse};
use crate::vk_decoder::decode_audio_url;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Returns true ONLY for HTTPS URLs hosted on VK's own domains (never plaintext HTTP or substring spoofs!).
pub(crate) fn vk_url_allows_cookie(url: &str) -> bool {
    if url.bytes().any(|b| b == b'\\' || b <= 0x20 || b == 0x7F) {
        return false;
    }
    let Some(rest) = url
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .and_then(|_| url.get(8..))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or("");
    const EXACT: [&str; 4] = ["vk.ru", "vk.com", "vkuseraudio.ru", "vkuseraudio.net"];
    const SUFFIX: [&str; 4] = [".vk.ru", ".vk.com", ".vkuseraudio.ru", ".vkuseraudio.net"];
    EXACT.iter().any(|d| host.eq_ignore_ascii_case(d))
        || SUFFIX.iter().any(|sfx| {
            host.len() >= sfx.len()
                && host
                    .get(host.len() - sfx.len()..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(sfx))
        })
}

/// Compact track representation (`Box<str>` avoids `String` capacity overhead across 3,000+ tracks).
#[derive(Clone, Debug)]
pub struct Track {
    pub id: i64,
    pub owner_id: i64,
    pub duration: u32,
    pub title: Box<str>,
    pub artist: Box<str>,
    pub full_id: Box<str>,
    pub add_hash: Option<Box<str>>,
    pub cover_url: Option<Box<str>>,
    pub initial_url: Option<Box<str>>,
}

impl Track {
    pub fn display_name(&self) -> String {
        format!("{} — {}", self.artist, self.title)
    }

    pub fn duration_str(&self) -> String {
        format!("{}:{:02}", self.duration / 60, self.duration % 60)
    }

    /// Extracts the `action_hash` (delete/reload hash) from `full_id` (`oid_id_action_url`).
    pub fn action_hash(&self) -> Option<&str> {
        let mut parts = self.full_id.split('_');
        let h = parts.nth(2)?;
        (!h.is_empty()).then_some(h)
    }

    pub fn is_playable(&self) -> bool {
        self.full_id.starts_with("api:")
            || self.full_id.matches('_').count() >= 3
            || self.initial_url.is_some()
    }
}

#[derive(Clone, Debug)]
pub struct Playlist {
    pub id: i64, // -1 = "Вся музыка", -2 = "Рекомендации" (personal recoms stream)
    pub owner_id: i64,
    pub access_hash: Box<str>,
    pub title: Box<str>,
    pub is_mix: bool,
    pub cover_url: Option<Box<str>>,
}

fn extract_playlist_cover_url(item: &Value) -> Option<Box<str>> {
    for ptr in [
        "/photo/photo_135",
        "/photo/photo_270",
        "/photo/photo_68",
        "/photo/photo_300",
        "/thumbs/0/photo_135",
        "/thumbs/0/photo_270",
        "/thumbs/0/photo_68",
        "/thumbs/0/photo_300",
    ] {
        if let Some(u) = item
            .pointer(ptr)
            .and_then(|v| v.as_str())
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        {
            return Some(u.into());
        }
    }
    None
}

pub fn build_http_agent(timeout_secs: u64, follow_redirects: bool) -> HttpAgent {
    HttpAgent::new(timeout_secs, follow_redirects)
}

/// Shared redirect-following agent for short GETs (covers, GitHub update check).
pub fn shared_get_agent() -> &'static HttpAgent {
    http::shared_get_agent()
}

/// Long progressive stream agent (no global body deadline, 15s per-read timeout, no auto-gzip).
pub fn build_streaming_http_agent() -> HttpAgent {
    HttpAgent::new_streaming()
}

/// Short-request agent for HLS `.m3u8` / AES keys / ~6s `.ts` segments (15s cap, no auto-gzip).
pub fn build_segment_http_agent() -> HttpAgent {
    HttpAgent::new_segment()
}

/// Reads an HTTP body (capped at 16 MB) and decodes UTF-8 or Windows-1251 (`al_audio.php` returns CP1251 JSON).
fn read_vk_body_text(resp: HttpResponse) -> Result<String, String> {
    let is_cp1251 = resp
        .header("content-type")
        .is_some_and(|s| s.to_ascii_lowercase().contains("1251"));
    let cap = resp
        .header("content-length")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(64 * 1024);

    let mut bytes = Vec::with_capacity(cap);
    resp.into_reader()
        .take(16 * 1024 * 1024)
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
    let non_ascii = bytes.iter().filter(|&&b| b >= 0x80).count();
    let mut out = String::with_capacity(bytes.len() + non_ascii);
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
    agent: HttpAgent,
    access_token: Option<String>,
    cookie_header: String,
    user_agent: String,
    user_id: AtomicI64,
    preferred_reload: AtomicUsize,
    broadcast_seq: AtomicU64,
    broadcast_lock: Mutex<()>,
    url_cache: Mutex<HashMap<(i64, i64), (String, Instant)>>,
    track_code_cache: Mutex<HashMap<(i64, i64), Box<str>>>,
}

pub struct SyncResult {
    pub tracks: Vec<Track>,
    pub added_count: usize,
    pub changed: bool,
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
            access_token: session
                .access_token
                .as_deref()
                .filter(|t| t.len() > 20)
                .map(String::from),
            cookie_header: session.cookie_header(),
            user_agent: ua,
            user_id: AtomicI64::new(session.user_id),
            preferred_reload: AtomicUsize::new(0),
            broadcast_seq: AtomicU64::new(0),
            broadcast_lock: Mutex::new(()),
            url_cache: Mutex::new(HashMap::new()),
            track_code_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Calls `https://api.vk.ru/method/{method}` using the QR-obtained `access_token`.
    fn call_api(&self, method: &str, params: &[(&str, &str)]) -> Result<Value, String> {
        let Some(ref token) = self.access_token else {
            return Err("No access_token".into());
        };
        let url = format!("https://api.vk.ru/method/{method}");
        let mut form: Vec<(&str, &str)> = Vec::with_capacity(params.len() + 2);
        form.extend_from_slice(params);
        form.push(("v", "5.207"));
        form.push(("access_token", token.as_str()));

        let resp = self
            .agent
            .post(&url)
            .header("User-Agent", &self.user_agent)
            .send_form(form)
            .map_err(|e| format!("VK API {method}: {e}"))?;
        let text = read_vk_body_text(resp)?;
        let val: Value =
            serde_json::from_str(&text).map_err(|e| format!("VK API {method} JSON: {e}"))?;
        if let Some(err_code) = val.pointer("/error/error_code").and_then(|v| v.as_i64()) {
            if err_code == 5 || err_code == 4 || err_code == 1114 || err_code == 1116 {
                return Err(AUTH_EXPIRED_ERR.to_string());
            }
            let msg = val
                .pointer("/error/error_msg")
                .and_then(|v| v.as_str())
                .unwrap_or("API error");
            return Err(format!("VK API ({err_code}): {msg}"));
        }
        val.get("response")
            .cloned()
            .ok_or_else(|| format!("VK API {method}: empty response"))
    }

    fn parse_api_track(&self, item: &Value) -> Option<Track> {
        let id = item.get("id")?.as_i64()?;
        let owner_id = item.get("owner_id")?.as_i64()?;
        let duration = item.get("duration").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let title = item
            .get("title")
            .and_then(|v| v.as_str())
            .map(clean_html_text)
            .unwrap_or_default();
        let artist = item
            .get("artist")
            .and_then(|v| v.as_str())
            .map(clean_html_text)
            .unwrap_or_default();
        let access_key = item
            .get("access_key")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let full_id = if !access_key.is_empty() {
            format!("api:{owner_id}_{id}_{access_key}")
        } else {
            format!("api:{owner_id}_{id}")
        };
        let cover_url = item
            .pointer("/album/thumb/photo_135")
            .or_else(|| item.pointer("/album/thumb/photo_270"))
            .or_else(|| item.pointer("/album/thumb/photo_68"))
            .and_then(|v| v.as_str())
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            .map(|u| u.into());
        let tc_opt = item
            .get("track_code")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        if let Some(tc) = tc_opt {
            self.put_track_code(owner_id, id, tc);
        }
        let url_opt = item
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        if let Some(u) = url_opt {
            self.put_cached_url_if_room(owner_id, id, u);
        }
        Some(Track {
            id,
            owner_id,
            duration,
            title: title.into(),
            artist: artist.into(),
            full_id: full_id.into(),
            add_hash: None,
            cover_url,
            initial_url: None,
        })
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
        if self.access_token.is_some() {
            let resp = self.call_api("users.get", &[])?;
            if let Some(id) = resp.pointer("/0/id").and_then(|v| v.as_i64()) {
                if id > 0 {
                    self.user_id.store(id, Ordering::Relaxed);
                    return Ok(id);
                }
            }
            return Err(AUTH_EXPIRED_ERR.to_string());
        }

        let mut diag = Vec::new();
        for probe in ["https://vk.ru/audio", "https://m.vk.ru/audio"] {
            match self
                .agent
                .get(probe)
                .no_redirects()
                .header("User-Agent", &self.user_agent)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .call()
            {
                Ok(resp) => {
                    let status = resp.status();
                    if let Some(loc) = resp.header("location")
                    {
                        if let Some(uid) = extract_audios_id_from_str(loc) {
                            self.user_id.store(uid, Ordering::Relaxed);
                            return Ok(uid);
                        }
                        let loc_safe = loc.split(['?', '#']).next().unwrap_or(loc);
                        diag.push(format!("{probe}: HTTP {status} -> {loc_safe}"));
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
                    let status = resp.status();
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
            title: "Моя музыка".into(),
            is_mix: false,
            cover_url: None,
        }];
        if self.access_token.is_some() {
            let uid_s = uid.to_string();
            match self.call_api(
                "audio.getPlaylists",
                &[("owner_id", uid_s.as_str()), ("count", "100")],
            ) {
                Ok(resp) => {
                    if let Some(items) = resp.get("items").and_then(|v| v.as_array()) {
                        for it in items {
                            let (Some(mut id), Some(mut owner_id)) = (
                                it.get("id").and_then(|v| v.as_i64()),
                                it.get("owner_id").and_then(|v| v.as_i64()),
                            ) else {
                                continue;
                            };
                            let title = it
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(clean_html_text)
                                .unwrap_or_else(|| "Плейлист".into());
                            let mut access_key = it
                                .get("access_key")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            // Followed/saved playlists point to the author's original playlist & access_key;
                            // querying the local copy can return VK API (201) if not using `original`.
                            if let Some(orig) = it.get("original") {
                                if let (Some(oid), Some(pid)) = (
                                    orig.get("owner_id").and_then(|v| v.as_i64()),
                                    orig.get("playlist_id").and_then(|v| v.as_i64()),
                                ) {
                                    owner_id = oid;
                                    id = pid;
                                    if let Some(ak) = orig
                                        .get("access_key")
                                        .and_then(|v| v.as_str())
                                        .filter(|s| !s.is_empty())
                                    {
                                        access_key = ak;
                                    }
                                } else if access_key.is_empty() {
                                    if let Some(ak) = orig.get("access_key").and_then(|v| v.as_str())
                                    {
                                        access_key = ak;
                                    }
                                }
                            }
                            playlists.push(Playlist {
                                id,
                                owner_id,
                                access_hash: access_key.into(),
                                title: title.into(),
                                is_mix: false,
                                cover_url: extract_playlist_cover_url(it),
                            });
                        }
                    }
                }
                Err(e) if e == AUTH_EXPIRED_ERR => return Err(e),
                Err(_) => {}
            }
            // Load up to 4 personal algorithmic mixes (e.g. Для вас, Новый год, Открытия, Новинки)
            // directly from `catalog.getAudio`, keeping VK's exact order and falling back to `-2` only if empty.
            let mut mixes = Vec::new();
            match self.call_api(
                "catalog.getAudio",
                &[("owner_id", uid_s.as_str()), ("need_blocks", "1")],
            ) {
                Ok(cat) => {
                    if let Some(items) = cat.get("playlists").and_then(|v| v.as_array()) {
                        let mut seen_mix = HashSet::new();
                        let mut algo = Vec::new();
                        for it in items {
                            let (Some(id), Some(owner_id)) = (
                                it.get("id").and_then(|v| v.as_i64()),
                                it.get("owner_id").and_then(|v| v.as_i64()),
                            ) else {
                                continue;
                            };
                            if id > -20 || !seen_mix.insert((owner_id, id)) {
                                continue;
                            }
                            let title = it
                                .get("title")
                                .and_then(|v| v.as_str())
                                .map(clean_html_text)
                                .unwrap_or_else(|| "Для вас".into());
                            let access_key = it
                                .get("access_key")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            algo.push(Playlist {
                                id,
                                owner_id,
                                access_hash: access_key.into(),
                                title: title.into(),
                                is_mix: true,
                                cover_url: extract_playlist_cover_url(it),
                            });
                        }
                        let mut primary = Vec::with_capacity(4);
                        let mut rest = Vec::new();
                        for p in algo {
                            if p.title.to_lowercase().starts_with("плейлист дня") {
                                rest.push(p);
                            } else {
                                primary.push(p);
                            }
                        }
                        primary.extend(rest);
                        primary.truncate(4);
                        mixes = primary;
                    }
                }
                Err(e) if e == AUTH_EXPIRED_ERR => return Err(e),
                Err(_) => {}
            }
            if mixes.is_empty() {
                playlists.push(Playlist {
                    id: -2,
                    owner_id: uid,
                    access_hash: "recoms".into(),
                    title: "Для вас".into(),
                    is_mix: true,
                    cover_url: None,
                });
            } else {
                playlists.extend(mixes);
            }
            return Ok(playlists);
        }
        let mut seen: HashSet<(i64, i64)> = HashSet::from([(uid, -1), (uid, -2)]);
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
                    let mut tmp = Vec::new();
                    self.extract_playlists_from_body(&text, &mut seen, &mut tmp, false);
                    for pl in tmp {
                        if section_name == "all" && pl.id <= -20 {
                            // Leave algorithmic mixes for `load_for_you_mixes` so they keep `is_mix = true`!
                            seen.remove(&(pl.owner_id, pl.id));
                        } else {
                            playlists.push(pl);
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
                        for mut pl in parse_playlists_from_any_html(&html) {
                            pl.is_mix = false;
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

        // Append up to 4 "Для вас" VK mixes right after user playlists (zero clutter!)
        let mixes = self.load_for_you_mixes(uid, &mut seen);
        playlists.extend(mixes);

        Ok(playlists)
    }

    fn extract_playlists_from_body(
        &self,
        text: &str,
        seen: &mut HashSet<(i64, i64)>,
        out: &mut Vec<Playlist>,
        is_mix: bool,
    ) {
        if let Ok(val) = parse_vk_json(text) {
            let mut found = Vec::new();
            collect_playlists_from_json(&val, &mut found);
            for mut pl in found {
                pl.is_mix = is_mix;
                if seen.insert((pl.owner_id, pl.id)) {
                    out.push(pl);
                }
            }
            let mut html_chunks = Vec::new();
            collect_large_strings(&val, &mut html_chunks);
            for html in html_chunks {
                for mut pl in parse_playlists_from_any_html(html) {
                    pl.is_mix = is_mix;
                    if seen.insert((pl.owner_id, pl.id)) {
                        out.push(pl);
                    }
                }
            }
        } else {
            for mut pl in parse_playlists_from_any_html(text) {
                pl.is_mix = is_mix;
                if seen.insert((pl.owner_id, pl.id)) {
                    out.push(pl);
                }
            }
        }
    }

    /// Returns up to 4 personal algorithmic mixes under "ДЛЯ ВАС" directly from VK's
    /// "Собрано алгоритмами" block in `section=general` (e.g. Для вас, Новый год, Открытия, Новинки).
    fn load_for_you_mixes(&self, uid: i64, seen: &mut HashSet<(i64, i64)>) -> Vec<Playlist> {
        let mut generated = Vec::new();
        let uid_s = uid.to_string();

        // 1. Primary: real personal algorithmic playlists (`is_generated_playlist: true`)
        let form = vec![
            ("act", "section"),
            ("al", "1"),
            ("claim", "0"),
            ("is_layer", "0"),
            ("owner_id", uid_s.as_str()),
            ("section", "general"),
        ];
        if let Ok(resp) = self
            .agent
            .post("https://vk.ru/al_audio.php")
            .header("User-Agent", &self.user_agent)
            .header("X-Requested-With", "XMLHttpRequest")
            .header("Origin", "https://vk.ru")
            .header("Referer", &format!("https://vk.ru/audios{uid}?section=general"))
            .header("Accept-Language", "ru-RU,ru;q=0.9")
            .header("Cookie", &self.cookie_header)
            .send_form(form)
        {
            if let Ok(text) = read_vk_body_text(resp) {
                self.extract_playlists_from_body(&text, seen, &mut generated, true);
            }
        }

        // Keep strictly VK's own personalized algorithmic playlists (negative IDs <= -20),
        // in VK's exact browser order (Для вас, Новый год, Открытия, Новинки, ...).
        let mut algo: Vec<Playlist> = generated
            .into_iter()
            .filter(|p| p.id <= -20)
            .collect();

        if !algo.is_empty() {
            // Put non-"Плейлист дня N" main cards first, keeping VK's relative order
            let mut primary = Vec::with_capacity(4);
            let mut rest = Vec::new();
            for p in algo.drain(..) {
                if p.title.to_lowercase().starts_with("плейлист дня") {
                    rest.push(p);
                } else {
                    primary.push(p);
                }
            }
            primary.extend(rest);
            primary.truncate(4);
            return primary;
        }

        // 2. Fallback if VK didn't return generated playlists for this account
        vec![Playlist {
            id: -2,
            owner_id: uid,
            access_hash: "".into(),
            title: "Рекомендации".into(),
            is_mix: true,
            cover_url: None,
        }]
    }

    /// Calls `audio.get` for a playlist using `playlist_id` (current VK API v5.x name),
    /// falling back to `album_id` and `owner_id = uid` on `VK API (201)`.
    fn call_audio_get_page(
        &self,
        uid: i64,
        owner_id: i64,
        playlist_id: i64,
        access_key: &str,
        count: &str,
        offset: &str,
    ) -> Result<Value, String> {
        let oid_s = owner_id.to_string();
        if playlist_id == -1 {
            return self.call_api(
                "audio.get",
                &[("owner_id", oid_s.as_str()), ("count", count), ("offset", offset)],
            );
        }
        let pid_s = playlist_id.to_string();
        let try_once = |oid: &str, id_param: &str| -> Result<Value, String> {
            let mut params = vec![
                ("owner_id", oid),
                (id_param, pid_s.as_str()),
                ("count", count),
                ("offset", offset),
            ];
            if !access_key.is_empty() {
                params.push(("access_key", access_key));
            }
            self.call_api("audio.get", &params)
        };

        let first = try_once(oid_s.as_str(), "playlist_id");
        let is_201 = |r: &Result<Value, String>| {
            r.as_ref().err().is_some_and(|e| e.contains("(201)"))
        };
        if !is_201(&first) {
            return first;
        }
        let second = try_once(oid_s.as_str(), "album_id");
        if !is_201(&second) {
            return second;
        }
        if owner_id != uid && uid > 0 {
            let uid_s = uid.to_string();
            let third = try_once(uid_s.as_str(), "playlist_id");
            if !is_201(&third) {
                return third;
            }
        }
        first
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

        if self.access_token.is_some() {
            let mut out = Vec::new();
            let mut seen: HashSet<(i64, i64)> = HashSet::new();
            if playlist.id == -2 {
                let uid_s = uid.to_string();
                let resp = self.call_api(
                    "audio.getRecommendations",
                    &[("user_id", uid_s.as_str()), ("count", "100")],
                )?;
                if let Some(items) = resp.get("items").and_then(|v| v.as_array()) {
                    for it in items {
                        if let Some(t) = self.parse_api_track(it) {
                            if seen.insert((t.owner_id, t.id)) {
                                out.push(t);
                            }
                        }
                    }
                }
                on_progress(out.len());
                return Ok(out);
            }
            let mut offset = 0usize;
            for _ in 0..40 {
                let off_s = offset.to_string();
                let resp = self.call_audio_get_page(
                    uid,
                    owner_id,
                    playlist.id,
                    &playlist.access_hash,
                    "500",
                    off_s.as_str(),
                )?;
                let Some(items) = resp.get("items").and_then(|v| v.as_array()) else {
                    break;
                };
                if items.is_empty() {
                    break;
                }
                let total = resp
                    .get("count")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                let mut added = 0usize;
                for it in items {
                    if let Some(t) = self.parse_api_track(it) {
                        if seen.insert((t.owner_id, t.id)) {
                            out.push(t);
                            added += 1;
                        }
                    }
                }
                offset += items.len();
                on_progress(out.len());
                if added == 0 || (total > 0 && offset >= total) || items.len() < 100 {
                    break;
                }
            }
            return Ok(out);
        }

        // Special virtual playlist id == -2: direct VK personal recommendations mix!
        if playlist.id == -2 {
            return self.load_recoms_tracks(uid, &mut on_progress);
        }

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

    /// Loads VK recommendations from live `section=general` + `section=explore`
    /// (`section=recoms` was deprecated/emptied on VK web).
    fn load_recoms_tracks<F>(&self, uid: i64, on_progress: &mut F) -> Result<Vec<Track>, String>
    where
        F: FnMut(usize),
    {
        let mut tracks = Vec::new();
        let mut seen: HashSet<(i64, i64)> = HashSet::new();
        let uid_s = uid.to_string();

        for section_name in ["general", "explore"] {
            let form = vec![
                ("act", "section"),
                ("al", "1"),
                ("claim", "0"),
                ("is_layer", "0"),
                ("owner_id", uid_s.as_str()),
                ("section", section_name),
            ];
            let referer = format!("https://vk.ru/audios{uid}?section={section_name}");

            if let Ok(resp) = self
                .agent
                .post("https://vk.ru/al_audio.php")
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", "https://vk.ru")
                .header("Referer", &referer)
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                if let Ok(text) = read_vk_body_text(resp) {
                    if let Ok(val) = parse_vk_json(&text) {
                        let mut found = Vec::new();
                        collect_track_tuples_from_json(&val, &mut found);
                        for t in found {
                            if t.is_playable() && seen.insert((t.owner_id, t.id)) {
                                tracks.push(t);
                            }
                        }
                        on_progress(tracks.len());
                    }
                }
            }
        }

        if tracks.is_empty() {
            return Err("Не удалось загрузить рекомендации ВК (попробуйте обновить Cookie).".into());
        }
        tracks.truncate(150);
        tracks.shrink_to_fit();
        Ok(tracks)
    }

    /// Global VK Music search using `act=load_section&type=search&search_q=...`
    /// (returns strictly matching tracks up to 200 items, zero unrelated recommendations).
    pub fn search_vk(&self, query: &str) -> Result<Vec<Track>, String> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        if self.access_token.is_some() {
            let resp = self.call_api(
                "audio.search",
                &[("q", q), ("count", "100"), ("auto_complete", "1"), ("sort", "2")],
            )?;
            let mut out = Vec::new();
            let mut seen: HashSet<(i64, i64)> = HashSet::new();
            if let Some(items) = resp.get("items").and_then(|v| v.as_array()) {
                for it in items {
                    if let Some(t) = self.parse_api_track(it) {
                        if seen.insert((t.owner_id, t.id)) {
                            out.push(t);
                        }
                    }
                }
            }
            return Ok(out);
        }
        let uid = self.ensure_user_id()?;
        let uid_s = uid.to_string();
        let mut tracks = Vec::new();
        let mut seen: HashSet<(i64, i64)> = HashSet::new();

        for (endpoint, is_al) in [
            ("https://vk.ru/al_audio.php", true),
            ("https://m.vk.ru/audio", false),
        ] {
            let mut form = vec![
                ("act", "load_section"),
                ("offset", "0"),
                ("owner_id", uid_s.as_str()),
                ("search_q", q),
                ("type", "search"),
            ];
            if is_al {
                form.push(("al", "1"));
                form.push(("claim", "0"));
                form.push(("playlist_id", "-1"));
            }
            let origin = if is_al { "https://vk.ru" } else { "https://m.vk.ru" };
            if let Ok(resp) = self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &format!("{origin}/audios{uid}?section=search"))
                .header("Accept-Language", "ru-RU,ru;q=0.9")
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                if let Ok(text) = read_vk_body_text(resp) {
                    if let Ok(val) = parse_vk_json(&text) {
                        if let Some(section) = extract_section_obj(&val) {
                            if let Some(list) = section.get("list").and_then(|v| v.as_array()) {
                                for item in list {
                                    if let Some(t) = parse_track_tuple(item) {
                                        if t.is_playable() && seen.insert((t.owner_id, t.id)) {
                                            tracks.push(t);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !tracks.is_empty() {
                break;
            }
        }

        tracks.truncate(200);
        tracks.shrink_to_fit();
        Ok(tracks)
    }

    /// Adds a track to the user's "Моя музыка" library.
    pub fn add_track(&self, track: &Track) -> Result<(i64, i64), String> {
        let uid = self.ensure_user_id()?;
        if self.access_token.is_some() {
            let oid_s = track.owner_id.to_string();
            let aid_s = track.id.to_string();
            let resp = self.call_api(
                "audio.add",
                &[("owner_id", oid_s.as_str()), ("audio_id", aid_s.as_str())],
            )?;
            let new_id = resp.as_i64().unwrap_or(track.id);
            return Ok((uid, new_id));
        }
        let hash = track
            .add_hash
            .as_deref()
            .or_else(|| track.action_hash())
            .ok_or_else(|| "Нет hash для добавления трека.".to_string())?;
        let oid_s = track.owner_id.to_string();
        let aid_s = track.id.to_string();

        for (endpoint, is_al) in [
            ("https://vk.ru/al_audio.php", true),
            ("https://m.vk.ru/audio", false),
        ] {
            let mut form = vec![
                ("act", "add"),
                ("oid", oid_s.as_str()),
                ("aid", aid_s.as_str()),
                ("hash", hash),
                ("group_id", "0"),
            ];
            if is_al {
                form.push(("al", "1"));
            }
            let origin = if is_al { "https://vk.ru" } else { "https://m.vk.ru" };
            if let Ok(resp) = self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &format!("{origin}/audios{uid}"))
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                let status = resp.status();
                if (200..300).contains(&status) {
                    if let Ok(text) = read_vk_body_text(resp) {
                        if let Ok(val) = parse_vk_json(&text) {
                            if vk_payload_is_error(&val) {
                                continue;
                            }
                            let mut found = Vec::new();
                            collect_track_tuples_from_json(&val, &mut found);
                            if let Some(added) = found.first() {
                                return Ok((added.owner_id, added.id));
                            }
                            return Ok((uid, track.id));
                        }
                    }
                }
            }
        }
        Err("Не удалось добавить трек в Мою музыку.".into())
    }

    /// Reserves a monotonic sequence ID for async broadcast updates so rapid track switches
    /// can NEVER finish out of order and wipe out the newer track's VK status!
    pub fn next_broadcast_seq(&self) -> u64 {
        self.broadcast_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Single best-effort broadcast clear with no retries/sleeps (safe for shutdown/logout threads).
    pub fn clear_broadcast_once(&self) {
        if self.access_token.is_none() {
            return;
        }
        let seq = self.broadcast_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _guard = self.broadcast_lock.lock().ok();
        if self.broadcast_seq.load(Ordering::SeqCst) != seq {
            return;
        }
        let _ = self.call_api("audio.setBroadcast", &[]);
    }

    pub fn set_broadcast_seq(&self, track: Option<(i64, i64)>, seq: u64) -> Result<(), String> {
        if self.access_token.is_none() {
            return Ok(());
        }
        let mut last_err = String::new();
        for attempt in 0..3 {
            if self.broadcast_seq.load(Ordering::SeqCst) != seq {
                return Ok(());
            }
            let res = {
                let _guard = self.broadcast_lock.lock().ok();
                if self.broadcast_seq.load(Ordering::SeqCst) != seq {
                    return Ok(());
                }
                match track {
                    Some((oid, aid)) => {
                        let id_s = format!("{oid}_{aid}");
                        self.call_api("audio.setBroadcast", &[("audio", id_s.as_str())])
                    }
                    None => self.call_api("audio.setBroadcast", &[]),
                }
            };
            match res {
                Ok(_) => return Ok(()),
                Err(e) if e == AUTH_EXPIRED_ERR => return Err(e),
                Err(e) => last_err = e,
            }
            if attempt < 2 && self.broadcast_seq.load(Ordering::SeqCst) == seq {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
        Err(last_err)
    }

    /// Sends VK Web's real `statEvents.addWebLegacy` (`audio_sts`) telemetry event
    /// using the track's `track_code` (from `audio.get` / `audio.getById`).
    pub fn send_audio_sts_event(
        &self,
        owner_id: i64,
        audio_id: i64,
        listened_sec: u32,
        finished: bool,
    ) {
        if self.access_token.is_none() {
            return;
        }
        let tc = self
            .track_code_cache
            .lock()
            .ok()
            .and_then(|m| m.get(&(owner_id, audio_id)).cloned())
            .unwrap_or_default();
        if tc.is_empty() {
            return;
        }
        let cached_url = self.get_cached_url(owner_id, audio_id);
        let host = cached_url
            .as_deref()
            .and_then(|u| {
                let no_scheme = u
                    .strip_prefix("https://")
                    .or_else(|| u.strip_prefix("http://"))?;
                no_scheme.split('/').next().map(String::from)
            })
            .unwrap_or_default();
        let src_kind = if cached_url.as_deref().is_some_and(|u| u.contains(".m3u8")) {
            "DASH"
        } else {
            "MUSIC_SOURCE_MP3"
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let rand_id = ((now as u32).wrapping_mul(1_664_525).wrapping_add(audio_id as u32))
            & 0x7FFF_FFFF;
        let (ev_a, ev_b, fin_flag) = if finished {
            (2, 8, 1)
        } else {
            (1, 7, 0)
        };
        let full = format!("{owner_id}_{audio_id}");
        let events = serde_json::json!([[
            now,
            "audio_sts",
            ev_a,
            ev_b,
            1,
            full,
            tc,
            3,
            "",
            "playlist",
            56,
            listened_sec,
            fin_flag,
            0,
            listened_sec,
            "",
            0,
            "",
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            host,
            src_kind
        ]])
        .to_string();
        let rand_s = rand_id.to_string();
        let _ = self.call_api(
            "statEvents.addWebLegacy",
            &[
                ("client_id", "6287487"),
                ("vk_platform", "web2"),
                ("random_id", rand_s.as_str()),
                ("events", events.as_str()),
            ],
        );
    }

    fn put_track_code(&self, owner_id: i64, id: i64, tc: &str) {
        if let Ok(mut m) = self.track_code_cache.lock() {
            if m.len() >= 512 && !m.contains_key(&(owner_id, id)) {
                if let Some(evict) = m.keys().next().copied() {
                    m.remove(&evict);
                }
            }
            m.insert((owner_id, id), tc.into());
        }
    }

    /// Removes a track from the user's "Моя музыка" library.
    pub fn delete_track(&self, track: &Track) -> Result<(), String> {
        let uid = self.ensure_user_id()?;
        if self.access_token.is_some() {
            let oid_s = track.owner_id.to_string();
            let aid_s = track.id.to_string();
            let _ = self.call_api(
                "audio.delete",
                &[("owner_id", oid_s.as_str()), ("audio_id", aid_s.as_str())],
            )?;
            return Ok(());
        }
        let hash = track
            .action_hash()
            .ok_or_else(|| "Нет hash для удаления трека.".to_string())?;
        let oid_s = track.owner_id.to_string();
        let aid_s = track.id.to_string();

        for (endpoint, is_al) in [
            ("https://vk.ru/al_audio.php", true),
            ("https://m.vk.ru/audio", false),
        ] {
            let mut form = vec![
                ("act", "delete_audio"),
                ("oid", oid_s.as_str()),
                ("aid", aid_s.as_str()),
                ("hash", hash),
                ("restore", "0"),
            ];
            if is_al {
                form.push(("al", "1"));
            }
            let origin = if is_al { "https://vk.ru" } else { "https://m.vk.ru" };
            if let Ok(resp) = self
                .agent
                .post(endpoint)
                .header("User-Agent", &self.user_agent)
                .header("X-Requested-With", "XMLHttpRequest")
                .header("Origin", origin)
                .header("Referer", &format!("{origin}/audios{uid}"))
                .header("Cookie", &self.cookie_header)
                .send_form(form)
            {
                if (200..300).contains(&resp.status()) {
                    if let Ok(text) = read_vk_body_text(resp) {
                        if let Ok(val) = parse_vk_json(&text) {
                            if !vk_payload_is_error(&val) {
                                return Ok(());
                            }
                        }
                    }
                }
            }
        }
        Err("Не удалось удалить трек из Моей музыки.".into())
    }

    /// Downloads the currently playing track directly to a user-chosen file (atomic `.part` write, zero cache).
    pub fn download_track_to_file(&self, track: &Track, dest: &std::path::Path) -> Result<(), String> {
        use std::io::Write;
        use std::sync::Arc;
        let url = self.resolve_track(track)?;

        static PART_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = dest.with_file_name(format!(".vktiny.{}.{seq}.part", std::process::id()));
        let mut final_dest = dest.to_path_buf();

        let res = (|| -> Result<(), String> {
            let raw_file = std::fs::File::create(&tmp_path)
                .map_err(|e| format!("Не удалось создать файл: {e}"))?;
            let mut file = std::io::BufWriter::with_capacity(64 * 1024, raw_file);

            let get_checked = |agent: &HttpAgent, u: &str, max_bytes: u64| -> Result<Vec<u8>, String> {
                let mut req = agent
                    .get(u)
                    .header("User-Agent", &self.user_agent)
                    .header("Referer", "https://vk.ru/")
                    .header("Origin", "https://vk.ru");
                if !self.cookie_header.is_empty() && vk_url_allows_cookie(u) {
                    req = req.header("Cookie", &self.cookie_header);
                }
                let resp = req.call().map_err(|e| format!("GET: {e}"))?;
                let st = resp.status();
                if !(200..300).contains(&st) {
                    return Err(format!("HTTP {st}"));
                }
                let cap = resp
                    .header("content-length")
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(64 * 1024) as usize;
                let mut buf = Vec::with_capacity(cap);
                resp.into_reader()
                    .take(max_bytes)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Read: {e}"))?;
                Ok(buf)
            };

            if url.contains(".m3u8") {
                let mut pl_url = url.clone();
                let raw_pl = get_checked(&self.agent, &pl_url, 4 * 1024 * 1024)?;
                let text = String::from_utf8(raw_pl).map_err(|e| format!("UTF-8 m3u8: {e}"))?;
                let mut pl = crate::hls::parse_m3u8(&pl_url, &text)?;
                if let Some(variant) = pl.variant_url.take() {
                    pl_url = variant;
                    let raw2 = get_checked(&self.agent, &pl_url, 4 * 1024 * 1024)?;
                    let t2 = String::from_utf8(raw2).map_err(|e| format!("UTF-8 variant: {e}"))?;
                    pl = crate::hls::parse_m3u8(&pl_url, &t2)?;
                }
                let mut key_cache: HashMap<Arc<str>, [u8; 16]> = HashMap::new();
                let mut wrote_any = false;
                let mut is_aac = false;
                for seg in &pl.segments {
                    let raw = get_checked(&self.agent, &seg.url, 16 * 1024 * 1024)?;
                    let dec = if let Some(ref ku) = seg.key_uri {
                        let key16 = if let Some(&k) = key_cache.get(ku) {
                            k
                        } else {
                            let kb = get_checked(&self.agent, ku, 64 * 1024)?;
                            let k16 = crate::hls::normalize_aes_key(&kb)?;
                            if key_cache.len() >= 32 {
                                key_cache.clear();
                            }
                            key_cache.insert(ku.clone(), k16);
                            k16
                        };
                        crate::hls::decrypt_aes128_cbc_smart(&key16, seg.iv, seg.seq, raw)?
                    } else {
                        raw
                    };
                    let (codec, es) = crate::hls::demux_ts_audio(dec);
                    if !es.is_empty() {
                        if codec == crate::hls::AudioCodecHint::Aac {
                            is_aac = true;
                        }
                        wrote_any = true;
                        file.write_all(&es).map_err(|e| format!("Write: {e}"))?;
                    }
                }
                if !wrote_any {
                    return Err("Не удалось извлечь аудиопоток из HLS.".into());
                }
                if is_aac
                    && final_dest
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("mp3"))
                {
                    final_dest.set_extension("aac");
                    if final_dest.exists() {
                        let stem = final_dest
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("track")
                            .to_string();
                        let dir = final_dest
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_default();
                        for i in 1..1000u32 {
                            let cand = dir.join(format!("{stem} ({i}).aac"));
                            if !cand.exists() {
                                final_dest = cand;
                                break;
                            }
                        }
                    }
                }
            } else {
                let stream_agent = build_streaming_http_agent();
                let mut req = stream_agent
                    .get(&url)
                    .header("User-Agent", &self.user_agent)
                    .header("Referer", "https://vk.ru/")
                    .header("Origin", "https://vk.ru");
                if !self.cookie_header.is_empty() && vk_url_allows_cookie(&url) {
                    req = req.header("Cookie", &self.cookie_header);
                }
                let resp = req.call().map_err(|e| format!("GET stream: {e}"))?;
                if !(200..300).contains(&resp.status()) {
                    return Err(format!("HTTP {}", resp.status()));
                }
                let mut reader = resp.into_reader().take(256 * 1024 * 1024);
                std::io::copy(&mut reader, &mut file)
                    .map_err(|e| format!("Ошибка записи: {e}"))?;
            }
            file.flush().map_err(|e| format!("Flush: {e}"))?;
            Ok(())
        })();

        match res {
            Ok(()) => std::fs::rename(&tmp_path, &final_dest).map_err(|e| {
                let _ = std::fs::remove_file(&tmp_path);
                format!("Не удалось сохранить файл: {e}")
            }),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(e)
            }
        }
    }

    /// Incremental sync for cached playlists:
    /// fetches page 0 (newest tracks first) and stops as soon as a page contains 0 new tracks.
    /// Usually finishes in 1 HTTP request instead of reloading all 3,000+ tracks!
    pub fn sync_playlist_incremental(
        &self,
        playlist: &Playlist,
        existing: &[Track],
    ) -> Result<SyncResult, String> {
        let uid = self.ensure_user_id()?;
        let owner_id = if playlist.owner_id != 0 {
            playlist.owner_id
        } else {
            uid
        };

        if playlist.id == -2 {
            // Fallback recommendations mix is refreshed via `load_playlist_tracks`, not incremental sync.
            return Ok(SyncResult {
                tracks: Vec::new(),
                added_count: 0,
                changed: false,
            });
        }

        if self.access_token.is_some() {
            let mut existing_pos: HashMap<(i64, i64), usize> =
                HashMap::with_capacity(existing.len());
            for (i, t) in existing.iter().enumerate() {
                existing_pos.insert((t.owner_id, t.id), i);
            }
            let mut new_tracks = Vec::new();
            let mut new_seen = HashSet::new();
            let mut cover_updates: Vec<(usize, Box<str>)> = Vec::new();
            let mut remote_count: Option<usize> = None;
            for page in 0..10usize {
                let offset_s = (page * 100).to_string();
                let resp = self.call_audio_get_page(
                    uid,
                    owner_id,
                    playlist.id,
                    &playlist.access_hash,
                    "100",
                    offset_s.as_str(),
                )?;
                if page == 0 {
                    remote_count = resp
                        .get("count")
                        .and_then(|v| v.as_u64())
                        .map(|c| c as usize);
                }
                let Some(items) = resp.get("items").and_then(|v| v.as_array()) else {
                    break;
                };
                if items.is_empty() {
                    break;
                }
                let mut added_this_page = 0usize;
                let mut updated_this_page = 0usize;
                for it in items {
                    if let Some(t) = self.parse_api_track(it) {
                        if let Some(&idx) = existing_pos.get(&(t.owner_id, t.id)) {
                            if existing[idx].cover_url.is_none() {
                                if let Some(cu) = t.cover_url {
                                    cover_updates.push((idx, cu));
                                    updated_this_page += 1;
                                }
                            }
                        } else if new_seen.insert((t.owner_id, t.id)) {
                            new_tracks.push(t);
                            added_this_page += 1;
                        }
                    }
                }
                if (added_this_page == 0 && updated_this_page == 0) || items.len() < 100 {
                    break;
                }
            }
            // If server count dropped below (cached + newly added), tracks were deleted remotely
            // (in browser/phone) — reload full playlist so cache & cover auto-GC stay accurate!
            if remote_count.is_some_and(|rc| rc < existing.len() + new_tracks.len()) {
                let fresh = self.load_playlist_tracks(playlist, |_| {})?;
                return Ok(SyncResult {
                    tracks: fresh,
                    added_count: 0,
                    changed: true,
                });
            }
            if new_tracks.is_empty() && cover_updates.is_empty() {
                return Ok(SyncResult {
                    tracks: Vec::new(),
                    added_count: 0,
                    changed: false,
                });
            }
            let added_count = new_tracks.len();
            let mut merged = new_tracks;
            let offset = merged.len();
            merged.extend_from_slice(existing);
            for (idx, cu) in cover_updates {
                if let Some(slot) = merged.get_mut(offset + idx) {
                    slot.cover_url = Some(cu);
                }
            }
            return Ok(SyncResult {
                tracks: merged,
                added_count,
                changed: true,
            });
        }

        let mut existing_pos: HashMap<(i64, i64), usize> = HashMap::with_capacity(existing.len());
        for (i, t) in existing.iter().enumerate() {
            existing_pos.insert((t.owner_id, t.id), i);
        }

        let mut new_tracks: Vec<Track> = Vec::new();
        let mut new_seen: HashSet<(i64, i64)> = HashSet::new();
        let mut meta_updates: Vec<(usize, Box<str>, Option<Box<str>>, Option<Box<str>>)> = Vec::new();

        // Try mobile endpoint first, fall back to desktop on page 0 failure
        let mut desktop = false;
        let mut offset: usize = 0;

        for page in 0..10 {
            let (page_tracks, has_more, next_offset) = match self.fetch_section_page(
                owner_id,
                playlist.id,
                &playlist.access_hash,
                offset,
                desktop,
            ) {
                Ok(res) => res,
                Err(e) => {
                    if page == 0 && !desktop {
                        desktop = true;
                        match self.fetch_section_page(
                            owner_id,
                            playlist.id,
                            &playlist.access_hash,
                            offset,
                            true,
                        ) {
                            Ok(res) => res,
                            Err(e2) => return Err(format!("m.vk.ru: {e}\nvk.ru: {e2}")),
                        }
                    } else {
                        return Err(e);
                    }
                }
            };

            if page_tracks.is_empty() {
                break;
            }

            let mut added_on_page = 0usize;
            for t in page_tracks {
                let key = (t.owner_id, t.id);
                if let Some(&idx) = existing_pos.get(&key) {
                    if existing[idx].full_id != t.full_id
                        || (existing[idx].cover_url.is_none() && t.cover_url.is_some())
                        || (existing[idx].add_hash.is_none() && t.add_hash.is_some())
                    {
                        meta_updates.push((idx, t.full_id, t.add_hash, t.cover_url));
                    }
                } else if new_seen.insert(key) {
                    new_tracks.push(t);
                    added_on_page += 1;
                }
            }

            // Stop immediately once we hit already-cached tracks!
            if added_on_page == 0 || !has_more || next_offset <= offset {
                break;
            }
            offset = next_offset;
            std::thread::sleep(Duration::from_millis(150));
        }

        let added_count = new_tracks.len();
        let changed = added_count > 0 || !meta_updates.is_empty();
        if !changed {
            return Ok(SyncResult {
                tracks: Vec::new(),
                added_count: 0,
                changed: false,
            });
        }

        let mut merged = Vec::with_capacity(added_count + existing.len());
        merged.extend(new_tracks);
        merged.extend_from_slice(existing);
        for (old_idx, new_hash, new_add, new_cover) in meta_updates {
            let slot = &mut merged[added_count + old_idx];
            slot.full_id = new_hash;
            if new_add.is_some() {
                slot.add_hash = new_add;
            }
            if slot.cover_url.is_none() && new_cover.is_some() {
                slot.cover_url = new_cover;
            }
        }
        merged.shrink_to_fit();

        Ok(SyncResult {
            tracks: merged,
            added_count,
            changed: true,
        })
    }

    fn fetch_section_page(
        &self,
        owner_id: i64,
        playlist_id: i64,
        access_hash: &str,
        offset: usize,
        desktop: bool,
    ) -> Result<(Vec<Track>, bool, usize), String> {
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

        let owner_s = owner_id.to_string();
        let pl_s = playlist_id.to_string();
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

        let status = resp.status();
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

        let mut page_tracks = Vec::with_capacity(list.len());
        for item in list {
            if let Some(t) = parse_track_tuple(item) {
                page_tracks.push(t);
            }
        }

        let has_more = section
            .get("hasMore")
            .map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().unwrap_or(0) != 0))
            .unwrap_or(false);
        let next_offset = section
            .get("nextOffset")
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
            .map(|n| n as usize)
            .unwrap_or(offset + list.len());

        Ok((page_tracks, has_more, next_offset))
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
        let mut tracks = Vec::new();
        let mut seen: HashSet<(i64, i64)> = HashSet::new();
        let mut offset: usize = 0;

        for _ in 0..200 {
            let (page_tracks, has_more, next_offset) =
                self.fetch_section_page(owner_id, playlist_id, access_hash, offset, desktop)?;
            if page_tracks.is_empty() {
                break;
            }
            let mut added = 0usize;
            for t in page_tracks {
                if seen.insert((t.owner_id, t.id)) {
                    tracks.push(t);
                    added += 1;
                }
            }
            on_progress(tracks.len());
            if !has_more || added == 0 || next_offset <= offset {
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

    /// Fast bulk-load helper: keeps up to 128 fresh track URLs without O(128) thrashing.
    /// Periodically prunes expired (>25 min) entries so stale URLs never permanently lock out fresh ones.
    fn put_cached_url_if_room(&self, owner_id: i64, id: i64, url: &str) {
        static LAST_PRUNE_SEC: AtomicU64 = AtomicU64::new(0);
        if let Ok(mut cache) = self.url_cache.lock() {
            if cache.len() >= 128 {
                let now_sec = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let prev = LAST_PRUNE_SEC.load(Ordering::Relaxed);
                if now_sec.saturating_sub(prev) >= 60
                    && LAST_PRUNE_SEC
                        .compare_exchange(prev, now_sec, Ordering::Relaxed, Ordering::Relaxed)
                        .is_ok()
                {
                    cache.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(25 * 60));
                }
            }
            if cache.len() < 128 || cache.contains_key(&(owner_id, id)) {
                cache.insert((owner_id, id), (url.to_string(), Instant::now()));
            }
        }
    }

    fn put_cached_url(&self, owner_id: i64, id: i64, url: String) {
        if let Ok(mut cache) = self.url_cache.lock() {
            if cache.len() >= 128 {
                cache.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(25 * 60));
                if cache.len() >= 128 {
                    if let Some(oldest_key) = cache
                        .iter()
                        .min_by_key(|(_, (_, ts))| *ts)
                        .map(|(&k, _)| k)
                    {
                        cache.remove(&oldest_key);
                    }
                }
            }
            cache.insert((owner_id, id), (url, Instant::now()));
        }
    }

    /// Resolves a single track's streaming URL (caches for 25 min, remembers fastest endpoint).
    /// Attempts to fetch plain lyrics attached to a VK audio entry (`audio.getById` -> `audio.getLyrics`).
    /// Requires an authenticated API token; returns a clear error when VK doesn't provide lyrics.
    pub fn fetch_track_lyrics(&self, owner_id: i64, track_id: i64) -> Result<String, String> {
        if self.access_token.is_none() {
            return Err("VK: нет токена API".into());
        }
        let pair = format!("{owner_id}_{track_id}");
        let resp = self.call_api("audio.getById", &[("audios", pair.as_str())])?;
        let arr = resp
            .as_array()
            .or_else(|| resp.get("items").and_then(|v| v.as_array()))
            .ok_or_else(|| "VK: трек не найден".to_string())?;
        let item = arr.first().ok_or_else(|| "VK: трек не найден".to_string())?;
        let lyrics_id = item
            .get("lyrics_id")
            .and_then(|v| v.as_i64())
            .filter(|&id| id > 0)
            .ok_or_else(|| "VK: нет текста".to_string())?;
        let lid_s = lyrics_id.to_string();
        let lresp = self.call_api("audio.getLyrics", &[("lyrics_id", lid_s.as_str())])?;
        let text = lresp
            .get("text")
            .and_then(|v| v.as_str())
            .map(clean_html_text)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "VK: пустой текст".to_string())?;
        Ok(text)
    }

    pub fn resolve_track(&self, track: &Track) -> Result<String, String> {
        if !track.is_playable() {
            return Err("Трек недоступен в VK".into());
        }
        if let Some(cached) = self.get_cached_url(track.owner_id, track.id) {
            return Ok(cached);
        }
        if self.access_token.is_some() {
            let aid = track
                .full_id
                .strip_prefix("api:")
                .map(String::from)
                .unwrap_or_else(|| format!("{}_{}", track.owner_id, track.id));
            let resp = self.call_api("audio.getById", &[("audios", aid.as_str())])?;
            if let Some(tc) = resp
                .pointer("/0/track_code")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                self.put_track_code(track.owner_id, track.id, tc);
            }
            if let Some(url) = resp
                .pointer("/0/url")
                .and_then(|v| v.as_str())
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
            {
                self.put_cached_url(track.owner_id, track.id, url.to_string());
                return Ok(url.to_string());
            }
            return Err("Трек недоступен в VK".into());
        }
        let uid = self.ensure_user_id().unwrap_or_else(|_| self.user_id());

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
                if vk_response_is_auth_expired(&val) {
                    return Err(AUTH_EXPIRED_ERR.to_string());
                }
                let mut pairs = Vec::new();
                extract_all_reloaded_urls(&val, &mut pairs);
                for (oid, aid, raw_url) in pairs {
                    if let Ok(decoded) = decode_audio_url(&raw_url, uid) {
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
            let decoded = decode_audio_url(init, uid)?;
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

fn collect_track_tuples_from_json(val: &Value, out: &mut Vec<Track>) {
    match val {
        Value::Array(arr) => {
            if let Some(t) = parse_track_tuple(val) {
                out.push(t);
                return;
            }
            for item in arr {
                collect_track_tuples_from_json(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_track_tuples_from_json(v, out);
            }
        }
        _ => {}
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

pub const AUTH_EXPIRED_ERR: &str = "VK_AUTH_EXPIRED";

/// Detects expired/invalidated VK cookies (e.g. after IP change or logout).
fn vk_response_is_auth_expired(val: &Value) -> bool {
    if let Some(loc) = val.get("location").and_then(|v| v.as_str()) {
        if loc.contains("login.vk.") {
            return true;
        }
    }
    if let Some(code) = val.get("payload").and_then(|p| p.get(0)) {
        if code.as_str() == Some("3") || code.as_i64() == Some(3) {
            return true;
        }
    }
    false
}

/// Checks whether a VK `al_audio.php` JSON response reports a non-zero error code in `payload[0]`.
fn vk_payload_is_error(val: &Value) -> bool {
    let Some(code) = val.get("payload").and_then(|p| p.get(0)) else {
        return false;
    };
    if let Some(n) = code.as_i64() {
        return n != 0;
    }
    if let Some(s) = code.as_str() {
        return s != "0";
    }
    false
}

fn safe_slice_with_start(s: &str, start: usize, end: usize) -> (usize, &str) {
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
        (a, "")
    } else {
        (a, &s[a..b])
    }
}

fn safe_slice(s: &str, start: usize, end: usize) -> &str {
    safe_slice_with_start(s, start, end).1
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
                is_mix: false,
                cover_url: None,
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
            is_mix: false,
            cover_url: None,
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
            let (aligned_start, obj_win) = safe_slice_with_start(html, win_start, pos + 600);
            let rel_pos = pos.saturating_sub(aligned_start);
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
                        is_mix: false,
                        cover_url: None,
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
    let bytes = rest.as_bytes();
    let mut end = 0;
    if bytes.first() == Some(&b'-') {
        end = 1;
    }
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    rest[..end].parse().ok()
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
            let is_generated = map
                .get("is_generated_playlist")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            if let (Some(id), Some(owner_id), Some(title)) = (id_opt, owner_opt, title_opt) {
                let is_track = map.contains_key("duration")
                    && (map.contains_key("artist") || map.contains_key("performer"));
                let valid_id = id > 0 || (is_generated && id <= -20);
                if valid_id && !title.trim().is_empty() && !is_track {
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
                        is_mix: is_generated,
                        cover_url: extract_playlist_cover_url(val),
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
    let add_hash_raw = hp.next().unwrap_or("");
    let _edit_hash = hp.next();
    let action_hash = hp.next().unwrap_or("");
    let _delete_hash = hp.next();
    let _replace_hash = hp.next();
    let url_hash = hp.next().unwrap_or("");
    let add_hash = (!add_hash_raw.is_empty()).then(|| add_hash_raw.into());
    let has_hashes = !action_hash.is_empty() && !url_hash.is_empty();
    let full_id = if has_hashes {
        format!("{owner_id}_{id}_{action_hash}_{url_hash}")
    } else {
        format!("{owner_id}_{id}")
    };
    // Drop expiring signed `initial_url` when `full_id` already has reload hashes (~870 KB RAM saved on 3k tracks!)
    let initial_url = if has_hashes { None } else { initial_url };

    // Prefer the smaller 160x160 cover URL (second comma-separated entry in arr[14]) without Vec allocation
    let cover_url = arr
        .get(14)
        .and_then(|v| v.as_str())
        .and_then(|s| {
            let mut iter = s
                .split(',')
                .map(str::trim)
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"));
            let first = iter.next();
            iter.next().or(first)
        })
        .map(|u| u.into());

    Some(Track {
        id,
        owner_id,
        duration,
        title: title.into_boxed_str(),
        artist: artist.into_boxed_str(),
        full_id: full_id.into_boxed_str(),
        add_hash,
        cover_url,
        initial_url,
    })
}

#[inline]
fn parse_leading_digits_i64(s: &str) -> Option<i64> {
    let trimmed = s.trim_start();
    let end = trimmed
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    (end > 0).then(|| trimmed[..end].parse::<i64>().ok()).flatten()
}

fn extract_audios_id_from_str(s: &str) -> Option<i64> {
    let pos = s.find("audios")?;
    parse_leading_digits_i64(&s[pos + 6..]).filter(|&id| id > 0)
}

pub fn extract_user_id_from_html(html: &str) -> Option<i64> {
    for anchor in ["var vk = {", "window.vk = {", "vk = {"] {
        if let Some(pos) = html.find(anchor) {
            let slice = safe_slice(html, pos, pos + 600);
            for needle in ["\"id\":", "id: ", "id:", "\"uid\":"] {
                if let Some(p2) = slice.find(needle) {
                    if let Some(id) = parse_leading_digits_i64(&slice[p2 + needle.len()..]) {
                        if id > 0 {
                            return Some(id);
                        }
                    }
                }
            }
        }
    }
    for needle in ["\"vk_id\":", "\"uid\":"] {
        if let Some(pos) = html.find(needle) {
            if let Some(id) = parse_leading_digits_i64(&html[pos + needle.len()..]) {
                if id > 1000 {
                    return Some(id);
                }
            }
        }
    }
    None
}

pub fn clean_html_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.contains('<') && !trimmed.contains('&') {
        return trimmed.to_string();
    }

    let mut out = String::with_capacity(trimmed.len());
    let bytes = trimmed.as_bytes();
    let mut i = 0;
    let mut in_tag = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'<' {
            in_tag = true;
            i += 1;
            continue;
        }
        if b == b'>' {
            in_tag = false;
            i += 1;
            continue;
        }
        if in_tag {
            i += 1;
            continue;
        }
        if b == b'&' {
            let max_end = (i + 14).min(bytes.len());
            if let Some(semi_rel) = bytes[i + 1..max_end].iter().position(|&c| c == b';') {
                let ent = &trimmed[i + 1..i + 1 + semi_rel];
                let decoded = match ent {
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
        let ch = trimmed[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out.trim().to_string()
}

fn parse_semver(tag: &str) -> Option<(u32, u32, u32, bool)> {
    let clean = tag.trim().trim_start_matches(['v', 'V']);
    let (core, is_prerelease) = match clean.split_once('-') {
        Some((c, _)) => (c, true),
        None => (clean.split('+').next().unwrap_or(clean), false),
    };
    let core = core.split('+').next().unwrap_or(core);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch, !is_prerelease))
}

/// On-demand check for a newer release on GitHub. Never sends any VK data or cookies.
/// Returns `Ok(Some((latest_tag, html_url)))` when a newer version is available.
pub fn check_github_update(current_ver: &str) -> Result<Option<(String, String)>, String> {
    let agent = shared_get_agent();
    let resp = agent
        .get("https://api.github.com/repos/zxc5564/vk-tiny/releases/latest")
        .header("User-Agent", "VKTiny")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub: {e}"))?;
    let status = resp.status();
    if !(200..300).contains(&status) {
        return Err(format!("GitHub HTTP {status}"));
    }
    let mut body = String::new();
    resp.into_reader()
        .take(512 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("Read: {e}"))?;
    let val: Value = serde_json::from_str(&body).map_err(|e| format!("JSON: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Не удалось определить версию релиза.".to_string())?;
    let default_url = "https://github.com/zxc5564/vk-tiny/releases/latest";
    let html_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|u| {
            u.starts_with("https://github.com/")
                && !u.bytes().any(|b| b == b'\\' || b <= 0x20 || b == 0x7F)
        })
        .unwrap_or(default_url)
        .to_string();
    let cur = parse_semver(current_ver).unwrap_or((0, 0, 0, true));
    let remote = parse_semver(tag).unwrap_or((0, 0, 0, false));
    if remote > cur {
        Ok(Some((tag.to_string(), html_url)))
    } else {
        Ok(None)
    }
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
        let status = resp.status();
        assert!(status == 200 || status == 302, "Unexpected HTTP status: {status}");
        let body = read_vk_body_text(resp).expect("Body must decode cleanly");
        assert!(!body.is_empty());
    }

    #[test]
    fn detects_vk_auth_expired_responses() {
        let m_vk: Value =
            serde_json::from_str(r#"{"location":"https://login.vk.ru/?role=pda_frame"}"#).unwrap();
        let al_vk: Value = serde_json::from_str(r#"{"payload":["3",[]]}"#).unwrap();
        let ok_vk: Value = serde_json::from_str(r#"{"payload":["0",[]]}"#).unwrap();
        assert!(vk_response_is_auth_expired(&m_vk));
        assert!(vk_response_is_auth_expired(&al_vk));
        assert!(!vk_response_is_auth_expired(&ok_vk));
    }

    #[test]
    fn vk_url_allows_cookie_strictly_matches_https_vk_hosts() {
        assert!(vk_url_allows_cookie("https://vk.ru/al_audio.php"));
        assert!(vk_url_allows_cookie("https://m.vk.com/audio"));
        assert!(vk_url_allows_cookie("https://cs1.vkuseraudio.net/p1/a.mp3"));
        assert!(vk_url_allows_cookie("https://psv4.vkuseraudio.ru/s/v1/a.mp3"));
        assert!(!vk_url_allows_cookie("http://vk.ru/al_audio.php"));
        assert!(!vk_url_allows_cookie("https://evil.com/?r=https://vk.ru"));
        assert!(!vk_url_allows_cookie("https://notvk.ru/a.mp3"));
        assert!(!vk_url_allows_cookie("https://vk.ru.evil.com/a.mp3"));
    }
}
