//! Native headless VK QR authentication (no WebView2, no browser engine).
//! Uses `login.vk.ru/?act=get_anonym_token` + `api.vk.ru/method/auth.getAuthCode` / `auth.checkAuthCode`
//! on VK's official web client (`6287487`, NOT Kate Mobile) to obtain an IP-independent `access_token`
//! that works directly with `api.vk.ru/method/audio.*` and survives router reboots & IP changes!

use crate::config::SessionData;
use crate::vk_api::{build_http_agent, DESKTOP_UA};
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
    Confirmed {
        access_token: String,
        user_id: i64,
    },
    Expired,
    Declined,
    Error(String),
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

fn read_json(resp: ureq::http::Response<ureq::Body>) -> Result<Value, String> {
    let mut body = String::new();
    resp.into_body()
        .into_reader()
        .take(512 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("Read error: {e}"))?;
    let trimmed = body.trim().trim_start_matches("<!--");
    serde_json::from_str(trimmed).map_err(|e| format!("JSON error: {e}"))
}

fn qr_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| build_http_agent(15, true))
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
            return QrPollState::Error(
                "VK запросил капчу — используйте вход по кукам (F12).".into(),
            );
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
        other => QrPollState::Error(format!("Неизвестный статус QR: {other}")),
    }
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

    Ok(SessionData {
        user_id,
        access_token: Some(access_token),
        cookies: Vec::new(),
        login_cookies: Vec::new(),
        user_agent: DESKTOP_UA.to_string(),
    })
}
