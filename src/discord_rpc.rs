//! Minimal zero-dependency Discord Rich Presence over Windows named pipe (`\\.\pipe\discord-ipc-0..9`).
//! Completely inert (0 threads, 0 handles, 0 RAM) when disabled or when `discord_client_id` is empty.

use serde_json::json;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;

pub struct DiscordRpc {
    pipe: Option<File>,
    client_id: String,
}

impl DiscordRpc {
    pub fn new() -> Self {
        Self {
            pipe: None,
            client_id: String::new(),
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(mut p) = self.pipe.take() {
            let pid = std::process::id();
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let clear = json!({
                "cmd": "SET_ACTIVITY",
                "args": { "pid": pid, "activity": null },
                "nonce": nonce.to_string(),
            });
            let _ = write_packet(&mut p, OP_FRAME, &clear.to_string());
        }
    }

    fn ensure_connected(&mut self, client_id: &str) -> bool {
        if client_id.trim().is_empty() {
            self.disconnect();
            return false;
        }
        if self.pipe.is_some() && self.client_id == client_id {
            return true;
        }
        self.pipe = None;
        for i in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{i}");
            if let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) {
                let hs = json!({ "v": 1, "client_id": client_id.trim() });
                if write_packet(&mut f, OP_HANDSHAKE, &hs.to_string()).is_ok() {
                    self.client_id = client_id.trim().to_string();
                    self.pipe = Some(f);
                    return true;
                }
            }
        }
        false
    }

    pub fn set_track(&mut self, client_id: &str, artist: &str, title: &str, duration_sec: u32, pos_ms: u64, playing: bool) {
        if !playing {
            self.disconnect();
            return;
        }
        if !self.ensure_connected(client_id) {
            return;
        }
        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let start_sec = now_sec.saturating_sub(pos_ms / 1000);
        let mut activity = json!({
            "type": 2, // Listening
            "details": title,
            "state": artist,
        });
        if duration_sec > 0 {
            activity["timestamps"] = json!({
                "start": start_sec,
                "end": start_sec.saturating_add(duration_sec as u64),
            });
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let frame = json!({
            "cmd": "SET_ACTIVITY",
            "args": {
                "pid": std::process::id(),
                "activity": activity,
            },
            "nonce": nonce.to_string(),
        });
        if let Some(ref mut p) = self.pipe {
            if write_packet(p, OP_FRAME, &frame.to_string()).is_err() {
                self.pipe = None;
            }
        }
    }
}

impl Drop for DiscordRpc {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn write_packet(file: &mut File, op: u32, json_body: &str) -> std::io::Result<()> {
    let payload = json_body.as_bytes();
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&op.to_le_bytes());
    header[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    file.write_all(&header)?;
    file.write_all(payload)?;
    file.flush()
}
