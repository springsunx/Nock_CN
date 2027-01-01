#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
macro_rules! game_text {
    ($chinese:literal, $english:literal) => { $chinese };
}
#[cfg(not(windows))]
macro_rules! game_text {
    ($chinese:literal, $english:literal) => { $english };
}

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod notice;
#[cfg(windows)]
mod alarm_visual;
#[cfg(windows)]
mod background;
#[cfg(windows)]
mod download;
#[cfg(windows)]
mod update;
#[cfg(windows)]
mod icon_work;
#[cfg(windows)]
mod forms;
#[cfg(windows)]
mod extras;
#[cfg(windows)]
mod datetime;
#[cfg(all(windows, feature = "media"))]
mod audiobookshelf;
#[cfg(windows)]
mod bar;
#[cfg(windows)]
mod desktop_layout;
#[cfg(windows)]
mod buddy;
#[cfg(windows)]
mod hotkey;
#[cfg(windows)]
mod icons;
#[cfg(windows)]
mod shortcuts;
#[cfg(windows)]
mod notes;
#[cfg(windows)]
mod launcher;
#[cfg(windows)]
#[path = "../rs/src/transport.rs"]
mod transport;
#[cfg(windows)]
mod search_preview;
#[cfg(windows)]
mod ime;
#[cfg(windows)]
mod options;
#[cfg(windows)]
mod text_input;
mod cal;
mod cast;
mod game;
mod games;
mod skins;
mod pixdata;
#[cfg(windows)]
mod scene;
#[cfg(windows)]
mod shelf;
mod gfx;
#[cfg(windows)]
mod pop;
#[cfg(windows)]
mod media;
#[cfg(windows)]
mod lyrics;
#[cfg(windows)]
mod player_volume;
#[cfg(windows)]
mod radio;
mod store;
#[cfg(windows)]
mod sys;
#[cfg(windows)]
mod ui;
#[cfg(not(windows))]
#[path = "sys_linux.rs"]
mod sys;
#[cfg(windows)]
mod gfx_win;
#[cfg(not(windows))]
mod gfx_linux;

#[cfg(windows)]
include!("win_main.rs");

#[cfg(not(windows))]
mod linux_main;
#[cfg(not(windows))]
mod media_linux;
#[cfg(not(windows))]
mod linux_pop;

#[cfg(not(windows))]
fn main() {
    linux_main::run();
}
