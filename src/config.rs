//! Persistent configuration (`config.json`) and Windows DPAPI-encrypted session storage (`session.dat`).

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat_one: bool,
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
    #[serde(default)]
    pub discord_rpc: bool,
    #[serde(default = "default_true")]
    pub use_windows_accent: bool,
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
    48
}
fn default_col_artist_w() -> i32 {
    180
}
fn default_col_time_w() -> i32 {
    54
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            volume: default_volume(),
            shuffle: false,
            repeat_one: false,
            always_on_top: false,
            playlist_width: default_playlist_width(),
            queue_width: default_queue_width(),
            col_num_w: default_col_num_w(),
            col_artist_w: default_col_artist_w(),
            col_time_w: default_col_time_w(),
            discord_rpc: false,
            use_windows_accent: true,
            discord_client_id: String::new(),
            english: false,
            last_track_owner_id: 0,
            last_track_id: 0,
            last_position_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionData {
    pub user_id: i64,
    pub cookies: Vec<(String, String)>,
    #[serde(default)]
    pub user_agent: String,
}

impl SessionData {
    pub fn is_valid(&self) -> bool {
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

        let normalized = if trimmed.starts_with("curl ") && trimmed.contains("^\"") {
            trimmed
                .replace("^\r\n", " ")
                .replace("^\n", " ")
                .replace("^\"", "\"")
                .replace("^&", "&")
                .replace("^%", "%")
                .replace("^^", "^")
        } else {
            trimmed.replace("\\\r\n", " ").replace("\\\n", " ")
        };

        let mut user_agent = String::new();
        let mut cookie_str: Option<String> = None;

        if normalized.starts_with("curl ") {
            cookie_str = extract_curl_flag(&normalized, "-b ")
                .or_else(|| extract_curl_flag(&normalized, "--cookie "))
                .or_else(|| extract_curl_header(&normalized, "cookie"));
            if let Some(ua) = extract_curl_header(&normalized, "user-agent")
                .or_else(|| extract_curl_flag(&normalized, "-A "))
            {
                user_agent = ua;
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
            let val = cleaned.trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                cookies.push(("remixsid".to_string(), val.to_string()));
            }
        } else {
            for part in cleaned.split(';') {
                if let Some((k, v)) = part.trim().split_once('=') {
                    let k = k.trim();
                    let v = v.trim();
                    if !k.is_empty() && !v.is_empty() {
                        cookies.push((k.to_string(), v.to_string()));
                    }
                }
            }
        }

        Self {
            user_id: 0,
            cookies,
            user_agent,
        }
    }
}

fn extract_quoted_at(s: &str) -> Option<String> {
    let s = s.trim_start();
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

fn extract_curl_flag(curl: &str, flag: &str) -> Option<String> {
    let pos = curl.find(flag)?;
    extract_quoted_at(&curl[pos + flag.len()..])
}

fn extract_curl_header(curl: &str, header_lower: &str) -> Option<String> {
    let mut idx = 0;
    while let Some(rel) = curl[idx..]
        .find("-H ")
        .or_else(|| curl[idx..].find("--header "))
    {
        let flag_len = if curl[idx + rel..].starts_with("--header ") {
            9
        } else {
            3
        };
        let start = idx + rel + flag_len;
        if let Some(val) = extract_quoted_at(&curl[start..]) {
            if let Some((k, v)) = val.split_once(':') {
                if k.trim().eq_ignore_ascii_case(header_lower) {
                    return Some(v.trim().to_string());
                }
            }
        }
        idx = start;
    }
    None
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let dir = base.join("VkMusicLite");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn load_config() -> AppConfig {
    fs::read_to_string(app_data_dir().join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_config(cfg: &AppConfig) {
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(app_data_dir().join("config.json"), json);
    }
}

pub fn save_session(session: &SessionData) -> Result<(), String> {
    let plain = serde_json::to_vec(session).map_err(|e| format!("Serialize session: {e}"))?;
    let encrypted = dpapi_protect(&plain)?;
    fs::write(app_data_dir().join("session.dat"), encrypted)
        .map_err(|e| format!("Write session: {e}"))
}

pub fn load_session() -> Option<SessionData> {
    let bytes = fs::read(app_data_dir().join("session.dat")).ok()?;
    let plain = dpapi_unprotect(&bytes).ok()?;
    let sess: SessionData = serde_json::from_slice(&plain).ok()?;
    sess.is_valid().then_some(sess)
}

pub fn clear_session() {
    let _ = fs::remove_file(app_data_dir().join("session.dat"));
}

fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let mut input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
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
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(slice)
    }
}

fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    unsafe {
        let mut input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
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
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData as _)));
        Ok(slice)
    }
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
        let curl = "curl 'https://vk.ru/audios123' \\\n  -H 'user-agent: Mozilla/5.0 Chrome/145.0' \\\n  -b 'remixlang=0; remixsid=1_abcdef1234567890; remixnsid=1_xyz123456789'";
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
}
