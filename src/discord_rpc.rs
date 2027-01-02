//! Minimal zero-dependency Discord Rich Presence over Windows named pipe (`\\.\pipe\discord-ipc-0..9`).
//! - Completely inert (0 threads, 0 handles, 0 RAM) when disabled.
//! - Runs all pipe I/O on a lazy background worker thread with state coalescing so the Win32 UI
//!   thread NEVER blocks even if Discord is starting, updating, or hung.

use serde::Serialize;
#[cfg(windows)]
use std::fs::File;
#[cfg(windows)]
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_CLIENT_ID: &str = "1587216775005872130";

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;

enum RpcCmd {
    Set {
        client_id: String,
        artist: String,
        title: String,
        cover_url: Option<String>,
        duration_sec: u32,
        pos_ms: u64,
    },
    Disconnect,
    Shutdown,
}

struct RpcSlot {
    pending: Option<RpcCmd>,
}

pub struct DiscordRpc {
    shared: Option<Arc<(Mutex<RpcSlot>, Condvar)>>,
    worker: Option<JoinHandle<()>>,
}

impl DiscordRpc {
    pub fn new() -> Self {
        Self {
            shared: None,
            worker: None,
        }
    }

    fn ensure_worker(&mut self) -> Option<&Arc<(Mutex<RpcSlot>, Condvar)>> {
        if self.shared.is_none() {
            let shared = Arc::new((Mutex::new(RpcSlot { pending: None }), Condvar::new()));
            let bg = shared.clone();
            let handle = thread::Builder::new()
                .name("vk-discord-rpc".into())
                .spawn(move || rpc_worker_loop(bg))
                .ok()?;
            self.shared = Some(shared);
            self.worker = Some(handle);
        }
        self.shared.as_ref()
    }

    fn send_cmd(&mut self, cmd: RpcCmd) {
        if let Some(ref shared) = self.shared {
            if let Ok(mut slot) = shared.0.lock() {
                // Never overwrite a Shutdown command
                if !matches!(slot.pending, Some(RpcCmd::Shutdown)) {
                    slot.pending = Some(cmd);
                    shared.1.notify_one();
                }
            }
        }
    }

    pub fn disconnect(&mut self) {
        // If worker was never spawned, there's nothing to disconnect (stay 0 threads / 0 RAM).
        if self.shared.is_some() {
            self.send_cmd(RpcCmd::Disconnect);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_track(
        &mut self,
        client_id: &str,
        artist: &str,
        title: &str,
        cover_url: Option<&str>,
        duration_sec: u32,
        pos_ms: u64,
        playing: bool,
    ) {
        if !playing {
            self.disconnect();
            return;
        }
        let _ = self.ensure_worker();
        self.send_cmd(RpcCmd::Set {
            client_id: client_id.to_string(),
            artist: artist.to_string(),
            title: title.to_string(),
            cover_url: cover_url.map(|s| s.to_string()),
            duration_sec,
            pos_ms,
        });
    }
}

impl Drop for DiscordRpc {
    fn drop(&mut self) {
        if let Some(ref shared) = self.shared {
            if let Ok(mut slot) = shared.0.lock() {
                slot.pending = Some(RpcCmd::Shutdown);
                shared.1.notify_one();
            }
        }
        // Detach without blocking UI exit in case Discord's pipe is hung
        let _ = self.worker.take();
    }
}

#[cfg(windows)]
type IpcStream = File;
#[cfg(unix)]
type IpcStream = UnixStream;

#[derive(Serialize)]
struct Handshake<'a> {
    v: u8,
    client_id: &'a str,
}

#[derive(Serialize)]
struct ActivityButton<'a> {
    label: &'a str,
    url: &'a str,
}

#[derive(Serialize)]
struct ActivityAssets<'a> {
    large_image: &'a str,
    large_text: &'a str,
}

#[derive(Serialize)]
struct ActivityTimestamps {
    start: u64,
    end: u64,
}

#[derive(Serialize)]
struct Activity<'a> {
    #[serde(rename = "type")]
    kind: u8,
    name: &'a str,
    status_display_type: u8,
    details: &'a str,
    state: &'a str,
    buttons: [ActivityButton<'a>; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    assets: Option<ActivityAssets<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamps: Option<ActivityTimestamps>,
}

#[derive(Serialize)]
struct SetActivityArgs<'a> {
    pid: u32,
    activity: Option<Activity<'a>>,
}

#[derive(Serialize)]
struct SetActivityFrame<'a> {
    cmd: &'a str,
    args: SetActivityArgs<'a>,
    nonce: String,
}

struct PipeClient {
    pipe: Option<IpcStream>,
    client_id: String,
    next_retry_at: Option<std::time::Instant>,
}

impl PipeClient {
    fn new() -> Self {
        Self {
            pipe: None,
            client_id: String::new(),
            next_retry_at: None,
        }
    }

    fn disconnect(&mut self, wait_reply: bool) {
        if let Some(mut p) = self.pipe.take() {
            let clear = SetActivityFrame {
                cmd: "SET_ACTIVITY",
                args: SetActivityArgs {
                    pid: std::process::id(),
                    activity: None,
                },
                nonce: now_nonce(),
            };
            if let Ok(body) = serde_json::to_string(&clear) {
                let _ = write_packet(&mut p, OP_FRAME, &body);
            }
            if wait_reply {
                let _ = read_packet_discard(&mut p, false);
            } else {
                let _ = write_packet(&mut p, OP_CLOSE, "{}");
            }
        }
    }

    fn ensure_connected(&mut self, client_id: &str) -> bool {
        let cid = if client_id.trim().is_empty() {
            DEFAULT_CLIENT_ID
        } else {
            client_id.trim()
        };
        if self.pipe.is_some() && self.client_id == cid {
            return true;
        }
        if self.client_id != cid {
            self.disconnect(false);
            self.next_retry_at = None;
        }
        if self
            .next_retry_at
            .is_some_and(|t| std::time::Instant::now() < t)
        {
            return false;
        }
        self.pipe = None;
        #[cfg(windows)]
        {
            for i in 0..10 {
                let path = format!(r"\\.\pipe\discord-ipc-{i}");
                if let Ok(mut f) = OpenOptions::new().read(true).write(true).open(&path) {
                    let hs = serde_json::to_string(&Handshake { v: 1, client_id: cid }).unwrap_or_default();
                    if write_packet(&mut f, OP_HANDSHAKE, &hs).is_ok()
                        && read_packet_discard(&mut f, true).is_ok()
                    {
                        self.client_id = cid.to_string();
                        self.pipe = Some(f);
                        self.next_retry_at = None;
                        return true;
                    }
                }
            }
        }
        #[cfg(unix)]
        {
            let mut dirs: Vec<String> = Vec::new();
            for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
                if let Ok(val) = std::env::var(var) {
                    let trimmed = val.trim_end_matches('/');
                    if !trimmed.is_empty() && !dirs.iter().any(|d| d == trimmed) {
                        dirs.push(trimmed.to_string());
                    }
                }
            }
            if !dirs.iter().any(|d| d == "/tmp") {
                dirs.push("/tmp".to_string());
            }
            for base in &dirs {
                for prefix in [
                    format!("{base}"),
                    format!("{base}/app/com.discordapp.Discord"),
                    format!("{base}/snap.discord"),
                ] {
                    for i in 0..10 {
                        let path = format!("{prefix}/discord-ipc-{i}");
                        if let Ok(mut s) = UnixStream::connect(&path) {
                            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                            let _ = s.set_write_timeout(Some(std::time::Duration::from_secs(3)));
                            let hs = serde_json::to_string(&Handshake { v: 1, client_id: cid }).unwrap_or_default();
                            if write_packet(&mut s, OP_HANDSHAKE, &hs).is_ok()
                                && read_packet_discard(&mut s, true).is_ok()
                            {
                                self.client_id = cid.to_string();
                                self.pipe = Some(s);
                                self.next_retry_at = None;
                                return true;
                            }
                        }
                    }
                }
            }
        }
        self.next_retry_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(20));
        false
    }

    fn apply_track(
        &mut self,
        client_id: &str,
        artist: &str,
        title: &str,
        cover_url: Option<&str>,
        duration_sec: u32,
        pos_ms: u64,
    ) {
        if !self.ensure_connected(client_id) {
            return;
        }

        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let start_sec = now_sec.saturating_sub(pos_ms / 1000);

        let combined = format!("{artist} — {title}");
        let details = clamp_discord_field(&combined);
        let assets = cover_url
            .filter(|url| url.starts_with("https://"))
            .map(|url| ActivityAssets {
                large_image: url,
                large_text: "VK Tiny",
            });
        let timestamps = (duration_sec > 0).then_some(ActivityTimestamps {
            start: start_sec,
            end: start_sec.saturating_add(duration_sec as u64),
        });
        let frame = SetActivityFrame {
            cmd: "SET_ACTIVITY",
            args: SetActivityArgs {
                pid: std::process::id(),
                activity: Some(Activity {
                    kind: 2, // Listening
                    name: "VK Tiny",
                    status_display_type: 2, // Show `details` (Artist — Title) in compact member list
                    details: &details,
                    state: "VK Tiny",
                    buttons: [ActivityButton {
                        label: "VK Tiny on GitHub",
                        url: "https://github.com/zxc5564/vk-tiny",
                    }],
                    assets,
                    timestamps,
                }),
            },
            nonce: now_nonce(),
        };
        let body = serde_json::to_string(&frame).unwrap_or_default();

        let ok = if let Some(ref mut p) = self.pipe {
            write_packet(p, OP_FRAME, &body).is_ok()
                && read_packet_discard(p, false).is_ok()
        } else {
            false
        };
        if !ok {
            self.pipe = None;
            self.next_retry_at =
                Some(std::time::Instant::now() + std::time::Duration::from_secs(20));
        }
    }
}

fn rpc_worker_loop(shared: Arc<(Mutex<RpcSlot>, Condvar)>) {
    let mut client = PipeClient::new();
    loop {
        let cmd = {
            let Ok(mut slot) = shared.0.lock() else {
                break;
            };
            while slot.pending.is_none() {
                match shared.1.wait(slot) {
                    Ok(s) => slot = s,
                    Err(_) => return,
                }
            }
            slot.pending.take()
        };
        match cmd {
            Some(RpcCmd::Set {
                client_id,
                artist,
                title,
                cover_url,
                duration_sec,
                pos_ms,
            }) => {
                client.apply_track(
                    &client_id,
                    &artist,
                    &title,
                    cover_url.as_deref(),
                    duration_sec,
                    pos_ms,
                );
            }
            Some(RpcCmd::Disconnect) => client.disconnect(true),
            Some(RpcCmd::Shutdown) | None => {
                client.disconnect(false);
                break;
            }
        }
    }
}

/// Discord requires activity `details`/`state` strings to be 2..=128 chars.
fn clamp_discord_field(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return "VK Tiny".to_string();
    }
    let mut out: String = trimmed.chars().take(128).collect();
    if out.chars().count() == 1 {
        out.push(' ');
    }
    out
}

fn now_nonce() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_else(|_| "0".to_string())
}

fn write_packet(stream: &mut IpcStream, op: u32, json_body: &str) -> io::Result<()> {
    let payload = json_body.as_bytes();
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&op.to_le_bytes());
    header[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    stream.write_all(&header)?;
    stream.write_all(payload)?;
    stream.flush()
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn PeekNamedPipe(
        h_named_pipe: isize,
        lp_buffer: *mut u8,
        n_buffer_size: u32,
        lp_bytes_read: *mut u32,
        lp_total_bytes_avail: *mut u32,
        lp_bytes_left_this_message: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
fn wait_pipe_readable(file: &File, need_bytes: usize, deadline: std::time::Instant) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    let handle = file.as_raw_handle() as isize;
    loop {
        let mut avail: u32 = 0;
        let ok = unsafe {
            PeekNamedPipe(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut avail,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Discord IPC pipe closed",
            ));
        }
        if (avail as usize) >= need_bytes {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Discord IPC read timed out",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

#[cfg(not(windows))]
fn wait_pipe_readable(
    _stream: &IpcStream,
    _need_bytes: usize,
    _deadline: std::time::Instant,
) -> io::Result<()> {
    Ok(())
}

fn read_packet_discard(file: &mut IpcStream, check_handshake_error: bool) -> io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    wait_pipe_readable(file, 8, deadline)?;
    let mut header = [0u8; 8];
    file.read_exact(&mut header)?;
    let op = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if op == OP_CLOSE || len > 1024 * 64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Discord IPC closed or oversized frame",
        ));
    }
    let mut remaining = len;
    let mut scratch = [0u8; 1024];
    let mut first_body = if check_handshake_error {
        Vec::with_capacity(len.min(4096))
    } else {
        Vec::new()
    };
    while remaining > 0 {
        let take = remaining.min(scratch.len());
        wait_pipe_readable(file, take, deadline)?;
        file.read_exact(&mut scratch[..take])?;
        if check_handshake_error && first_body.len() < 4096 {
            let room = 4096 - first_body.len();
            first_body.extend_from_slice(&scratch[..take.min(room)]);
        }
        remaining -= take;
    }
    if check_handshake_error {
        if let Ok(txt) = std::str::from_utf8(&first_body) {
            if txt.contains("\"evt\":\"ERROR\"") || txt.contains("\"evt\": \"ERROR\"") {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Discord IPC handshake rejected",
                ));
            }
        }
    }
    Ok(())
}
