#![cfg_attr(windows, windows_subsystem = "windows")]

mod audio;
mod cache;
mod config;
mod cover;
mod discord_rpc;
mod eq;
mod hls;
mod http;
#[cfg(target_os = "linux")]
#[path = "ui/i18n.rs"]
mod i18n;
mod listenbrainz;
mod lyrics;
mod queue;
#[cfg(windows)]
mod ui;
#[cfg(target_os = "linux")]
mod ui_linux;
mod vk_api;
mod vk_decoder;
mod vk_qr;

fn main() {
    #[cfg(windows)]
    ui::run_main_player();
    #[cfg(target_os = "linux")]
    ui_linux::run_main_player();
}
