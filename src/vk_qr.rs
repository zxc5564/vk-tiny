//! Native headless VK QR authentication (no WebView2, no browser engine).
//! Uses `login.vk.ru/?act=get_anonym_token` + `api.vk.ru/method/auth.getAuthCode` / `auth.checkAuthCode`
//! on VK's official web client (`6287487`, NOT Kate Mobile) to obtain an IP-independent `access_token`
//! that works directly with `api.vk.ru/method/audio.*` and survives router reboots & IP changes!

use crate::config::SessionData;
use crate::vk_api::DESKTOP_UA;
use serde_json::Value;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

const VK_WEB_CLIENT_ID: &str = "6287487";
const VK_API_VER: &str = "5.207";

#[derive(Clone, Debug)]
pub struct QrChallenge {
    pub anonym_token: String,
    pub auth_hash: String,
    pub auth_url: String,
}

#[derive(Debug)]
pub enum QrPollState {
    Waiting,
    Scanned,
    PendingConfirm(Option<i64>),
    Confirmed {
        access_token: String,
        user_id: i64,
    },
    Expired,
    Declined,
    Error(String),
    NeedVerification {
        message: String,
        url: Option<String>,
    },
}

fn is_safe_vk_https_url(url: &str) -> bool {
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
    let host = authority
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(host.as_str(), "vk.ru" | "vk.com")
        || host.ends_with(".vk.ru")
        || host.ends_with(".vk.com")
}

/// Formats `scheme://host/path` without query string or fragment so no tokens ever leak.
fn safe_url_summary(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

/// Builds a sanitized summary of a VK JSON object for diagnosing unknown QR statuses:
/// NEVER outputs token/secret/hash/cookie values!
fn describe_qr_response(obj: &Value) -> (String, Option<String>) {
    let Some(map) = obj.as_object() else {
        return (String::new(), None);
    };
    let mut keys: Vec<&str> = map.keys().map(|k| k.as_str()).collect();
    keys.sort_unstable();
    let mut parts = vec![format!("keys=[{}]", keys.join(","))];

    let mut verify_url: Option<String> = None;
    for url_key in ["redirect_uri", "validation_url", "captcha_img", "verify_url"] {
        if let Some(u) = map.get(url_key).and_then(|v| v.as_str()) {
            parts.push(format!("{url_key}={}", safe_url_summary(u)));
            if verify_url.is_none() && is_safe_vk_https_url(u) {
                verify_url = Some(u.to_string());
            }
        }
    }
    for k in ["error_code", "type", "reason", "is_2fa", "need_validation", "validation_type", "next_step", "action"] {
        if let Some(v) = map.get(k) {
            match v {
                Value::Number(n) => parts.push(format!("{k}={n}")),
                Value::Bool(b) => parts.push(format!("{k}={b}")),
                Value::String(s) if s.len() <= 40 => parts.push(format!("{k}={s}")),
                _ => {}
            }
        }
    }
    for msg_key in ["error_msg", "error_description", "description", "message"] {
        if let Some(s) = map.get(msg_key).and_then(|v| v.as_str()) {
            if !s.is_empty() {
                let short: String = s.chars().take(80).collect();
                parts.push(format!("{msg_key}=\"{short}\""));
            }
        }
    }
    (parts.join(" "), verify_url)
}

fn gen_device_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let mut x = nanos ^ (std::process::id() as u64).rotate_left(17);
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    let y = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
    format!("{:016x}", y)
}

fn read_json(resp: crate::http::Response) -> Result<Value, String> {
    let status = resp.status();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let mut body = String::new();
    resp.into_reader()
        .take(512 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("Read error: {e}"))?;
    let trimmed = body.trim().trim_start_matches("<!--");
    serde_json::from_str(trimmed).map_err(|e| format!("JSON error: {e}"))
}

fn qr_agent() -> &'static crate::http::Agent {
    crate::http::shared_api_agent()
}

pub fn start_qr_session() -> Result<QrChallenge, String> {
    let agent = qr_agent();
    let device_id = gen_device_id();

    let resp = agent
        .post("https://login.vk.ru/?act=get_anonym_token")
        .header("User-Agent", DESKTOP_UA)
        .send_form([
            ("client_id", VK_WEB_CLIENT_ID),
            ("scopes", "audio"),
            ("device_id", device_id.as_str()),
            ("v", VK_API_VER),
        ])
        .map_err(|_| "Не удалось подключиться к VK (anonym_token).".to_string())?;
    let val = read_json(resp)?;
    let anonym_token = val
        .pointer("/data/access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Не удалось получить anonym_token от VK.".to_string())?
        .to_string();

    let qr_resp = agent
        .post("https://api.vk.ru/method/auth.getAuthCode")
        .header("User-Agent", DESKTOP_UA)
        .send_form([
            ("device_name", "VK Tiny"),
            ("client_id", VK_WEB_CLIENT_ID),
            ("force_regenerate", "1"),
            ("v", VK_API_VER),
            ("access_token", anonym_token.as_str()),
        ])
        .map_err(|_| "Не удалось получить QR-код от VK.".to_string())?;
    let qval = read_json(qr_resp)?;
    if let Some(err) = qval.pointer("/error/error_msg").and_then(|v| v.as_str()) {
        return Err(format!("VK auth.getAuthCode: {err}"));
    }
    let r = qval
        .get("response")
        .ok_or_else(|| "Пустой ответ от auth.getAuthCode.".to_string())?;
    let auth_hash = r
        .get("auth_hash")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Нет auth_hash в ответе VK.".to_string())?
        .to_string();
    let auth_url = r
        .get("auth_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Нет auth_url в ответе VK.".to_string())?
        .to_string();

    Ok(QrChallenge {
        anonym_token,
        auth_hash,
        auth_url,
    })
}

pub fn poll_qr_status(ch: &QrChallenge) -> QrPollState {
    let agent = qr_agent();
    let resp = match agent
        .post("https://api.vk.ru/method/auth.checkAuthCode")
        .header("User-Agent", DESKTOP_UA)
        .send_form([
            ("auth_hash", ch.auth_hash.as_str()),
            ("client_id", VK_WEB_CLIENT_ID),
            ("v", VK_API_VER),
            ("access_token", ch.anonym_token.as_str()),
        ]) {
        Ok(r) => r,
        Err(_) => return QrPollState::Error("Ошибка сети при проверке QR.".into()),
    };
    let val = match read_json(resp) {
        Ok(v) => v,
        Err(e) => return QrPollState::Error(e),
    };
    if let Some(code) = val.pointer("/error/error_code").and_then(|v| v.as_i64()) {
        if code == 14 {
            let (desc, verify_url) = val
                .get("error")
                .map(describe_qr_response)
                .unwrap_or_default();
            let msg = if desc.is_empty() {
                "VK запросил капчу — используйте «Нет телефона» (куки F12).".into()
            } else {
                format!("VK запросил капчу (код 14). {desc}")
            };
            return QrPollState::NeedVerification {
                message: msg,
                url: verify_url,
            };
        }
        let msg = val
            .pointer("/error/error_msg")
            .and_then(|v| v.as_str())
            .unwrap_or("API error");
        return QrPollState::Error(format!("VK ({code}): {msg}"));
    }
    let Some(r) = val.get("response") else {
        return QrPollState::Error("Пустой ответ checkAuthCode.".into());
    };
    let status = r.get("status").and_then(|v| v.as_i64()).unwrap_or(-1);
    match status {
        0 => QrPollState::Waiting,
        1 => QrPollState::Scanned,
        5 => {
            // `status: 5` returns `{ expires_in, provider_app_id, status }` with no error/captcha/URL.
            // Keep polling instead of aborting so phone-side confirmation / provider handoff can complete!
            let app_id = r.get("provider_app_id").and_then(|v| v.as_i64());
            QrPollState::PendingConfirm(app_id)
        }
        2 => {
            let Some(token) = r
                .get("access_token")
                .or_else(|| r.get("super_app_token"))
                .and_then(|v| v.as_str())
                .filter(|s| s.len() > 20)
                .map(String::from)
            else {
                return QrPollState::Error("VK не вернул access_token после подтверждения.".into());
            };
            let user_id = r.get("user_id").and_then(|v| v.as_i64()).unwrap_or(0);
            QrPollState::Confirmed {
                access_token: token,
                user_id,
            }
        }
        3 => QrPollState::Expired,
        4 => QrPollState::Declined,
        other => {
            let (desc, verify_url) = describe_qr_response(r);
            let message = if desc.is_empty() {
                format!("Неизвестный статус QR: {other}")
            } else {
                format!("VK статус QR: {other} ({desc})")
            };
            QrPollState::NeedVerification {
                message,
                url: verify_url,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_qr_response_masks_secrets_and_queries() {
        let v: Value = serde_json::json!({
            "status": 5,
            "access_token": "SECRET_TOKEN_1234567890",
            "super_app_token": "SUPER_SECRET",
            "redirect_uri": "https://id.vk.ru/not_robot?token=XYZ&foo=bar",
            "reason": "captcha",
            "is_2fa": true
        });
        let (desc, url) = describe_qr_response(&v);
        assert!(!desc.contains("SECRET_TOKEN"));
        assert!(!desc.contains("SUPER_SECRET"));
        assert!(!desc.contains("token=XYZ"));
        assert!(desc.contains("redirect_uri=https://id.vk.ru/not_robot"));
        assert!(desc.contains("reason=captcha"));
        assert!(desc.contains("is_2fa=true"));
        assert_eq!(url.as_deref(), Some("https://id.vk.ru/not_robot?token=XYZ&foo=bar"));
        assert!(!is_safe_vk_https_url("https://evil.example/vk.ru"));
        assert!(!is_safe_vk_https_url("http://id.vk.ru/check"));
        assert!(!is_safe_vk_https_url("https://id.vk.ru:443@evil.example/phish"));
        assert!(!is_safe_vk_https_url("https://evil.example\\@id.vk.ru/"));
    }
}

/// Submits the 6-digit confirmation code shown on the user's phone when `auth.checkAuthCode`
/// returns `status: 5` (VK Android `provider_app_id=2274003` anti-phishing step).
/// Returns `Ok(true)` when VK accepts the code (`status: 0`), `Ok(false)` on wrong/rejected code.
pub fn submit_validation_code(ch: &QrChallenge, code: &str) -> Result<bool, String> {
    let clean: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if clean.len() < 4 || clean.len() > 8 {
        return Err("Введите 6 цифр с телефона.".into());
    }
    let agent = qr_agent();
    let resp = agent
        .post("https://api.vk.ru/method/auth.validateAuthCode")
        .header("User-Agent", DESKTOP_UA)
        .send_form([
            ("auth_hash", ch.auth_hash.as_str()),
            ("validation_code", clean.as_str()),
            ("client_id", VK_WEB_CLIENT_ID),
            ("v", VK_API_VER),
            ("access_token", ch.anonym_token.as_str()),
        ])
        .map_err(|_| "Ошибка сети при отправке кода.".to_string())?;
    let val = read_json(resp)?;
    if let Some(code_err) = val.pointer("/error/error_code").and_then(|v| v.as_i64()) {
        let msg = val
            .pointer("/error/error_msg")
            .and_then(|v| v.as_str())
            .unwrap_or("API error");
        return Err(format!("VK ({code_err}): {msg}"));
    }
    let status = val
        .pointer("/response/status")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    Ok(status == 0)
}

/// Builds a DPAPI-ready `SessionData` backed by the QR `access_token` (no IP-bound `remixsid`!).
pub fn finalize_token_session(access_token: String, mut user_id: i64) -> Result<SessionData, String> {
    let agent = qr_agent();
    if user_id <= 0 {
        if let Ok(r) = agent
            .post("https://api.vk.ru/method/users.get")
            .header("User-Agent", DESKTOP_UA)
            .send_form([("v", VK_API_VER), ("access_token", access_token.as_str())])
        {
            if let Ok(v) = read_json(r) {
                if let Some(id) = v.pointer("/response/0/id").and_then(|x| x.as_i64()) {
                    user_id = id;
                }
            }
        }
    }
    let resp = agent
        .post("https://api.vk.ru/method/audio.get")
        .header("User-Agent", DESKTOP_UA)
        .send_form([
            ("count", "1"),
            ("v", VK_API_VER),
            ("access_token", access_token.as_str()),
        ])
        .map_err(|_| "Ошибка сети при проверке audio.get.".to_string())?;
    let val = read_json(resp)?;
    if let Some(msg) = val.pointer("/error/error_msg").and_then(|v| v.as_str()) {
        return Err(format!("Токен не имеет доступа к аудио: {msg}"));
    }
    if val.get("response").is_none() {
        return Err("VK не подтвердил доступ к audio.get.".to_string());
    }

    Ok(SessionData {
        user_id,
        access_token: Some(access_token),
        cookies: Vec::new(),
        login_cookies: Vec::new(),
        user_agent: DESKTOP_UA.to_string(),
    })
}
