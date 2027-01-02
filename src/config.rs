//! Persistent configuration (`config.json`) and Windows DPAPI-encrypted session storage (`session.dat`).

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{LocalFree, HLOCAL};
#[cfg(windows)]
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    #[inline]
    pub fn cycle(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    #[inline]
    pub fn mpris_loop_status(self) -> &'static str {
        match self {
            Self::Off => "None",
            Self::All => "Playlist",
            Self::One => "Track",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat_mode: RepeatMode,
    /// Legacy field read only when migrating old `config.json` files without `repeat_mode`.
    #[serde(default, skip_serializing)]
    repeat_one: bool,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default = "default_playlist_width")]
    pub playlist_width: i32,
    #[serde(default = "default_queue_width")]
    pub queue_width: i32,
    #[serde(default = "default_col_num_w")]
    pub col_num_w: i32,
    #[serde(default = "default_col_artist_w")]
    pub col_artist_w: i32,
    #[serde(default = "default_col_time_w")]
    pub col_time_w: i32,
    /// Optional user-dragged `#` column width in one-line mode (`0` = auto `30`/`42`).
    #[serde(default)]
    pub col_num_custom: i32,
    /// Optional user-dragged `Время` column width in one-line mode (`0` = compact `38`).
    #[serde(default)]
    pub col_time_custom: i32,
    #[serde(default)]
    pub discord_rpc: bool,
    #[serde(default)]
    pub listenbrainz: bool,
    #[serde(default)]
    pub vk_broadcast: bool,
    #[serde(default = "default_true")]
    pub use_windows_accent: bool,
    #[serde(default = "default_true")]
    pub show_col_num: bool,
    #[serde(default = "default_true")]
    pub show_col_time: bool,
    #[serde(default = "default_true")]
    pub marquee_title: bool,
    #[serde(default)]
    pub two_line_lists: bool,
    #[serde(default)]
    pub show_list_covers: bool,
    #[serde(default)]
    pub all_covers_in_ram: bool,
    #[serde(default = "default_true")]
    pub remember_window_size: bool,
    #[serde(default = "default_window_width")]
    pub window_width: i32,
    #[serde(default = "default_window_height")]
    pub window_height: i32,
    #[serde(default)]
    pub discord_client_id: String,
    #[serde(default)]
    pub english: bool,
    #[serde(default)]
    pub last_track_owner_id: i64,
    #[serde(default)]
    pub last_track_id: i64,
    #[serde(default)]
    pub last_position_ms: u64,
    #[serde(default)]
    pub eq: crate::eq::EqSettings,
    #[serde(default)]
    pub lyrics_source: crate::lyrics::LyricsSource,
}

fn default_volume() -> f32 {
    0.8
}
fn default_true() -> bool {
    true
}
fn default_playlist_width() -> i32 {
    180
}
fn default_queue_width() -> i32 {
    210
}
fn default_col_num_w() -> i32 {
    42
}
fn default_col_artist_w() -> i32 {
    180
}
fn default_col_time_w() -> i32 {
    46
}
fn default_window_width() -> i32 {
    1060
}
fn default_window_height() -> i32 {
    620
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            volume: default_volume(),
            shuffle: false,
            repeat_mode: RepeatMode::Off,
            repeat_one: false,
            always_on_top: false,
            playlist_width: default_playlist_width(),
            queue_width: default_queue_width(),
            col_num_w: default_col_num_w(),
            col_artist_w: default_col_artist_w(),
            col_time_w: default_col_time_w(),
            col_num_custom: 0,
            col_time_custom: 0,
            discord_rpc: false,
            listenbrainz: false,
            vk_broadcast: false,
            use_windows_accent: true,
            show_col_num: true,
            show_col_time: true,
            marquee_title: true,
            two_line_lists: false,
            show_list_covers: false,
            all_covers_in_ram: false,
            remember_window_size: true,
            window_width: default_window_width(),
            window_height: default_window_height(),
            discord_client_id: String::new(),
            english: false,
            last_track_owner_id: 0,
            last_track_id: 0,
            last_position_ms: 0,
            eq: crate::eq::EqSettings::default(),
            lyrics_source: crate::lyrics::LyricsSource::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionData {
    pub user_id: i64,
    #[serde(default)]
    pub access_token: Option<String>,
    pub cookies: Vec<(String, String)>,
    #[serde(default)]
    pub login_cookies: Vec<(String, String)>,
    #[serde(default)]
    pub user_agent: String,
}

impl SessionData {
    pub fn is_valid(&self) -> bool {
        if self
            .access_token
            .as_deref()
            .is_some_and(|t| t.len() > 20)
        {
            return true;
        }
        self.cookies.iter().any(|(k, v)| {
            (k == "remixsid" || k == "remixsid6" || k == "remixnsid")
                && v.len() > 10
                && !v.eq_ignore_ascii_case("DELETED")
        })
    }

    pub fn cookie_header(&self) -> String {
        let mut out = String::with_capacity(self.cookies.len() * 32 + 64);
        let mut has_alert = false;
        let mut has_mdevice = false;

        for (k, v) in &self.cookies {
            if k == "remixaudio_show_alert_today" {
                has_alert = true;
            } else if k == "remixmdevice" {
                has_mdevice = true;
            }
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        if !has_alert {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str("remixaudio_show_alert_today=0");
        }
        if !has_mdevice {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str("remixmdevice=1920/1080/2/!!-!!!!");
        }
        out
    }

    /// Parses:
    /// 1) `Copy as cURL (bash)` or `Copy as cURL (cmd)` from DevTools -> Network -> Doc -> F5
    /// 2) Raw `Cookie:` header
    /// 3) Bare `remixsid` value
    pub fn from_raw_cookie_input(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::default();
        }

        let is_curl = trimmed
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("curl "));
        let normalized = if is_curl && trimmed.contains("^\"") {
            unescape_cmd_curl(trimmed)
        } else {
            trimmed.replace("\\\r\n", " ").replace("\\\n", " ")
        };

        let mut user_agent = String::new();
        let mut cookie_str: Option<String> = None;

        if is_curl {
            cookie_str = extract_curl_flag(&normalized, "-b ")
                .or_else(|| extract_curl_flag(&normalized, "--cookie "))
                .or_else(|| extract_curl_header(&normalized, "cookie"));
            if let Some(ua) = extract_curl_header(&normalized, "user-agent")
                .or_else(|| extract_curl_flag(&normalized, "-A "))
            {
                user_agent = sanitize_header_value(&ua);
            }
            if cookie_str.is_none() {
                // Valid curl command but contains no cookies — never parse raw curl text as cookies!
                return Self {
                    user_id: 0,
                    access_token: None,
                    cookies: Vec::new(),
                    login_cookies: Vec::new(),
                    user_agent,
                };
            }
        }

        let source = cookie_str.as_deref().unwrap_or(trimmed).trim();
        let cleaned = source
            .strip_prefix("Cookie:")
            .or_else(|| source.strip_prefix("cookie:"))
            .unwrap_or(source)
            .trim();

        let mut cookies = Vec::new();
        if !cleaned.contains('=') && !cleaned.contains(';') {
            let val = sanitize_header_value(cleaned.trim_matches('"').trim_matches('\'').trim());
            let looks_like_sid = val.len() >= 10
                && val.bytes().all(|b| b.is_ascii_graphic());
            if looks_like_sid {
                cookies.push(("remixsid".to_string(), val));
            }
        } else {
            for part in cleaned.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    let k = sanitize_header_value(k.trim());
                    let v = sanitize_header_value(v.trim());
                    if !k.is_empty() && !v.is_empty() {
                        cookies.push((k, v));
                    }
                }
            }
        }

        Self {
            user_id: 0,
            access_token: None,
            cookies,
            login_cookies: Vec::new(),
            user_agent,
        }
    }
}

/// Strips CR/LF/NUL control characters so pasted headers can never break HTTP header validation.
fn sanitize_header_value(s: &str) -> String {
    if !s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return s.to_string();
    }
    s.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect()
}

/// Single-pass Windows `cmd.exe` caret (`^`) unescaper so `^^"` becomes `^"` cleanly.
fn unescape_cmd_curl(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '^' {
            match chars.peek().copied() {
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push(' ');
                }
                Some('\n') => {
                    chars.next();
                    out.push(' ');
                }
                Some(next) => {
                    chars.next();
                    out.push(next);
                }
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn extract_quoted_at(s: &str) -> Option<String> {
    let s = s.trim_start();
    // Handle bash ANSI-C quoting `$'...'` emitted by Chrome DevTools Copy as cURL (bash)
    let (ansi_c, rest) = if let Some(r) = s.strip_prefix("$'") {
        (true, r)
    } else {
        (false, s)
    };
    if ansi_c {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    match next {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        other => out.push(other),
                    }
                }
            } else if c == '\'' {
                return Some(out);
            } else {
                out.push(c);
            }
        }
        return None;
    }

    let quote = s.chars().next()?;
    if quote != '\'' && quote != '"' {
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        return Some(s[..end].to_string());
    }
    let mut out = String::new();
    let mut chars = s[1..].chars();
    while let Some(c) = chars.next() {
        if c == '\\' && quote == '"' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else if c == quote {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

fn extract_quoted_len(s: &str) -> Option<usize> {
    let lead_ws = s.len() - s.trim_start().len();
    let s = &s[lead_ws..];
    if let Some(rest) = s.strip_prefix("$'") {
        let mut iter = rest.char_indices();
        while let Some((idx, c)) = iter.next() {
            if c == '\\' {
                let _ = iter.next();
            } else if c == '\'' {
                return Some(lead_ws + 2 + idx + c.len_utf8());
            }
        }
        return None;
    }
    let quote = s.chars().next()?;
    if quote != '\'' && quote != '"' {
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        return Some(lead_ws + end);
    }
    let mut iter = s[1..].char_indices();
    while let Some((idx, c)) = iter.next() {
        if c == '\\' && quote == '"' {
            let _ = iter.next();
        } else if c == quote {
            return Some(lead_ws + 1 + idx + c.len_utf8());
        }
    }
    None
}

/// Finds a CLI flag preceded by whitespace so `-b ` doesn't match inside a URL or header value.
fn find_cli_flag(curl: &str, flag: &str) -> Option<usize> {
    let mut off = 0;
    while let Some(rel) = curl[off..].find(flag) {
        let pos = off + rel;
        if pos == 0 || curl.as_bytes()[pos - 1].is_ascii_whitespace() {
            return Some(pos);
        }
        off = pos + flag.len();
    }
    None
}

fn extract_curl_flag(curl: &str, flag: &str) -> Option<String> {
    let pos = find_cli_flag(curl, flag)?;
    extract_quoted_at(&curl[pos + flag.len()..])
}

fn extract_curl_header(curl: &str, header_lower: &str) -> Option<String> {
    let mut idx = 0;
    while idx < curl.len() {
        let slice = &curl[idx..];
        let h_pos = find_cli_flag(slice, "-H ");
        let hdr_pos = find_cli_flag(slice, "--header ");
        let (rel, flag_len) = match (h_pos, hdr_pos) {
            (Some(a), Some(b)) if b < a => (b, 9),
            (Some(a), _) => (a, 3),
            (None, Some(b)) => (b, 9),
            (None, None) => break,
        };
        let start = idx + rel + flag_len;
        if let Some(end_off) = extract_quoted_len(&curl[start..]) {
            if let Some(val) = extract_quoted_at(&curl[start..]) {
                if let Some((k, v)) = val.split_once(':') {
                    if k.trim().eq_ignore_ascii_case(header_lower) {
                        return Some(v.trim().to_string());
                    }
                }
            }
            idx = start + end_off;
        } else {
            idx = start;
        }
    }
    None
}

pub fn app_data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        #[cfg(windows)]
        let dir = {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            base.join("VkMusicLite")
        };
        #[cfg(not(windows))]
        let dir = {
            let base = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            base.join("vktiny")
        };
        let _ = fs::create_dir_all(&dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
        // Best-effort cleanup of orphan `.tmp` files left by hard crashes.
        if let Ok(rd) = fs::read_dir(&dir) {
            for entry in rd.flatten() {
                if entry.file_type().is_ok_and(|ft| ft.is_file())
                    && entry.path().extension().and_then(|e| e.to_str()) == Some("tmp")
                {
                    let is_stale = fs::symlink_metadata(entry.path())
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(60));
                    if is_stale {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
        dir
    })
    .clone()
}

/// Writes `data` atomically via a unique sibling `.tmp` file + `rename` (Windows `MOVEFILE_REPLACE_EXISTING`),
/// preventing half-written / 0-byte config, session, or cache files on crash or power loss.
pub fn atomic_write(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, false, false)
}

fn atomic_write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, data, true, true)
}

fn atomic_write_inner(path: &Path, data: &[u8], private_mode: bool, sync_disk: bool) -> io::Result<()> {
    use std::io::Write;
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = path.with_file_name(format!("{file_name}.{pid}.{seq}.tmp"));

    let open_tmp = || -> io::Result<fs::File> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private_mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private_mode;
        opts.open(&tmp_path)
    };

    let mut file = match open_tmp() {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            open_tmp()?
        }
        Err(e) => return Err(e),
    };
    let write_res = file
        .write_all(data)
        .and_then(|()| if sync_disk { file.sync_all() } else { Ok(()) });
    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    // Brief retry loop ONLY on transient Windows sharing/access violations (AV/indexer),
    // NEVER fall back to truncating `path` directly!
    let mut last_err = None;
    for attempt in 0..4 {
        match fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let transient = matches!(e.raw_os_error(), Some(5 | 32 | 33));
                last_err = Some(e);
                if !transient || attempt == 3 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(15 << attempt));
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
}

pub fn load_config() -> AppConfig {
    let Ok(raw) = fs::read_to_string(app_data_dir().join("config.json")) else {
        return AppConfig::default();
    };
    let migrate_legacy_repeat = |mut cfg: AppConfig, raw: &str| -> AppConfig {
        if !raw.contains("\"repeat_mode\"") && cfg.repeat_one {
            cfg.repeat_mode = RepeatMode::One;
        }
        cfg.repeat_one = false;
        cfg
    };
    if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
        return migrate_legacy_repeat(cfg, &raw);
    }
    // Preserve valid fields even if one field has a bad type/schema in an older/edited config!
    if let (Ok(mut base), Ok(serde_json::Value::Object(map))) = (
        serde_json::to_value(AppConfig::default()),
        serde_json::from_str::<serde_json::Value>(&raw),
    ) {
        if let serde_json::Value::Object(ref mut base_map) = base {
            for (k, v) in map {
                if let Some(slot) = base_map.get_mut(&k) {
                    let prev = slot.clone();
                    *slot = v;
                    if serde_json::from_value::<AppConfig>(serde_json::Value::Object(
                        base_map.clone(),
                    ))
                    .is_err()
                    {
                        base_map.insert(k, prev);
                    }
                }
            }
        }
        if let Ok(cfg) = serde_json::from_value::<AppConfig>(base) {
            return migrate_legacy_repeat(cfg, &raw);
        }
    }
    AppConfig::default()
}

pub fn save_config(cfg: &AppConfig) {
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = atomic_write_inner(&app_data_dir().join("config.json"), json.as_bytes(), false, true);
    }
}

pub fn save_session(session: &SessionData) -> Result<(), String> {
    let mut plain = serde_json::to_vec(session).map_err(|e| format!("Serialize session: {e}"))?;
    let encrypted_res = dpapi_protect(&plain);
    zeroize_bytes(&mut plain);
    let encrypted = encrypted_res?;
    let path = app_data_dir().join("session.dat");
    atomic_write_private(&path, &encrypted).map_err(|e| format!("Write session: {e}"))?;
    set_private_file_mode(&path);
    Ok(())
}

pub fn load_session() -> Option<SessionData> {
    let path = app_data_dir().join("session.dat");
    if fs::metadata(&path).ok()?.len() > 256 * 1024 {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let mut plain = dpapi_unprotect(&bytes).ok()?;
    let parsed: Option<SessionData> = serde_json::from_slice(&plain).ok();
    zeroize_bytes(&mut plain);
    let sess = parsed?;
    sess.is_valid().then_some(sess)
}

pub fn clear_session() {
    let _ = fs::remove_file(app_data_dir().join("session.dat"));
}

fn listenbrainz_token_path() -> PathBuf {
    app_data_dir().join("listenbrainz.dat")
}

pub fn has_listenbrainz_token() -> bool {
    listenbrainz_token_path().is_file()
}

pub fn save_listenbrainz_token(token: &str) -> Result<(), String> {
    let mut plain = token.trim().as_bytes().to_vec();
    let encrypted_res = dpapi_protect(&plain);
    zeroize_bytes(&mut plain);
    let encrypted = encrypted_res?;
    let path = listenbrainz_token_path();
    atomic_write_private(&path, &encrypted).map_err(|e| format!("Write ListenBrainz token: {e}"))?;
    set_private_file_mode(&path);
    Ok(())
}

pub fn load_listenbrainz_token() -> Option<String> {
    let path = listenbrainz_token_path();
    if fs::metadata(&path).ok()?.len() > 16 * 1024 {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    let mut plain = dpapi_unprotect(&bytes).ok()?;
    let trimmed = std::str::from_utf8(&plain).ok().map(|s| s.trim().to_string());
    zeroize_bytes(&mut plain);
    let trimmed = trimmed?;
    (!trimmed.is_empty()).then_some(trimmed)
}

pub fn clear_listenbrainz_token() {
    let _ = fs::remove_file(listenbrainz_token_path());
}

fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe {
            std::ptr::write_volatile(b, 0);
        }
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

#[cfg(unix)]
fn set_private_file_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_private_file_mode(_path: &Path) {}

#[cfg(windows)]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    let cb = u32::try_from(data.len()).map_err(|_| "Session payload too large".to_string())?;
    unsafe {
        let mut input = CRYPT_INTEGER_BLOB {
            cbData: cb,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(
            &mut input,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("CryptProtectData failed: {e}"))?;
        if output.pbData.is_null() {
            return Ok(Vec::new());
        }
        let mut raw = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let slice = raw.to_vec();
        zeroize_bytes(&mut raw);
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(slice)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() {
        return Err("Empty session file".to_string());
    }
    let cb = u32::try_from(data.len()).map_err(|_| "Session file too large".to_string())?;
    unsafe {
        let mut input = CRYPT_INTEGER_BLOB {
            cbData: cb,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(
            &mut input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| format!("CryptUnprotectData failed: {e}"))?;
        if output.pbData.is_null() {
            return Ok(Vec::new());
        }
        let mut raw = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let slice = raw.to_vec();
        zeroize_bytes(&mut raw);
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(slice)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() {
        return Err("Empty session file".to_string());
    }
    Ok(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bare_remixsid() {
        let s = SessionData::from_raw_cookie_input("1_abc1234567890def_xyz987654321");
        assert!(s.is_valid());
        assert_eq!(s.cookies[0].0, "remixsid");
    }

    #[test]
    fn parses_full_cookie_header() {
        let s = SessionData::from_raw_cookie_input(
            "cookie: remixlang=0; remixsid=1_abcdef1234567890; remixnsid=1_9999999999999",
        );
        assert!(s.is_valid());
        assert_eq!(s.cookies.len(), 3);
    }

    #[test]
    fn parses_copy_as_curl_bash() {
        let curl = "curl 'https://vk.ru/audios123' \\\n  --header 'cookie: remixlang=0; remixsid=1_abcdef1234567890; remixnsid=1_xyz123456789' \\\n  -H $'user-agent: Mozilla/5.0 Chrome/145.0'";
        let s = SessionData::from_raw_cookie_input(curl);
        assert!(s.is_valid());
        assert_eq!(s.cookies.len(), 3);
        assert_eq!(s.user_agent, "Mozilla/5.0 Chrome/145.0");
    }

    #[test]
    fn parses_copy_as_curl_cmd() {
        let curl = "curl ^\"https://vk.ru/audios123^\" ^\r\n  -H ^\"user-agent: Mozilla/5.0 Chrome/145.0^\" ^\r\n  -b ^\"remixlang=0; remixsid=1_abcdef1234567890; remixnsid=1_xyz123456789^\"";
        let s = SessionData::from_raw_cookie_input(curl);
        assert!(s.is_valid());
        assert_eq!(s.cookies.len(), 3);
        assert_eq!(s.user_agent, "Mozilla/5.0 Chrome/145.0");
    }

    #[test]
    fn curl_without_cookies_returns_invalid_session() {
        let curl = "curl 'https://vk.ru/audios123' -H 'accept: text/html'";
        let s = SessionData::from_raw_cookie_input(curl);
        assert!(!s.is_valid());
        assert!(s.cookies.is_empty());
    }

    #[test]
    fn non_ascii_cookie_input_does_not_panic() {
        let s = SessionData::from_raw_cookie_input("привет мир тест");
        assert!(!s.is_valid());
        let s2 = SessionData::from_raw_cookie_input("куки");
        assert!(!s2.is_valid());
    }
}
