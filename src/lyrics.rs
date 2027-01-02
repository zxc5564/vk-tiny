//! Multi-source lyrics engine (`Auto`, `lrc.red`, `LRCLIB`, `VK`) with enhanced word-by-word
//! LRC parsing, smart metadata cleaning, candidate scoring, and compact JSON disk cache.
//! Zero extra crates: reuses `crate::http::Agent` and `serde_json`.

use crate::config::{app_data_dir, atomic_write};
use crate::http::Agent as HttpAgent;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

const LYRICS_UA: &str = "VK-Tiny/1.5.1 (https://github.com/zxc5564/vk-tiny)";
const MAX_JSON_BYTES: u64 = 512 * 1024;
const MAX_LRC_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LyricsSource {
    #[default]
    Auto,
    LrcRed,
    LrcLib,
    Vk,
}

impl LyricsSource {
    #[inline]
    pub fn label(self, english: bool) -> &'static str {
        match self {
            Self::Auto => {
                if english {
                    "Auto"
                } else {
                    "Авто"
                }
            }
            Self::LrcRed => "lrc.red",
            Self::LrcLib => "LRCLIB",
            Self::Vk => "VK",
        }
    }

    #[inline]
    pub fn slug(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::LrcRed => "lrcred",
            Self::LrcLib => "lrclib",
            Self::Vk => "vk",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricsProvider {
    LrcRed,
    LrcLib,
    Vk,
}

impl LyricsProvider {
    #[inline]
    pub fn name(self) -> &'static str {
        match self {
            Self::LrcRed => "lrc.red",
            Self::LrcLib => "LRCLIB",
            Self::Vk => "VK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    pub start_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_ms: Option<u64>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<LyricWord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsData {
    pub provider: LyricsProvider,
    pub synced: bool,
    #[serde(default)]
    pub has_word_timing: bool,
    pub lines: Vec<LyricLine>,
    #[serde(default)]
    pub matched_title: String,
    #[serde(default)]
    pub matched_artist: String,
}

impl LyricsData {
    /// Returns the index of the currently active synced line using binary search (`O(log N)`).
    pub fn active_line_index(&self, pos_ms: u64) -> Option<usize> {
        if !self.synced || self.lines.is_empty() {
            return None;
        }
        let idx = self
            .lines
            .partition_point(|l| l.start_ms.unwrap_or(u64::MAX) <= pos_ms);
        if idx == 0 {
            return None;
        }
        let mut cur = idx - 1;
        // Skip empty sentinel lines if preceded by a lyric line.
        while cur > 0 && self.lines[cur].text.trim().is_empty() {
            cur -= 1;
        }
        self.lines[cur].start_ms.map(|_| cur)
    }

    /// Returns the active word index within a word-synced line (`lrc.red` enhanced LRC).
    pub fn active_word_index(&self, line_idx: usize, pos_ms: u64) -> Option<usize> {
        let line = self.lines.get(line_idx)?;
        if line.words.is_empty() {
            return None;
        }
        let idx = line.words.partition_point(|w| w.start_ms <= pos_ms);
        (idx > 0).then_some(idx - 1)
    }

    pub fn to_plain_text(&self) -> String {
        let mut out = String::with_capacity(self.lines.len() * 32);
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&line.text);
        }
        out
    }
}

fn lyrics_cache_dir() -> PathBuf {
    app_data_dir().join("cache").join("lyrics")
}

fn lyrics_cache_path(owner_id: i64, track_id: i64, source: LyricsSource) -> PathBuf {
    lyrics_cache_dir().join(format!("{owner_id}_{track_id}_{}.json", source.slug()))
}

pub fn load_cached_lyrics(owner_id: i64, track_id: i64, source: LyricsSource) -> Option<LyricsData> {
    let raw = fs::read(lyrics_cache_path(owner_id, track_id, source)).ok()?;
    if raw.len() > 256 * 1024 {
        return None;
    }
    let data: LyricsData = serde_json::from_slice(&raw).ok()?;
    (!data.lines.is_empty()).then_some(data)
}

pub fn save_cached_lyrics(owner_id: i64, track_id: i64, source: LyricsSource, data: &LyricsData) {
    let Ok(json) = serde_json::to_vec(data) else {
        return;
    };
    if json.len() > 256 * 1024 {
        return;
    }
    let path = lyrics_cache_path(owner_id, track_id, source);
    let _ = atomic_write(&path, &json);
}

/// Percent-encodes a UTF-8 query component per RFC 3986.
pub fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => {
                out.push('%');
                out.push(hex_upper(b >> 4));
                out.push(hex_upper(b & 0x0F));
            }
        }
    }
    out
}

#[inline]
fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

/// Strips common VK noise tags like `(prod. by ...)`, `(feat. ...)`, `[official video]`, etc.
/// Always preserves the original string if stripping would make it empty.
pub fn clean_track_meta(artist: &str, title: &str) -> (String, String) {
    let c_title = strip_title_noise(title);
    let c_artist = strip_feat_suffix(artist);
    (
        if c_artist.is_empty() {
            artist.trim().to_string()
        } else {
            c_artist
        },
        if c_title.is_empty() {
            title.trim().to_string()
        } else {
            c_title
        },
    )
}

fn strip_title_noise(input: &str) -> String {
    const NOISE_KEYWORDS: &[&str] = &[
        "prod", "official", "video", "audio", "lyric", "lyrics", "visualizer", "explicit",
        "clean", "radio edit", "music video", "hd", "hq", "4k", "vk", "feat", "ft.", "ft ",
        "с текстом", "премьера", "клип", "минус", "караоке",
    ];
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '(' || ch == '[' {
            let close = if ch == '(' { ')' } else { ']' };
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel].iter().collect();
                let low = inner.to_lowercase();
                if NOISE_KEYWORDS.iter().any(|k| low.contains(k)) {
                    i += rel + 2;
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }
    let trimmed = strip_feat_suffix(&out);
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_feat_suffix(input: &str) -> String {
    let low = input.to_lowercase();
    let mut cut = input.len();
    for marker in [" feat. ", " feat ", " ft. ", " ft ", " при уч. "] {
        if let Some(pos) = low.find(marker) {
            if pos > 0 && pos < cut {
                cut = pos;
            }
        }
    }
    input[..cut].trim().to_string()
}

/// Extracts the primary artist for fallback searches (`"Artist A, Artist B"` -> `"Artist A"`).
pub fn primary_artist(artist: &str) -> String {
    let cleaned = strip_feat_suffix(artist);
    for sep in [", ", " & ", " x ", " × ", " / "] {
        if let Some((first, _)) = cleaned.split_once(sep) {
            let t = first.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    cleaned.trim().to_string()
}

/// Normalizes a string for fuzzy title/artist matching across Unicode scripts.
pub fn normalize_cmp(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_alphanumeric() {
            let mapped = if ch == 'ё' { 'е' } else { ch };
            out.push(mapped);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn token_overlap(a: &str, b: &str) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let ta: Vec<&str> = a.split_whitespace().collect();
    let tb: Vec<&str> = b.split_whitespace().collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let hits = ta.iter().filter(|w| tb.contains(w)).count() as f32;
    hits / (ta.len().max(tb.len()) as f32)
}

/// Scores a lyrics search candidate against the requested `(artist, title, duration_sec)`.
pub fn score_candidate(
    want_artist: &str,
    want_title: &str,
    want_dur_s: u32,
    got_artist: &str,
    got_title: &str,
    got_dur_s: Option<f64>,
) -> i32 {
    let wa = normalize_cmp(want_artist);
    let wt = normalize_cmp(want_title);
    let ga = normalize_cmp(got_artist);
    let gt = normalize_cmp(got_title);
    let pa = normalize_cmp(&primary_artist(want_artist));

    let mut score = 0i32;

    if !wt.is_empty() && !gt.is_empty() {
        if wt == gt {
            score += 60;
        } else if gt.contains(&wt) || wt.contains(&gt) {
            score += 36;
        } else {
            let ov = token_overlap(&wt, &gt);
            if ov >= 0.6 {
                score += 24;
            } else if ov >= 0.34 {
                score += 10;
            } else {
                score -= 50;
            }
        }
    }

    if !wa.is_empty() && !ga.is_empty() {
        if wa == ga || (!pa.is_empty() && pa == ga) {
            score += 45;
        } else if ga.contains(&wa)
            || wa.contains(&ga)
            || (!pa.is_empty() && (ga.contains(&pa) || pa.contains(&ga)))
        {
            score += 30;
        } else {
            let ov = token_overlap(&wa, &ga);
            if ov >= 0.5 {
                score += 18;
            } else {
                score -= 35;
            }
        }
    }

    if want_dur_s > 0 {
        if let Some(d) = got_dur_s.filter(|v| v.is_finite() && *v > 0.0) {
            let diff = (d - want_dur_s as f64).abs();
            if diff <= 2.5 {
                score += 30;
            } else if diff <= 6.0 {
                score += 20;
            } else if diff <= 12.0 {
                score += 5;
            } else if diff > 25.0 {
                score -= 25;
            }
        }
    }

    score
}

/// Parses standard LRC (`[mm:ss.xx]`) and enhanced word-by-word LRC (`<mm:ss.xx>word`).
pub fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    let mut offset_ms: i64 = 0;
    let mut parsed: Vec<LyricLine> = Vec::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim_start_matches('\u{FEFF}').trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Check metadata tags like `[ti:...]`, `[ar:...]`, `[offset:+150]`
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            if let Some(off_s) = inner
                .strip_prefix("offset:")
                .or_else(|| inner.strip_prefix("OFFSET:"))
            {
                if let Ok(v) = off_s.trim().parse::<i64>() {
                    offset_ms = v.clamp(-60_000, 60_000);
                }
                continue;
            }
            if is_metadata_tag(inner) {
                continue;
            }
        }

        let mut rest = trimmed;
        let mut timestamps: Vec<u64> = Vec::new();
        while let Some(after_open) = rest.strip_prefix('[') {
            let Some(close_idx) = after_open.find(']') else {
                break;
            };
            let tag = &after_open[..close_idx];
            if let Some(ms) = parse_timestamp_ms(tag) {
                timestamps.push(ms);
                rest = &after_open[close_idx + 1..];
            } else if is_metadata_tag(tag) {
                rest = "";
                timestamps.clear();
                break;
            } else {
                break;
            }
        }
        if timestamps.is_empty() {
            continue;
        }

        let (plain_text, words) = parse_inline_word_tags(rest.trim_start(), offset_ms);
        if plain_text.is_empty() {
            continue;
        }
        for (i, ts) in timestamps.iter().enumerate() {
            let adj = (*ts as i64 - offset_ms).max(0) as u64;
            let w_vec = if i == 0 {
                words.clone()
            } else {
                Vec::new()
            };
            parsed.push(LyricLine {
                start_ms: Some(adj),
                text: plain_text.clone(),
                words: w_vec,
            });
        }
    }

    parsed.sort_by_key(|l| l.start_ms.unwrap_or(u64::MAX));
    parsed
}

fn is_metadata_tag(tag: &str) -> bool {
    const META: &[&str] = &[
        "ti:", "ar:", "al:", "au:", "by:", "re:", "ve:", "length:", "offset:", "lr:", "id:",
        "la:", "tool:", "encoding:",
    ];
    let low = tag.trim().to_ascii_lowercase();
    META.iter().any(|p| low.starts_with(p))
}

fn parse_timestamp_ms(tag: &str) -> Option<u64> {
    let (mm_s, sec_part) = tag.trim().split_once(':')?;
    let mins = mm_s.parse::<u64>().ok()?;
    let (ss_s, frac_ms) = if let Some((s, frac)) = sec_part.split_once('.') {
        (s, parse_frac_ms(frac)?)
    } else if let Some((s, frac)) = sec_part.split_once(':') {
        (s, parse_frac_ms(frac)?)
    } else {
        (sec_part, 0)
    };
    let secs = ss_s.parse::<u64>().ok()?;
    if secs >= 60 {
        return None;
    }
    Some(mins.saturating_mul(60_000).saturating_add(secs.saturating_mul(1000)).saturating_add(frac_ms))
}

fn parse_frac_ms(frac: &str) -> Option<u64> {
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = match frac.len() {
        1 => frac.parse::<u64>().ok()? * 100,
        2 => frac.parse::<u64>().ok()? * 10,
        _ => frac[..3].parse::<u64>().ok()?,
    };
    Some(val)
}

/// Parses enhanced LRC word tags like `<00:30.53>Listen <00:30.91>to <00:31.11>the`.
fn parse_inline_word_tags(s: &str, offset_ms: i64) -> (String, Vec<LyricWord>) {
    if !s.contains('<') {
        return (s.trim().to_string(), Vec::new());
    }
    let mut words: Vec<LyricWord> = Vec::new();
    let mut plain = String::with_capacity(s.len());
    let mut rest = s;
    let mut pending_ts: Option<u64> = None;

    while let Some(open) = rest.find('<') {
        let before = &rest[..open];
        if !before.is_empty() {
            plain.push_str(before);
            if let Some(ts) = pending_ts.take() {
                if !before.is_empty() {
                    words.push(LyricWord {
                        start_ms: ts,
                        text: before.to_string(),
                    });
                }
            }
        }
        let after = &rest[open + 1..];
        let Some(close) = after.find('>') else {
            plain.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let tag = &after[..close];
        if let Some(ms) = parse_timestamp_ms(tag) {
            pending_ts = Some((ms as i64 - offset_ms).max(0) as u64);
            rest = &after[close + 1..];
        } else {
            // Non-timestamp angle brackets — keep verbatim.
            plain.push_str(&rest[open..open + 1 + close + 1]);
            rest = &after[close + 1..];
        }
    }
    if !rest.is_empty() {
        plain.push_str(rest);
        if let Some(ts) = pending_ts.take() {
            words.push(LyricWord {
                start_ms: ts,
                text: rest.to_string(),
            });
        }
    }
    // Drop trailing pure-whitespace word timing sentinel.
    while words.last().is_some_and(|w| w.text.trim().is_empty()) {
        words.pop();
    }
    let plain_trim = plain.trim().to_string();
    let words_clean = if words.iter().any(|w| !w.text.trim().is_empty()) {
        words
    } else {
        Vec::new()
    };
    (plain_trim, words_clean)
}

pub fn parse_plain_lyrics(raw: &str) -> Vec<LyricLine> {
    let mut lines: Vec<String> = raw
        .lines()
        .map(|l| l.trim_end_matches('\r').trim().to_string())
        .collect();
    while lines.first().is_some_and(|s| s.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|s| s.is_empty()) {
        lines.pop();
    }
    // Collapse consecutive blank lines to at most one.
    let mut out = Vec::with_capacity(lines.len());
    let mut prev_blank = false;
    for text in lines {
        let blank = text.is_empty();
        if blank && prev_blank {
            continue;
        }
        prev_blank = blank;
        out.push(LyricLine {
            start_ms: None,
            text,
            words: Vec::new(),
        });
    }
    out
}

fn http_get_text(agent: &HttpAgent, url: &str, max_bytes: u64) -> Result<String, String> {
    let resp = agent
        .get(url)
        .header("User-Agent", LYRICS_UA)
        .header("Accept", "application/json, text/plain;q=0.9, */*;q=0.5")
        .call()
        .map_err(|e| format!("HTTP: {e}"))?;
    let status = resp.status();
    if status == 404 {
        return Err("not found".into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let mut buf = Vec::with_capacity(8192);
    resp.into_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read: {e}"))?;
    if buf.len() as u64 > max_bytes {
        return Err("response too large".into());
    }
    String::from_utf8(buf).map_err(|_| "invalid UTF-8".into())
}

fn is_valid_isrc(s: &str) -> bool {
    (8..=20).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn fetch_lrcred(
    artist: &str,
    title: &str,
    duration_sec: u32,
) -> Result<LyricsData, String> {
    let agent = HttpAgent::new(5, true);
    let (ca, ct) = clean_track_meta(artist, title);
    let mut queries = vec![format!("{ca} {ct}").trim().to_string()];
    let pa = primary_artist(&ca);
    if !pa.is_empty() && pa != ca {
        queries.push(format!("{pa} {ct}").trim().to_string());
    }

    let mut best: Option<(i32, String, String, String)> = None; // (score, isrc, title, artist)
    for q in queries {
        if q.is_empty() {
            continue;
        }
        let url = format!("https://lrc.red/search.json?q={}", url_encode_component(&q));
        let Ok(body) = http_get_text(&agent, &url, MAX_JSON_BYTES) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        let Some(hits) = val.get("hits").and_then(|v| v.as_array()) else {
            continue;
        };
        for hit in hits.iter().take(12) {
            let Some(isrc) = hit.get("isrc").and_then(|v| v.as_str()) else {
                continue;
            };
            if !is_valid_isrc(isrc) {
                continue;
            }
            let ht = hit.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let ha = hit.get("artist").and_then(|v| v.as_str()).unwrap_or("");
            let hd = hit.get("duration").and_then(|v| v.as_f64());
            let sc = score_candidate(&ca, &ct, duration_sec, ha, ht, hd);
            if sc >= 45 && best.as_ref().is_none_or(|b| sc > b.0) {
                best = Some((sc, isrc.to_string(), ht.to_string(), ha.to_string()));
            }
        }
        if best.as_ref().is_some_and(|b| b.0 >= 90) {
            break;
        }
    }

    let Some((_, isrc, matched_title, matched_artist)) = best else {
        return Err("lrc.red: не найдено".into());
    };
    let lrc_url = format!("https://lrc.red/s/{isrc}.lrc");
    let raw_lrc = http_get_text(&agent, &lrc_url, MAX_LRC_BYTES)?;
    let lines = parse_lrc(&raw_lrc);
    if !lines.is_empty() {
        let has_word_timing = lines.iter().any(|l| !l.words.is_empty());
        return Ok(LyricsData {
            provider: LyricsProvider::LrcRed,
            synced: true,
            has_word_timing,
            lines,
            matched_title,
            matched_artist,
        });
    }
    let plain = parse_plain_lyrics(&raw_lrc);
    if plain.is_empty() {
        return Err("lrc.red: пустой текст".into());
    }
    Ok(LyricsData {
        provider: LyricsProvider::LrcRed,
        synced: false,
        has_word_timing: false,
        lines: plain,
        matched_title,
        matched_artist,
    })
}

fn parse_lrclib_item(item: &Value) -> Option<LyricsData> {
    let matched_title = item
        .get("trackName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let matched_artist = item
        .get("artistName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(synced) = item
        .get("syncedLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        let lines = parse_lrc(synced);
        if !lines.is_empty() {
            let has_word_timing = lines.iter().any(|l| !l.words.is_empty());
            return Some(LyricsData {
                provider: LyricsProvider::LrcLib,
                synced: true,
                has_word_timing,
                lines,
                matched_title,
                matched_artist,
            });
        }
    }
    if let Some(plain) = item
        .get("plainLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        let lines = parse_plain_lyrics(plain);
        if !lines.is_empty() {
            return Some(LyricsData {
                provider: LyricsProvider::LrcLib,
                synced: false,
                has_word_timing: false,
                lines,
                matched_title,
                matched_artist,
            });
        }
    }
    if item
        .get("instrumental")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Some(LyricsData {
            provider: LyricsProvider::LrcLib,
            synced: false,
            has_word_timing: false,
            lines: vec![LyricLine {
                start_ms: None,
                text: "♪ Instrumental".into(),
                words: Vec::new(),
            }],
            matched_title,
            matched_artist,
        });
    }
    None
}

fn fetch_lrclib(
    artist: &str,
    title: &str,
    duration_sec: u32,
) -> Result<LyricsData, String> {
    let agent = HttpAgent::new(5, true);
    let (ca, ct) = clean_track_meta(artist, title);
    let pa = primary_artist(&ca);

    // 1) Fast exact lookup via `/api/get`
    if !ca.is_empty() && !ct.is_empty() {
        let mut get_url = format!(
            "https://lrclib.net/api/get?artist_name={}&track_name={}",
            url_encode_component(&ca),
            url_encode_component(&ct)
        );
        if duration_sec > 0 {
            get_url.push_str(&format!("&duration={duration_sec}"));
        }
        if let Ok(body) = http_get_text(&agent, &get_url, MAX_JSON_BYTES) {
            if let Ok(val) = serde_json::from_str::<Value>(&body) {
                if let Some(d) = parse_lrclib_item(&val) {
                    if d.synced {
                        return Ok(d);
                    }
                    // Keep plain only as fallback while checking search for synced.
                    let plain_fallback = d;
                    if let Ok(s) = search_lrclib(&agent, &ca, &pa, &ct, duration_sec) {
                        if s.synced {
                            return Ok(s);
                        }
                    }
                    return Ok(plain_fallback);
                }
            }
        }
    }

    search_lrclib(&agent, &ca, &pa, &ct, duration_sec)
}

fn search_lrclib(
    agent: &HttpAgent,
    ca: &str,
    pa: &str,
    ct: &str,
    duration_sec: u32,
) -> Result<LyricsData, String> {
    let mut urls = Vec::with_capacity(3);
    if !ct.is_empty() && !ca.is_empty() {
        urls.push(format!(
            "https://lrclib.net/api/search?track_name={}&artist_name={}",
            url_encode_component(ct),
            url_encode_component(ca)
        ));
    }
    if !ct.is_empty() && !pa.is_empty() && pa != ca {
        urls.push(format!(
            "https://lrclib.net/api/search?track_name={}&artist_name={}",
            url_encode_component(ct),
            url_encode_component(pa)
        ));
    }
    let q = format!("{pa} {ct}").trim().to_string();
    if !q.is_empty() {
        urls.push(format!(
            "https://lrclib.net/api/search?q={}",
            url_encode_component(&q)
        ));
    }

    let mut best_synced: Option<(i32, LyricsData)> = None;
    let mut best_plain: Option<(i32, LyricsData)> = None;
    for url in urls {
        let Ok(body) = http_get_text(agent, &url, MAX_JSON_BYTES) else {
            continue;
        };
        let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&body) else {
            continue;
        };
        for item in arr.iter().take(15) {
            let ht = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
            let ha = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
            let hd = item.get("duration").and_then(|v| v.as_f64());
            let sc = score_candidate(ca, ct, duration_sec, ha, ht, hd);
            if sc < 40 {
                continue;
            }
            let Some(data) = parse_lrclib_item(item) else {
                continue;
            };
            if data.synced {
                if best_synced.as_ref().is_none_or(|b| sc > b.0) {
                    best_synced = Some((sc, data));
                }
            } else if best_plain.as_ref().is_none_or(|b| sc > b.0) {
                best_plain = Some((sc, data));
            }
        }
        if best_synced.as_ref().is_some_and(|b| b.0 >= 90) {
            break;
        }
    }

    if let Some((_, d)) = best_synced {
        return Ok(d);
    }
    if let Some((_, d)) = best_plain {
        return Ok(d);
    }
    Err("LRCLIB: не найдено".into())
}

/// Fetches lyrics according to `source` (checking local disk cache unless `force_refresh`).
/// In `Auto` mode: prefers word/line-synced `lrc.red`, then synced `LRCLIB`, then plain from
/// `lrc.red` / `LRCLIB`, and finally `VK`.
pub fn fetch_lyrics(
    owner_id: i64,
    track_id: i64,
    artist: &str,
    title: &str,
    duration_sec: u32,
    source: LyricsSource,
    force_refresh: bool,
    vk_fetch: impl FnOnce() -> Result<String, String>,
) -> Result<LyricsData, String> {
    if !force_refresh {
        if let Some(cached) = load_cached_lyrics(owner_id, track_id, source) {
            return Ok(cached);
        }
    }

    let result = match source {
        LyricsSource::LrcRed => fetch_lrcred(artist, title, duration_sec),
        LyricsSource::LrcLib => fetch_lrclib(artist, title, duration_sec),
        LyricsSource::Vk => vk_fetch().and_then(|txt| {
            let lines = parse_plain_lyrics(&txt);
            if lines.is_empty() {
                Err("VK: пустой текст".into())
            } else {
                Ok(LyricsData {
                    provider: LyricsProvider::Vk,
                    synced: false,
                    has_word_timing: false,
                    lines,
                    matched_title: title.to_string(),
                    matched_artist: artist.to_string(),
                })
            }
        }),
        LyricsSource::Auto => {
            let mut plain_fallback: Option<LyricsData> = None;
            let red = fetch_lrcred(artist, title, duration_sec);
            if let Ok(d) = red {
                if d.synced {
                    save_cached_lyrics(owner_id, track_id, source, &d);
                    return Ok(d);
                }
                plain_fallback = Some(d);
            }
            let lib = fetch_lrclib(artist, title, duration_sec);
            if let Ok(d) = lib {
                if d.synced {
                    save_cached_lyrics(owner_id, track_id, source, &d);
                    return Ok(d);
                }
                if plain_fallback.is_none() {
                    plain_fallback = Some(d);
                }
            }
            if let Some(d) = plain_fallback {
                Ok(d)
            } else {
                match vk_fetch() {
                    Ok(txt) => {
                        let lines = parse_plain_lyrics(&txt);
                        if lines.is_empty() {
                            Err("Текст не найден".into())
                        } else {
                            Ok(LyricsData {
                                provider: LyricsProvider::Vk,
                                synced: false,
                                has_word_timing: false,
                                lines,
                                matched_title: title.to_string(),
                                matched_artist: artist.to_string(),
                            })
                        }
                    }
                    Err(_) => Err("Текст не найден".into()),
                }
            }
        }
    };

    if let Ok(ref data) = result {
        save_cached_lyrics(owner_id, track_id, source, data);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_multi_timestamp_lrc_with_offset() {
        let raw = "\
[ti:Test Song]
[ar:Tester]
[offset:500]
[00:10.00]First line
[00:20.25][01:05.500]Chorus line
[00:30.00]
";
        let lines = parse_lrc(raw);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].start_ms, Some(9_500));
        assert_eq!(lines[0].text, "First line");
        assert_eq!(lines[1].start_ms, Some(19_750));
        assert_eq!(lines[1].text, "Chorus line");
        assert_eq!(lines[2].start_ms, Some(65_000));
        assert_eq!(lines[2].text, "Chorus line");
    }

    #[test]
    fn parses_lrcred_enhanced_word_lrc() {
        let raw = "\
[ti:The Chain]
[00:30.53]<00:30.53>Listen <00:30.91>to <00:31.11>the <00:31.31>wind <00:31.73>blow <00:33.44>
[00:53.62]<00:53.62>
";
        let lines = parse_lrc(raw);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].start_ms, Some(30_530));
        assert_eq!(lines[0].text, "Listen to the wind blow");
        assert_eq!(lines[0].words.len(), 5);
        assert_eq!(lines[0].words[0].start_ms, 30_530);
        assert_eq!(lines[0].words[0].text, "Listen ");
        assert_eq!(lines[0].words[4].start_ms, 31_730);
    }

    #[test]
    fn active_line_and_word_lookup_binary_search() {
        let data = LyricsData {
            provider: LyricsProvider::LrcRed,
            synced: true,
            has_word_timing: true,
            lines: parse_lrc(
                "[00:05.00]<00:05.00>One <00:05.50>two\n[00:10.00]<00:10.00>Three <00:11.00>four\n",
            ),
            matched_title: "T".into(),
            matched_artist: "A".into(),
        };
        assert_eq!(data.active_line_index(4_999), None);
        assert_eq!(data.active_line_index(5_200), Some(0));
        assert_eq!(data.active_word_index(0, 5_200), Some(0));
        assert_eq!(data.active_word_index(0, 5_600), Some(1));
        assert_eq!(data.active_line_index(12_000), Some(1));
    }

    #[test]
    fn cleans_noisy_vk_metadata_and_scores_matches() {
        let (a, t) = clean_track_meta("ЛСП feat. Oxxxymiron", "Тело (prod. by X) [Official Video]");
        assert_eq!(a, "ЛСП");
        assert_eq!(t, "Тело");
        assert_eq!(primary_artist("takizava, dekma"), "takizava");

        let good = score_candidate("ЛСП", "Тело", 224, "ЛСП", "Тело", Some(223.8));
        let bad = score_candidate("ЛСП", "Тело", 224, "Other Artist", "Wrong Song", Some(180.0));
        assert!(good >= 120);
        assert!(bad < 0);
    }

    #[test]
    fn url_encodes_cyrillic_and_spaces() {
        assert_eq!(
            url_encode_component("ЛСП Тело"),
            "%D0%9B%D0%A1%D0%9F%20%D0%A2%D0%B5%D0%BB%D0%BE"
        );
    }
}
