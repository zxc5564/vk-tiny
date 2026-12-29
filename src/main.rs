#![windows_subsystem = "windows"]

mod audio;
mod cache;
mod config;
mod cover;
mod discord_rpc;
mod hls;
mod queue;
mod ui;
mod vk_api;
mod vk_decoder;
mod vk_qr;

fn main() {
    ui::run_main_player();
}
