//! Zero-overhead native ListenBrainz scrobbling client (`https://api.listenbrainz.org`).
//! - Completely inert (0 threads, 0 handles, 0 RAM, 0 network) when disabled or without a token.
//! - Runs all HTTP requests on a lazy background worker thread so the Win32 UI NEVER blocks.
//! - Uses zero hardcoded usernames or tokens: every user supplies their own token via Settings.

use crate::http;
use serde::Serialize;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SUBMIT_URL: &str = "https://api.listenbrainz.org/1/submit-listens";
const VALIDATE_URL: &str = "https://api.listenbrainz.org/1/validate-token";
const MAX_PENDING_SINGLES: usize = 20;
const MIN_SCROBBLE_DURATION_MS: u64 = 30_000;
const MAX_SCROBBLE_THRESHOLD_MS: u64 = 240_000;
const CLIENT_NAME: &str = "VK Tiny";
const USER_AGENT: &str = concat!(
    "VK-Tiny/",
    env!("CARGO_PKG_VERSION"),
    " ( https://github.com/zxc5564/vk-tiny )"
);

pub type StatusCallback = Arc<dyn Fn(Result<&'static str, String>) + Send + Sync>;

#[derive(Clone, Debug)]
struct ListenItem {
    artist: String,
    title: String,
    duration_ms: u64,
    listened_at: i64,
    attempts: u8,
}

struct NowPlayingItem {
    artist: String,
    title: String,
    duration_ms: u64,
}

struct WorkerState {
    token: Option<String>,
    token_ver: u64,
    auth_failed_ver: u64,
    pending_now: Option<NowPlayingItem>,
    pending_singles: VecDeque<ListenItem>,
    retry_after: Option<Instant>,
    stopped: bool,
}

pub struct ListenBrainzClient {
    shared: Option<Arc<(Mutex<WorkerState>, Condvar)>>,
    worker: Option<JoinHandle<()>>,
    token: Option<String>,
    token_ver: u64,
    on_status: Option<StatusCallback>,
}

impl ListenBrainzClient {
    pub fn new() -> Self {
        Self {
            shared: None,
            worker: None,
            token: None,
            token_ver: 0,
            on_status: None,
        }
    }

    pub fn set_status_callback(&mut self, cb: StatusCallback) {
        self.on_status = Some(cb);
    }

    pub fn set_token(&mut self, token: Option<String>) {
        let cleaned = token.and_then(|t| sanitize_token(&t).ok());
        if self.token == cleaned {
            return;
        }
        self.token = cleaned.clone();
        self.token_ver = self.token_ver.wrapping_add(1);
        if let Some(ref shared) = self.shared {
            if let Ok(mut st) = shared.0.lock() {
                st.token = cleaned;
                st.token_ver = self.token_ver;
                st.pending_now = None;
                st.pending_singles.clear();
                st.retry_after = None;
                shared.1.notify_one();
            }
        }
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    fn ensure_worker(&mut self) -> Option<&Arc<(Mutex<WorkerState>, Condvar)>> {
        if self.shared.is_none() {
            let shared = Arc::new((
                Mutex::new(WorkerState {
                    token: self.token.clone(),
                    token_ver: self.token_ver,
                    auth_failed_ver: u64::MAX,
                    pending_now: None,
                    pending_singles: VecDeque::new(),
                    retry_after: None,
                    stopped: false,
                }),
                Condvar::new(),
            ));
            let bg = shared.clone();
            let cb = self.on_status.clone();
            let handle = thread::Builder::new()
                .name("vk-listenbrainz".into())
                .spawn(move || worker_loop(bg, cb))
                .ok()?;
            self.shared = Some(shared);
            self.worker = Some(handle);
        }
        self.shared.as_ref()
    }

    pub fn reset(&mut self) {
        if let Some(ref shared) = self.shared {
            if let Ok(mut st) = shared.0.lock() {
                st.pending_now = None;
                st.pending_singles.clear();
            }
        }
    }

    pub fn submit_playing_now(&mut self, artist: &str, title: &str, duration_ms: u64) {
        if self.token.is_none() || artist.trim().is_empty() || title.trim().is_empty() {
            return;
        }
        let item = NowPlayingItem {
            artist: artist.trim().to_string(),
            title: title.trim().to_string(),
            duration_ms,
        };
        let Some(shared) = self.ensure_worker() else {
            return;
        };
        if let Ok(mut st) = shared.0.lock() {
            if !st.stopped && st.token.is_some() {
                st.pending_now = Some(item);
                shared.1.notify_one();
            }
        }
    }

    pub fn submit_single(&mut self, artist: &str, title: &str, duration_ms: u64) {
        if self.token.is_none() || artist.trim().is_empty() || title.trim().is_empty() {
            return;
        }
        let listened_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        if listened_at <= 0 {
            return;
        }
        let item = ListenItem {
            artist: artist.trim().to_string(),
            title: title.trim().to_string(),
            duration_ms,
            listened_at,
            attempts: 0,
        };
        let Some(shared) = self.ensure_worker() else {
            return;
        };
        if let Ok(mut st) = shared.0.lock() {
            if !st.stopped && st.token.is_some() {
                if st.pending_singles.len() >= MAX_PENDING_SINGLES {
                    st.pending_singles.pop_front();
                }
                st.pending_singles.push_back(item);
                shared.1.notify_one();
            }
        }
    }
}

impl Drop for ListenBrainzClient {
    fn drop(&mut self) {
        if let Some(ref shared) = self.shared {
            if let Ok(mut st) = shared.0.lock() {
                st.stopped = true;
                st.pending_now = None;
                st.pending_singles.clear();
                shared.1.notify_one();
            }
        }
        // Detach without blocking UI exit if network is slow or hung.
        let _ = self.worker.take();
    }
}

/// Validates and trims a ListenBrainz user token (rejects control chars, whitespace, non-ASCII).
pub fn sanitize_token(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("Empty token".to_string());
    }
    if t.len() < 8 || t.len() > 128 || !t.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Invalid token format".to_string());
    }
    Ok(t.to_string())
}

/// Standard ListenBrainz scrobble threshold:
/// - Tracks shorter than 30s are skipped (`None`).
/// - Otherwise `min(duration / 2, 4 minutes)`.
/// - Unknown duration (`0`) falls back to 4 minutes.
pub fn scrobble_threshold_ms(duration_ms: u64) -> Option<u64> {
    if duration_ms > 0 && duration_ms < MIN_SCROBBLE_DURATION_MS {
        return None;
    }
    if duration_ms == 0 {
        return Some(MAX_SCROBBLE_THRESHOLD_MS);
    }
    Some((duration_ms / 2).min(MAX_SCROBBLE_THRESHOLD_MS))
}

#[derive(Serialize)]
struct AdditionalInfo<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u64>,
    media_player: &'a str,
    submission_client: &'a str,
}

#[derive(Serialize)]
struct TrackMetadata<'a> {
    artist_name: &'a str,
    track_name: &'a str,
    additional_info: AdditionalInfo<'a>,
}

#[derive(Serialize)]
struct PayloadItem<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    listened_at: Option<i64>,
    track_metadata: TrackMetadata<'a>,
}

#[derive(Serialize)]
struct ListenPayload<'a> {
    listen_type: &'a str,
    payload: [PayloadItem<'a>; 1],
}

fn build_listen_payload<'a>(
    listen_type: &'a str,
    artist: &'a str,
    title: &'a str,
    duration_ms: u64,
    listened_at: Option<i64>,
) -> ListenPayload<'a> {
    ListenPayload {
        listen_type,
        payload: [PayloadItem {
            listened_at,
            track_metadata: TrackMetadata {
                artist_name: artist,
                track_name: title,
                additional_info: AdditionalInfo {
                    duration_ms: (duration_ms > 0).then_some(duration_ms),
                    media_player: CLIENT_NAME,
                    submission_client: CLIENT_NAME,
                },
            },
        }],
    }
}

/// Validates a user token against `GET https://api.listenbrainz.org/1/validate-token`.
/// Returns `(sanitized_token, user_name)`.
pub fn validate_token(raw: &str) -> Result<(String, String), String> {
    let token = sanitize_token(raw)?;
    let agent = http::shared_api_agent();
    let auth = format!("Token {token}");
    let resp = agent
        .get(VALIDATE_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .header("Authorization", &auth)
        .call()
        .map_err(|e| format!("ListenBrainz: {e}"))?;
    let status = resp.status();
    let mut body = String::new();
    resp.into_reader()
        .take(64 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("ListenBrainz: {e}"))?;
    if status == 401 || status == 403 {
        return Err("Token rejected".to_string());
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let val: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("ListenBrainz JSON: {e}"))?;
    if val.get("valid").and_then(|v| v.as_bool()) == Some(true) {
        let user = val
            .get("user_name")
            .and_then(|v| v.as_str())
            .unwrap_or("OK")
            .to_string();
        Ok((token, user))
    } else {
        Err("Token invalid".to_string())
    }
}

enum SubmitOutcome {
    Ok,
    AuthFailed(String),
    Retryable(String),
    Fatal(String),
}

fn post_listen(agent: &http::Agent, token: &str, body: &ListenPayload<'_>) -> SubmitOutcome {
    let payload = match serde_json::to_string(body) {
        Ok(s) => s,
        Err(e) => return SubmitOutcome::Fatal(format!("JSON: {e}")),
    };
    let auth = format!("Token {token}");
    let resp = agent
        .post(SUBMIT_URL)
        .header("User-Agent", USER_AGENT)
        .header("Accept", "application/json")
        .header("Authorization", &auth)
        .header("Content-Type", "application/json")
        .send_str(payload.as_str());
    match resp {
        Ok(r) => {
            let status = r.status();
            let mut body_txt = String::new();
            let _ = r
                .into_reader()
                .take(8 * 1024)
                .read_to_string(&mut body_txt);
            let detail = body_txt.trim();
            let short = if detail.is_empty() {
                format!("HTTP {status}")
            } else {
                let mut end = detail.len().min(120);
                while end > 0 && !detail.is_char_boundary(end) {
                    end -= 1;
                }
                format!("HTTP {status}: {}", &detail[..end])
            };
            match status {
                200..=299 => SubmitOutcome::Ok,
                401 | 403 => SubmitOutcome::AuthFailed(short),
                429 | 500..=599 => SubmitOutcome::Retryable(short),
                _ => SubmitOutcome::Fatal(short),
            }
        }
        Err(e) => SubmitOutcome::Retryable(format!("{e}")),
    }
}

fn worker_loop(shared: Arc<(Mutex<WorkerState>, Condvar)>, on_status: Option<StatusCallback>) {
    let agent = http::shared_api_agent();
    loop {
        let job = {
            let Ok(mut st) = shared.0.lock() else {
                return;
            };
            while !st.stopped {
                let auth_ok = st.token.is_some() && st.auth_failed_ver != st.token_ver;
                if auth_ok {
                    if let Some(deadline) = st.retry_after {
                        let now = Instant::now();
                        if now < deadline {
                            st = match shared.1.wait_timeout(st, deadline - now) {
                                Ok((g, _)) => g,
                                Err(_) => return,
                            };
                            continue;
                        }
                        st.retry_after = None;
                    }
                    if st.pending_now.is_some() || !st.pending_singles.is_empty() {
                        break;
                    }
                }
                st = match shared.1.wait(st) {
                    Ok(g) => g,
                    Err(_) => return,
                };
            }
            if st.stopped {
                return;
            }
            let Some(token) = st.token.clone() else {
                continue;
            };
            let ver = st.token_ver;
            // Prefer `single` listens first so completions aren't delayed behind rapid skips.
            if let Some(s) = st.pending_singles.pop_front() {
                (token, ver, None, Some(s))
            } else if let Some(n) = st.pending_now.take() {
                (token, ver, Some(n), None)
            } else {
                continue;
            }
        };

        let (token, ver, now_opt, single_opt) = job;
        if let Some(item) = single_opt {
            let payload = build_listen_payload(
                "single",
                &item.artist,
                &item.title,
                item.duration_ms,
                Some(item.listened_at),
            );
            match post_listen(agent, &token, &payload) {
                SubmitOutcome::Ok => {
                    if let Some(ref cb) = on_status {
                        cb(Ok("single"));
                    }
                }
                SubmitOutcome::Fatal(err) => {
                    if let Some(ref cb) = on_status {
                        cb(Err(format!("single {err}")));
                    }
                }
                SubmitOutcome::AuthFailed(err) => {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.token_ver == ver {
                            st.auth_failed_ver = ver;
                            st.pending_now = None;
                            st.pending_singles.clear();
                        }
                    }
                    if let Some(ref cb) = on_status {
                        cb(Err(format!("auth {err}")));
                    }
                }
                SubmitOutcome::Retryable(err) => {
                    if item.attempts < 2 {
                        let mut retry = item;
                        retry.attempts += 1;
                        let mut dropped = false;
                        if let Ok(mut st) = shared.0.lock() {
                            if !st.stopped && st.token_ver == ver {
                                if st.pending_singles.len() < MAX_PENDING_SINGLES {
                                    st.pending_singles.push_back(retry);
                                    st.retry_after = Some(Instant::now() + Duration::from_secs(5));
                                } else {
                                    dropped = true;
                                }
                            }
                        }
                        if dropped {
                            if let Some(ref cb) = on_status {
                                cb(Err(format!("single dropped (queue full): {err}")));
                            }
                        }
                    } else if let Some(ref cb) = on_status {
                        cb(Err(format!("single {err}")));
                    }
                }
            }
        } else if let Some(item) = now_opt {
            let payload =
                build_listen_payload("playing_now", &item.artist, &item.title, item.duration_ms, None);
            match post_listen(agent, &token, &payload) {
                SubmitOutcome::Ok => {
                    if let Some(ref cb) = on_status {
                        cb(Ok("playing_now"));
                    }
                }
                SubmitOutcome::AuthFailed(err) => {
                    if let Ok(mut st) = shared.0.lock() {
                        if st.token_ver == ver {
                            st.auth_failed_ver = ver;
                            st.pending_now = None;
                            st.pending_singles.clear();
                        }
                    }
                    if let Some(ref cb) = on_status {
                        cb(Err(format!("auth {err}")));
                    }
                }
                SubmitOutcome::Fatal(err) | SubmitOutcome::Retryable(err) => {
                    if let Some(ref cb) = on_status {
                        cb(Err(format!("playing_now {err}")));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_token_rejects_bad_input() {
        assert!(sanitize_token("").is_err());
        assert!(sanitize_token("   ").is_err());
        assert!(sanitize_token("abc\r\nX-Bad: 1").is_err());
        assert!(sanitize_token("has space token").is_err());
        assert!(sanitize_token("short").is_err());
        assert_eq!(
            sanitize_token("  12345678-abcd-ef01-2345-6789abcdef01  ").unwrap(),
            "12345678-abcd-ef01-2345-6789abcdef01"
        );
    }

    #[test]
    fn scrobble_threshold_matches_spec() {
        assert_eq!(scrobble_threshold_ms(10_000), None);
        assert_eq!(scrobble_threshold_ms(29_999), None);
        assert_eq!(scrobble_threshold_ms(30_000), Some(15_000));
        assert_eq!(scrobble_threshold_ms(180_000), Some(90_000));
        assert_eq!(scrobble_threshold_ms(600_000), Some(240_000));
        assert_eq!(scrobble_threshold_ms(0), Some(240_000));
    }

    #[test]
    fn playing_now_payload_omits_listened_at() {
        let raw = build_listen_payload("playing_now", "Artist", "Song", 180_000, None);
        let p: serde_json::Value = serde_json::to_value(raw).unwrap();
        assert_eq!(p["listen_type"], "playing_now");
        assert!(p["payload"][0].get("listened_at").is_none());
        assert_eq!(p["payload"][0]["track_metadata"]["artist_name"], "Artist");
        assert_eq!(p["payload"][0]["track_metadata"]["track_name"], "Song");
        assert_eq!(
            p["payload"][0]["track_metadata"]["additional_info"]["duration_ms"],
            180_000
        );
    }

    #[test]
    fn single_payload_includes_listened_at() {
        let raw = build_listen_payload("single", "Artist", "Song", 0, Some(1_700_000_000));
        let p: serde_json::Value = serde_json::to_value(raw).unwrap();
        assert_eq!(p["listen_type"], "single");
        assert_eq!(p["payload"][0]["listened_at"], 1_700_000_000);
        assert!(
            p["payload"][0]["track_metadata"]["additional_info"]
                .get("duration_ms")
                .is_none()
        );
    }
}
