//! Tiny plain-text persistence in %APPDATA%\Nock. No serde, no TOML crate.
//!   config.ini  – a few switches
//!   apps.txt    – Windows pinned apps: Name|target|args|icon (four fields)
//!   todos.txt   – the to-do list, one per line:           0|text   (1 = done)

use std::fs;
use std::path::PathBuf;
mod files;
#[cfg(windows)]
mod app_entries;
#[cfg(windows)]
pub use app_entries::{apps_error, load_apps, load_apps_with_tags, order_apps_for_tags, save_apps_with_tags, tag_name_error, parse_tags};
#[cfg(all(windows, test))]
pub use app_entries::save_apps;

pub fn data_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    let base = base.unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("Nock");
    // Settings from earlier working names are carried over once.
    if !d.exists() {
        for old in ["Islet", "Notch"] {
            let o = base.join(old);
            if o.exists() {
                let _ = fs::rename(&o, &d);
                break;
            }
        }
    }
    let _ = fs::create_dir_all(&d);
    d
}

pub fn apps_path() -> PathBuf {
    data_dir().join("apps.txt")
}

// ------------------------------------------------------------------ config

#[cfg(windows)]
pub fn countdown_hold_secs(value: u16) -> u16 {
    match value { 5 | 10 | 15 | 30 | 60 => value, _ => 15 }
}

pub struct Config {
    /// Open when the pointer rests on the pill (otherwise click to open).
    pub hover_expand: bool,
    /// Animate the little equaliser bars while music plays (≈20 fps, tiny area).
    pub eq_animation: bool,
    /// Idle pill shows 13:05 instead of 1:05 PM.
    pub clock_24h: bool,
    /// Reserve a strip at the top of the screen so maximised windows sit below the notch.
    pub reserve_space: bool,
    /// Full-width status bar along the top; the notch hangs from it.
    pub top_bar: bool,
    /// Buddy on the top bar: 0 = off, 1 blob, 2 cat, 3 bunny, 4 hero, 5 robot.
    pub buddy: u8,
    /// Now and then the characters act out a short fight scene on the bar.
    pub scenes: bool,
    /// Average minutes between automatic scenes.
    pub scene_min: u8,
    /// CPU and memory read-out on the top bar.
    pub stats: bool,
    /// Top bar clock: 0 digital, 1 analog, 2 binary, 3 countdown to Friday.
    pub clock_style: u8,
    /// Minutes between water reminders (0 = off).
    pub water_min: u16,
    /// After a focus session, start a 5 minute break, then focus again.
    pub auto_break: bool,
    /// Minutes between look-away (20-20-20) reminders; 0 = off.
    pub eye_min: u16,
    /// Smart pill: low-battery, long-session break and copied link/code hints on the notch.
    pub smart: bool,
    /// A short chime with the important hints (meeting, low battery, break).
    pub smart_sound: bool,
    #[cfg(windows)]
    pub notices: crate::notice::Settings,
    #[cfg(windows)]
    pub countdown_sound: bool,
    #[cfg(windows)]
    pub countdown_hold_secs: u16,
    #[cfg(windows)]
    pub clip_limit: usize,
    #[cfg(windows)]
    pub keep_history: bool,
    /// Optional extra beside the idle clock: 0 off, 1 tasks left, 2 focus minutes today, 3 CPU and RAM, 4 next meeting.
    pub idle_glance: u8,
    /// A thin progress line along the bottom of the notch while a focus session runs.
    pub idle_focus_bar: bool,
    /// Next-meeting glance shows meetings starting within this many hours (1 to 12).
    pub idle_meeting_hours: u8,
    /// A thin line along the bottom of the idle pill: how much of the workday has passed.
    pub day_line: bool,
    /// Workday for the day line, in whole hours (0 to 24).
    pub day_start: u8,
    pub day_end: u8,
    /// Scroll up over the idle pill cycles: time only, date, tasks left, focus today.
    pub idle_cycle: bool,
    /// A state glyph on the idle and timer notch: dot, ring (mic), amber square (battery), arc (focus).
    pub state_dot: bool,
    /// Now and then the buddy peeks over the bottom edge of the notch for a moment.
    pub peek: bool,
    /// Read-only ICS link (Google / Outlook) for "meeting in 5 min" hints; empty = off.
    pub calendar_url: String,
    /// A Start Menu shortcut so Windows search finds Nock.
    pub start_menu: bool,
    /// Hide the notch and bar while a full-screen app or game is in front.
    pub fs_hide: bool,
    /// Keep the notch and bar hidden until the pointer touches the top edge.
    pub auto_hide: bool,
    /// Windows panel tabs suppressed by the user, keyed by stable Page discriminants.
    #[cfg(windows)]
    pub hidden_tabs: u16,
    #[cfg(windows)]
    pub shortcuts: crate::shortcuts::Keys,
    #[cfg(windows)]
    pub notch_date_format: crate::cal::NotchDateFormat,
    #[cfg(windows)]
    pub notes_icon: bool,
    #[cfg(windows)]
    pub notes_dir: String,
    #[cfg(windows)]
    pub use_date_pattern: bool,
    #[cfg(windows)]
    pub date_pattern: String,
    #[cfg(windows)]
    pub show_seconds: bool,
    #[cfg(windows)]
    pub sync_date: bool,
    #[cfg(windows)]
    pub media_pause_seconds: u16,
    #[cfg(windows)]
    pub media_favorites: Vec<u64>,
    #[cfg(windows)]
    pub lyrics_enabled: bool,
    #[cfg(windows)]
    pub lyrics_sources: Vec<crate::lyrics::Source>,
    #[cfg(windows)]
    pub lyrics_script:u8,
    #[cfg(windows)]
    pub tab_order: Vec<crate::app::Page>,
    #[cfg(windows)]
    pub control_order: Vec<crate::app::ControlCard>,
    #[cfg(windows)]
    pub hidden_control_cards: u64,
    #[cfg(windows)]
    pub panel_preview: bool,
    #[cfg(windows)]
    pub shell_preview: bool,
    #[cfg(windows)]
    pub hold_preview: bool,
    #[cfg(windows)]
    pub preview_fullscreen: bool,
    #[cfg(windows)]
    pub ai_copy_dpi: u16,
    /// Show a preview pane to the right of the global search card.
    #[cfg(windows)]
    pub search_preview: bool,
    /// Show the global search card full screen.
    #[cfg(windows)]
    pub search_fullscreen: bool,
    /// Reveal files in Total Commander instead of File Explorer.
    #[cfg(windows)]
    pub reveal_tc: bool,
    /// Explicit path to TOTALCMD64.EXE / TOTALCMD.EXE; empty auto-detects.
    #[cfg(windows)]
    pub tc_path: String,
    #[cfg(windows)]
    pub ocr_dir: String,
    #[cfg(windows)]
    pub ocr_models: String,
    #[cfg(windows)]
    pub ocr_ready: bool,
    #[cfg(windows)]
    pub ocr_enabled: bool,
    #[cfg(windows)]
    pub capture_edit: bool,
    #[cfg(windows)]
    pub auto_update_check: bool,
    #[cfg(windows)]
    pub auto_download: bool,
    #[cfg(windows)]
    pub ignore_update: String,
    #[cfg(windows)]
    pub capture_pen: (u8, u8),
    #[cfg(windows)]
    pub ocr_model: u16,
    #[cfg(windows)]
    pub ocr_layout: u16,
    /// Command line template for revealing a file in Total Commander; empty
    /// uses the built-in `/O /T /P {path}`.
    #[cfg(windows)]
    pub tc_args: String,
    /// Command line template for opening a folder in Total Commander; empty
    /// uses the built-in `/O /T {path}`.
    #[cfg(windows)]
    pub tc_open_args: String,
    #[cfg(windows)]
    pub shelf_double_click: bool,
    #[cfg(windows)]
    pub shelf_browse_folders: bool,
    #[cfg(windows)]
    /// Four system cards followed by one bit for each drive letter.
    pub hidden_status_cards: u32,
    #[cfg(windows)]
    pub shelf_list_view: bool,
    #[cfg(windows)]
    pub shelf_order: u8,
    #[cfg(windows)]
    pub app_small_icons: bool,
    /// Fade the notch and bar out while a window covers the notch, and back in when it moves away.
    pub smart_hide: bool,
    /// Close the open panel when the pointer leaves it or another window comes to the front.
    pub auto_close: bool,
    /// Which display the notch and bar live on: 0 = primary, 1.. = that display.
    /// Kept for legacy configs and the options picker; `monitor_id` is authoritative.
    pub monitor: u8,
    /// Stable Windows device name of the notch display (e.g. `\\.\DISPLAY1`).
    pub monitor_id: String,
    /// Last selected app tag tab; empty = 全部.
    pub app_tag_tab: String,
    /// Tab shown when the panel is opened by a mouse click: 0 = last used.
    pub activate_page: u8,
}

const DEFAULT_CONFIG: &str = "\
# Nock settings (1 = on, 0 = off)
hover_expand=0
eq_animation=1
clock_24h=0
reserve_space=0
top_bar=1
# buddy: 0 = off, 2 = cat, 5 = robot, 6 = ronin, 7 = courier, 8 = necromancer (1, 3 and 4 were retired and now give the robot)
buddy=5
# fight scenes now and then (needs a buddy): 1 = on
scenes=1
# average minutes between scenes (1 to 60)
scene_min=5
# CPU and memory read-out on the top bar: 1 = on
stats=0
# top bar clock: 0 = digital, 1 = analog, 2 = binary, 3 = countdown to Friday
clock_style=0
# minutes between water reminders (0 = off)
water_min=0
# after a focus session start a 5 minute break, then focus again: 1 = on
auto_break=0
# minutes between look-away reminders for your eyes (0 = off)
eye_min=0
# a Start Menu shortcut so typing Nock in Windows search finds it: 1 = on
start_menu=1
# hide the notch and bar while a full-screen app or game is in front: 1 = on
fs_hide=1
# keep the notch and bar hidden until the pointer touches the top edge: 1 = on
auto_hide=0
# fade the notch out while a window covers it, and back in when the window moves away: 1 = on
smart_hide=0
# close the open panel when the pointer leaves it or another window comes to the front: 1 = on
auto_close=1
# smart notch hints (low battery, take a break after 90 min at the PC, link/code copied): 1 = on
smart=1
# calendar link (Google: Settings > your calendar > Secret address in iCal format) for meeting hints; empty = off
calendar_url=
# a short chime with meeting, low battery and break hints: 1 = on
smart_sound=0
# display for the notch and bar: 0 = primary, 2 = second display, and so on
monitor=0
monitor_id=
app_tag_tab=
activate_page=0
# extra beside the idle clock: 0 = off, 1 = tasks left, 2 = focus minutes today, 3 = CPU and RAM, 4 = next meeting
idle_glance=0
# progress line on the notch while a focus session runs: 1 = on
idle_focus_bar=1
# next meeting glance (idle_glance=4) shows meetings starting within this many hours (1 to 12)
idle_meeting_hours=3
# thin line along the bottom of the idle notch: how much of your workday has passed: 1 = on
day_line=0
# workday for the day line, in hours (0 to 24)
day_start=9
day_end=18
# scroll up over the idle notch cycles time, date, tasks left and focus today: 1 = on
idle_cycle=0
# a state glyph on the notch: dot, ring (mic in use), amber square (battery low), arc (focus session): 1 = on
state_dot=0
# now and then the buddy peeks over the bottom edge of the notch (robot and kitty): 1 = on
peek=0
";

pub fn load_config() -> Config {
    let path = data_dir().join("config.ini");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            files::save(&path, DEFAULT_CONFIG);
            DEFAULT_CONFIG.to_string()
        }
    };
    let mut cfg = Config {
        hover_expand: false,
        eq_animation: true,
        clock_24h: false,
        reserve_space: false,
        top_bar: true,
        buddy: 5,
        scenes: true,
        scene_min: 5,
        stats: false,
        clock_style: 0,
        water_min: 0,
        auto_break: false,
        eye_min: 0,
        start_menu: true,
        fs_hide: true,
        auto_hide: false,
        #[cfg(windows)]
        hidden_tabs: 0,
        #[cfg(windows)]
        shortcuts: crate::shortcuts::Keys::default(),
        #[cfg(windows)]
        notch_date_format: crate::cal::NotchDateFormat::default(),
        #[cfg(windows)]
        notes_icon: true,
        #[cfg(windows)]
        notes_dir: String::new(),
        #[cfg(windows)]
        use_date_pattern: false,
        #[cfg(windows)]
        date_pattern: "M月d日 dddd".into(),
        #[cfg(windows)]
        show_seconds: false,
        #[cfg(windows)]
        sync_date: false,
        #[cfg(windows)]
        media_pause_seconds: 5,
        #[cfg(windows)]
        media_favorites: Vec::new(),
        #[cfg(windows)]
        lyrics_enabled: false,
        #[cfg(windows)]
        lyrics_sources: crate::lyrics::parse_sources(&text),
        #[cfg(windows)]
        lyrics_script:1,
        #[cfg(windows)]
        tab_order: crate::app::PAGES.to_vec(),
        #[cfg(windows)]
        control_order: crate::app::CONTROL_CARDS.to_vec(),
        #[cfg(windows)]
        hidden_control_cards: 0,
        #[cfg(windows)]
        panel_preview: true,
        #[cfg(windows)]
        shell_preview: true,
        #[cfg(windows)]
        hold_preview: true,
        #[cfg(windows)]
        preview_fullscreen: true,
        #[cfg(windows)]
        ai_copy_dpi: 150,
        #[cfg(windows)]
        search_preview: false,
        #[cfg(windows)]
        search_fullscreen: false,
        #[cfg(windows)]
        reveal_tc: false,
        #[cfg(windows)]
        tc_path: String::new(),
        #[cfg(windows)]
        ocr_dir: String::new(),
        #[cfg(windows)]
        ocr_models: String::new(),
        #[cfg(windows)]
        ocr_ready: false,
        #[cfg(windows)]
        ocr_enabled: false,
        #[cfg(windows)]
        capture_edit: false,
        #[cfg(windows)]
        auto_update_check: true,
        #[cfg(windows)]
        auto_download: false,
        #[cfg(windows)]
        ignore_update: String::new(),
        #[cfg(windows)]
        capture_pen: (0, 1),
        #[cfg(windows)]
        ocr_model: 1,
        #[cfg(windows)]
        ocr_layout: 0,
        #[cfg(windows)]
        tc_args: String::new(),
        #[cfg(windows)]
        tc_open_args: String::new(),
        #[cfg(windows)]
        shelf_double_click: false,
        #[cfg(windows)]
        shelf_browse_folders: true,
        #[cfg(windows)]
        hidden_status_cards: 1 << 2,
        #[cfg(windows)]
        shelf_list_view: false,
        #[cfg(windows)]
        shelf_order: 0,
        #[cfg(windows)]
        app_small_icons: false,
        smart_hide: false,
        auto_close: true,
        smart: true,
        smart_sound: false,
        #[cfg(windows)]
        notices: crate::notice::Settings::default(),
        #[cfg(windows)]
        countdown_sound: true,
        #[cfg(windows)]
        countdown_hold_secs: 15,
        #[cfg(windows)]
        clip_limit: 20,
        #[cfg(windows)]
        keep_history: true,
        idle_glance: 0,
        idle_focus_bar: true,
        idle_meeting_hours: 3,
        day_line: false,
        day_start: 9,
        day_end: 18,
        idle_cycle: false,
        state_dot: false,
        peek: false,
        calendar_url: String::new(),
        monitor: 0,
        monitor_id: String::new(),
        app_tag_tab: String::new(),
        activate_page: 0,
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let on = matches!(v.trim(), "1" | "true" | "yes" | "on");
            match k.trim() {
                #[cfg(windows)]
                "notice_volume" => cfg.notices.volume=on,
                #[cfg(windows)]
                "notice_brightness" => cfg.notices.brightness=on,
                #[cfg(windows)]
                "notice_microphone" => cfg.notices.microphone=on,
                #[cfg(windows)]
                "notice_caps_lock" => cfg.notices.caps_lock=on,
                #[cfg(windows)]
                "notice_num_lock" => cfg.notices.num_lock=on,
                #[cfg(windows)]
                "notice_scroll_lock" => cfg.notices.scroll_lock=on,
                #[cfg(windows)]
                "pin_caps_lock" => cfg.notices.pinned.caps=on,
                #[cfg(windows)]
                "pin_num_lock_off" => cfg.notices.pinned.num_off=on,
                #[cfg(windows)]
                "pin_scroll_lock" => cfg.notices.pinned.scroll=on,
                #[cfg(windows)]
                "pin_speaker_muted" => cfg.notices.pinned.speaker_muted=on,
                #[cfg(windows)]
                "pin_mic_muted" => cfg.notices.pinned.mic_muted=on,
                #[cfg(windows)]
                "pin_recording" => cfg.notices.pinned.recording=on,
                #[cfg(windows)]
                "notice_duration_ms" => cfg.notices.duration_ms=v.trim().parse::<u16>().unwrap_or(1800).clamp(800,5000),
                "hover_expand" => cfg.hover_expand = on,
                "eq_animation" => cfg.eq_animation = on,
                "clock_24h" => cfg.clock_24h = on,
                "reserve_space" => cfg.reserve_space = on,
                "top_bar" => cfg.top_bar = on,
                "scenes" => cfg.scenes = on,
                "stats" => cfg.stats = on,
                "auto_break" => cfg.auto_break = on,
                "start_menu" => cfg.start_menu = on,
                "fs_hide" => cfg.fs_hide = on,
                "auto_hide" => cfg.auto_hide = on,
                #[cfg(windows)]
                "ai_copy_dpi" => cfg.ai_copy_dpi = ai_copy_dpi(v.trim().parse().unwrap_or(150)),
                #[cfg(windows)]
                "panel_preview" => cfg.panel_preview = on,
                #[cfg(windows)]
                "shell_preview" => cfg.shell_preview = on,
                #[cfg(windows)]
                "hold_preview" => cfg.hold_preview = on,
                #[cfg(windows)]
                "preview_fullscreen" | "fullscreen_images" => cfg.preview_fullscreen = on,
                #[cfg(windows)]
                "search_preview" => cfg.search_preview = on,
                #[cfg(windows)]
                "search_fullscreen" => cfg.search_fullscreen = on,
                #[cfg(windows)]
                "reveal_tc" => cfg.reveal_tc = on,
                #[cfg(windows)]
                "tc_path" => cfg.tc_path = v.trim().to_string(),
                #[cfg(windows)]
                "ocr_dir" => cfg.ocr_dir = v.trim().to_owned(),
                #[cfg(windows)]
                "ocr_models" => cfg.ocr_models = v.trim().to_owned(),
                #[cfg(windows)]
                "ocr_ready" => cfg.ocr_ready = on,
                #[cfg(windows)]
                "ocr_enabled" => cfg.ocr_enabled = on,
                #[cfg(windows)]
                "capture_edit" => cfg.capture_edit = on,
                #[cfg(windows)]
                "auto_update_check" => cfg.auto_update_check = on,
                #[cfg(windows)]
                "auto_download" => cfg.auto_download = on,
                #[cfg(windows)]
                "ignore_update" => cfg.ignore_update = v.trim().to_owned(),
                #[cfg(windows)]
                "capture_color" => cfg.capture_pen.0 = v.trim().parse().unwrap_or(0),
                #[cfg(windows)]
                "capture_width" => cfg.capture_pen.1 = v.trim().parse().unwrap_or(1),
                #[cfg(windows)]
                "ocr_model" => cfg.ocr_model = v.trim().parse().ok().filter(|n| *n <= 2).unwrap_or(1),
                #[cfg(windows)]
                "ocr_layout" => cfg.ocr_layout = v.trim().parse().ok().filter(|n| *n <= 2).unwrap_or(0),
                #[cfg(windows)]
                "tc_args" => cfg.tc_args = v.trim().to_string(),
                #[cfg(windows)]
                "tc_open_args" => cfg.tc_open_args = v.trim().to_string(),
                #[cfg(windows)]
                "shelf_double_click" => cfg.shelf_double_click = on,
                #[cfg(windows)]
                "shelf_browse_folders" => cfg.shelf_browse_folders = on,
                #[cfg(windows)]
                "hidden_status_cards" => {
                    if let Ok(mask) = v.trim().parse::<u32>() {
                        cfg.hidden_status_cards = mask & 0x7fff_ffff;
                    }
                }
                #[cfg(windows)]
                "shelf_order" => cfg.shelf_order = v.trim().parse().ok().filter(|&n|n<=4).unwrap_or_default(),
                #[cfg(windows)]
                "shelf_list_view" => cfg.shelf_list_view = on,
                #[cfg(windows)]
                "app_small_icons" => cfg.app_small_icons = on,
                #[cfg(windows)]
                k if k.starts_with("shortcut_") => cfg.shortcuts.load(k, v.trim()),
                #[cfg(windows)]
                "hidden_tabs" => {
                    let mask = v.trim().parse::<u16>().unwrap_or(0) & WINDOWS_TAB_MASK;
                    cfg.hidden_tabs = if mask == WINDOWS_TAB_MASK { 0 } else { mask };
                }
                #[cfg(windows)]
                "tab_order" => {
                    use crate::app::Page;
                    cfg.tab_order = parse_order(v, &crate::app::PAGES, |page| page as u8);
                    // Place the new tab next to Todo when upgrading a saved layout.
                    if !v.split(',').any(|s| s.trim().parse::<u8>() == Ok(Page::Usage as u8)) {
                        cfg.tab_order.retain(|&p| p != Page::Usage);
                        if let Some(i) = cfg.tab_order.iter().position(|&p| p == Page::Todo) {
                            cfg.tab_order.insert(i+1, Page::Usage);
                        }
                    }
                }
                #[cfg(windows)]
                "use_date_pattern" => cfg.use_date_pattern=on,
                #[cfg(windows)]
                "date_pattern" => cfg.date_pattern=v.trim().chars().take(48).collect(),
                #[cfg(windows)]
                "show_seconds" => cfg.show_seconds=on,
                #[cfg(windows)]
                "sync_date" => cfg.sync_date=on,
                #[cfg(windows)]
                "media_pause_seconds" => {
                    cfg.media_pause_seconds = v.trim().parse().ok()
                        .filter(|n| matches!(n, 0 | 5 | 10 | 30 | 60)).unwrap_or(5);
                }
                #[cfg(windows)]
                "lyrics_enabled" => cfg.lyrics_enabled=on,
                #[cfg(windows)]
                "media_favorites" => cfg.media_favorites = v.split(',')
                    .filter_map(|s| u64::from_str_radix(s.trim(), 16).ok()).take(4).collect(),
                #[cfg(windows)]
                "lyrics_script" => cfg.lyrics_script=v.trim().parse::<u8>().ok().filter(|v|*v<=2).unwrap_or(1),
                #[cfg(windows)]
                "notch_date_format" => cfg.notch_date_format = crate::cal::NotchDateFormat::from_id(v.trim().parse().unwrap_or_default()),
                #[cfg(windows)]
                "notes_icon" => cfg.notes_icon = on,
                #[cfg(windows)]
                "notes_dir" => cfg.notes_dir = v.trim().to_owned(),
                #[cfg(windows)]
                "control_order" => cfg.control_order = parse_control_order(v),
                #[cfg(windows)]
                "hidden_control_cards" => cfg.hidden_control_cards = v.trim().parse().unwrap_or_default(),
                "smart_hide" => cfg.smart_hide = on,
                "auto_close" => cfg.auto_close = on,
                "smart" => cfg.smart = on,
                #[cfg(windows)]
                "countdown_sound" => cfg.countdown_sound=on,
                #[cfg(windows)]
                "countdown_hold_secs" => cfg.countdown_hold_secs = countdown_hold_secs(v.trim().parse().unwrap_or(15)),
                #[cfg(windows)]
                "keep_history" => cfg.keep_history = on,
                #[cfg(windows)]
                "clip_limit" => cfg.clip_limit = v.trim().parse::<usize>().unwrap_or(20).clamp(20, 500),
                "smart_sound" => cfg.smart_sound = on,
                "idle_glance" => cfg.idle_glance = v.trim().parse::<u8>().unwrap_or(0).min(4),
                "idle_focus_bar" => cfg.idle_focus_bar = on,
                "idle_meeting_hours" => cfg.idle_meeting_hours = v.trim().parse::<u8>().unwrap_or(3).clamp(1, 12),
                "day_line" => cfg.day_line = on,
                "day_start" => cfg.day_start = v.trim().parse::<u8>().unwrap_or(9).min(24),
                "day_end" => cfg.day_end = v.trim().parse::<u8>().unwrap_or(18).min(24),
                "idle_cycle" => cfg.idle_cycle = on,
                "state_dot" => cfg.state_dot = on,
                "peek" => cfg.peek = on,
                "calendar_url" => cfg.calendar_url = v.trim().to_string(),
                "eye_min" => cfg.eye_min = v.trim().parse::<u16>().unwrap_or(0).min(600),
                "clock_style" => cfg.clock_style = v.trim().parse::<u8>().unwrap_or(0).min(3),
                "water_min" => cfg.water_min = v.trim().parse::<u16>().unwrap_or(0).min(600),
                "scene_min" => cfg.scene_min = v.trim().parse::<u8>().unwrap_or(5).clamp(1, 60),
                "monitor" => cfg.monitor = v.trim().parse::<u8>().unwrap_or(0).min(16),
                "monitor_id" => cfg.monitor_id = v.trim().to_string(),
                "app_tag_tab" => cfg.app_tag_tab = v.trim().to_string(),
                "activate_page" => cfg.activate_page = v.trim().parse::<u8>().unwrap_or(0).min(16),
                "buddy" => cfg.buddy = match v.trim().parse::<u8>() {
                    // retired blob, bunny and hero fall back to the robot
                    Ok(1 | 3 | 4) => 5,
                    Ok(b) if b <= 8 => b,
                    _ => 5,
                },
                _ => {}
            }
        }
    }
    #[cfg(windows)]
    if !cfg.top_bar {cfg.lyrics_enabled=false;}
    // A config file from an older version lacks the newer settings: write the
    // file back with every setting present (keeping the user's values).
    let keys = ["hover_expand", "eq_animation", "clock_24h", "reserve_space", "top_bar", "buddy", "scenes", "scene_min", "stats", "clock_style", "water_min", "auto_break", "eye_min", "start_menu", "fs_hide", "auto_hide", "smart_hide", "auto_close", "smart", "calendar_url", "smart_sound", "monitor", "monitor_id", "app_tag_tab", "activate_page", "idle_glance", "idle_focus_bar", "idle_meeting_hours", "day_line", "day_start", "day_end", "idle_cycle", "state_dot", "peek"];
    let present = |k: &str| text.lines().any(|l| l.trim().split_once('=').map(|(a, _)| a.trim() == k).unwrap_or(false));
    if keys.iter().any(|k| !present(k)) {
        save_config(&cfg);
    }
    cfg
}

#[cfg(windows)]
pub(crate) fn notes_window_path() -> Option<PathBuf> {
    // Editor state must never fall back to the working or portable directory.
    let root = PathBuf::from(std::env::var_os("APPDATA")?);
    if !root.is_absolute() {
        return None;
    }
    let dir = root.join("Nock");
    if std::env::current_exe().ok()?.parent() == Some(dir.as_path()) {
        return None;
    }
    Some(dir.join("notes-window.ini"))
}

#[cfg(windows)]
pub(crate) fn save_notes_window(text: &str) {
    let Some(path) = notes_window_path() else { return };
    if fs::read_to_string(&path).ok().as_deref() != Some(text) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        files::save(&path, text);
    }
}

pub fn save_config(c: &Config) {
    files::save(&data_dir().join("config.ini"), config_text(c));
}

#[cfg(windows)]
pub(crate) fn try_save_config(c: &Config) -> std::io::Result<()> {
    files::replace(&data_dir().join("config.ini"), config_text(c).as_bytes())
}

fn config_text(c: &Config) -> String {
    let b = |v: bool| if v { 1 } else { 0 };
    let text = format!(
        "# Nock settings (1 = on, 0 = off)\nhover_expand={}\neq_animation={}\nclock_24h={}\nreserve_space={}\ntop_bar={}\n# buddy: 0 = off, 2 = cat, 5 = robot, 6 = ronin, 7 = courier, 8 = necromancer (1, 3 and 4 were retired and now give the robot)\nbuddy={}\n# fight scenes now and then (needs a buddy): 1 = on\nscenes={}\n# average minutes between scenes (1 to 60)\nscene_min={}\n# CPU and memory read-out on the top bar: 1 = on\nstats={}\n# top bar clock: 0 = digital, 1 = analog, 2 = binary, 3 = countdown to Friday\nclock_style={}\n# minutes between water reminders (0 = off)\nwater_min={}\n# after a focus session start a 5 minute break, then focus again: 1 = on\nauto_break={}\n# minutes between look-away reminders for your eyes (0 = off)\neye_min={}\n# a Start Menu shortcut so typing Nock in Windows search finds it: 1 = on\nstart_menu={}\n# hide the notch and bar while a full-screen app or game is in front: 1 = on\nfs_hide={}\n# keep the notch and bar hidden until the pointer touches the top edge: 1 = on\nauto_hide={}\n# fade the notch out while a window covers it, and back in when the window moves away: 1 = on\nsmart_hide={}\n# close the open panel when the pointer leaves it or another window comes to the front: 1 = on\nauto_close={}\n# smart notch hints (low battery, take a break after 90 min at the PC, link/code copied): 1 = on\nsmart={}\n# calendar link (Google: Settings > your calendar > Secret address in iCal format) for meeting hints; empty = off\ncalendar_url={}\n# a short chime with meeting, low battery and break hints: 1 = on\nsmart_sound={}\n# display for the notch and bar: 0 = primary, 2 = second display, and so on\nmonitor={}\n# stable device name of the notch display; empty falls back to monitor\nmonitor_id={}\n# selected app tag tab; empty = all\napp_tag_tab={}\n# tab shown when opened by a mouse click: 0 = last used\nactivate_page={}\n# extra beside the idle clock: 0 = off, 1 = tasks left, 2 = focus minutes today, 3 = CPU and RAM, 4 = next meeting\nidle_glance={}\n# progress line on the notch while a focus session runs: 1 = on\nidle_focus_bar={}\n# next meeting glance (idle_glance=4) shows meetings starting within this many hours (1 to 12)\nidle_meeting_hours={}\n# thin line along the bottom of the idle notch: how much of your workday has passed: 1 = on\nday_line={}\n# workday for the day line, in hours (0 to 24)\nday_start={}\nday_end={}\n# scroll up over the idle notch cycles time, date, tasks left and focus today: 1 = on\nidle_cycle={}\n# a state glyph on the notch: dot, ring (mic in use), amber square (battery low), arc (focus session): 1 = on\nstate_dot={}\n# now and then the buddy peeks over the bottom edge of the notch (robot and kitty): 1 = on\npeek={}\n",
        b(c.hover_expand),
        b(c.eq_animation),
        b(c.clock_24h),
        b(c.reserve_space),
        b(c.top_bar),
        c.buddy,
        b(c.scenes),
        c.scene_min,
        b(c.stats),
        c.clock_style,
        c.water_min,
        b(c.auto_break),
        c.eye_min,
        b(c.start_menu),
        b(c.fs_hide),
        b(c.auto_hide),
        b(c.smart_hide),
        b(c.auto_close),
        b(c.smart),
        c.calendar_url,
        b(c.smart_sound),
        c.monitor,
        c.monitor_id,
        c.app_tag_tab,
        c.activate_page,
        c.idle_glance,
        b(c.idle_focus_bar),
        c.idle_meeting_hours,
        b(c.day_line),
        c.day_start,
        c.day_end,
        b(c.idle_cycle),
        b(c.state_dot),
        b(c.peek)
    );
    #[cfg(windows)]
    let text = text + &format!(
        "# 隐藏的面板标签（位掩码）\nhidden_tabs={}\n# 暂存文件双击打开：1 开启，0 单击打开\nshelf_double_click={}\n# 暂存区视图：1 列表，0 图标\nshelf_list_view={}\n# 应用区视图：1 小图标，0 大图标\napp_small_icons={}\n",
        c.hidden_tabs,
        b(c.shelf_double_click),
        b(c.shelf_list_view),
        b(c.app_small_icons),
    );
    #[cfg(windows)]
    let text = text + &format!(
        "# 在暂存区内打开目录：1 开启，0 使用资源管理器\nshelf_browse_folders={}\n# 隐藏的状态卡片\nhidden_status_cards={}\n",
        b(c.shelf_browse_folders),
        c.hidden_status_cards,
    );
    #[cfg(windows)]
    let text = text + &format!(
        "tab_order={}\ncontrol_order={}\nhidden_control_cards={}\nnotch_date_format={}\nnotes_icon={}\nnotes_dir={}\n",
        format_order(c.tab_order.iter().map(|&page| page as u8)),
        format_order(c.control_order.iter().map(|&card| card as u8)),
        c.hidden_control_cards,
        c.notch_date_format as u8,
        b(c.notes_icon),
        c.notes_dir,
    );
    #[cfg(windows)]
    let text = text + &format!("use_date_pattern={}\ndate_pattern={}\nshow_seconds={}\nsync_date={}\nshelf_order={}\nmedia_pause_seconds={}\n",
        b(c.use_date_pattern), c.date_pattern, b(c.show_seconds), b(c.sync_date), c.shelf_order, c.media_pause_seconds);
    #[cfg(windows)]
    let text = text + &format!("capture_edit={}\ncapture_color={}\ncapture_width={}\n",
        b(c.capture_edit), c.capture_pen.0, c.capture_pen.1);
    #[cfg(windows)]
    let text = text + &format!("auto_update_check={}\nauto_download={}\nignore_update={}\n",
        b(c.auto_update_check), b(c.auto_download), c.ignore_update);
    #[cfg(windows)]
    let text = text + &format!("ocr_enabled={}\nocr_model={}\nocr_dir={}\nocr_models={}\nocr_ready={}\nocr_layout={}\n",
        b(c.ocr_enabled), c.ocr_model, c.ocr_dir, c.ocr_models, b(c.ocr_ready), c.ocr_layout);
    #[cfg(windows)]
    let text = text + &format!("panel_preview={}\nshell_preview={}\nhold_preview={}\npreview_fullscreen={}\nsearch_preview={}\nsearch_fullscreen={}\nreveal_tc={}\ntc_path={}\ntc_args={}\ntc_open_args={}\n",
        b(c.panel_preview), b(c.shell_preview), b(c.hold_preview), b(c.preview_fullscreen), b(c.search_preview), b(c.search_fullscreen), b(c.reveal_tc), c.tc_path, c.tc_args, c.tc_open_args);
    #[cfg(windows)]
    let text = text + &format!("countdown_sound={}\ncountdown_hold_secs={}\nclip_limit={}\nkeep_history={}\n",b(c.countdown_sound),countdown_hold_secs(c.countdown_hold_secs),c.clip_limit,b(c.keep_history)) + &c.shortcuts.serialize();
    #[cfg(windows)]
    let text=text+&format!("notice_volume={}\nnotice_brightness={}\nnotice_microphone={}\nnotice_caps_lock={}\nnotice_duration_ms={}\n",b(c.notices.volume),b(c.notices.brightness),b(c.notices.microphone),b(c.notices.caps_lock),c.notices.duration_ms);
    #[cfg(windows)]
    let text = {
        let p = c.notices.pinned;
        text + &format!("notice_num_lock={}\nnotice_scroll_lock={}\npin_caps_lock={}\npin_num_lock_off={}\npin_scroll_lock={}\npin_speaker_muted={}\npin_mic_muted={}\npin_recording={}\n",
            b(c.notices.num_lock), b(c.notices.scroll_lock), b(p.caps), b(p.num_off),
            b(p.scroll), b(p.speaker_muted), b(p.mic_muted), b(p.recording))
    };
    #[cfg(windows)]
    let text=text+&format!("# PDF / AI 复制图片 DPI（72 至 600，默认 150）\nai_copy_dpi={}\n",ai_copy_dpi(c.ai_copy_dpi));
    #[cfg(windows)]
    let text=text+&format!("# 歌词来源按列表顺序查找，本地目录可不添加\nlyrics_enabled={}\nlyrics_script={}\n{}",
        b(c.lyrics_enabled && c.top_bar),c.lyrics_script.min(2),crate::lyrics::serialize_sources(&c.lyrics_sources));
    #[cfg(windows)]
    let text = text + &format!("media_favorites={}\n", c.media_favorites.iter()
        .map(|id| format!("{id:016x}")).collect::<Vec<_>>().join(","));
    text
}

#[cfg(windows)]
pub const WINDOWS_TAB_MASK: u16 = (1 << crate::app::PAGES.len()) - 1;

#[cfg(windows)]
fn parse_control_order(raw: &str) -> Vec<crate::app::ControlCard> {
    use crate::app::CONTROL_CARDS;
    let mut order = parse_order(raw, &CONTROL_CARDS, |card| card as u8);
    // Recognize stock orders from both previous layouts. Custom relative order
    // is retained inside each new group, and the reserved Sound ID is untouched.
    let ids: Vec<_> = raw.split(',').filter_map(|v| v.trim().parse::<u8>().ok()).collect();
    if ids == [9,10,11,12,0,6,1,2,3,4,5,7,8] || ids == [0,1,2,3,6,4,5,7,8] {
        order = CONTROL_CARDS.to_vec();
    }
    order
}

#[cfg(windows)]
fn parse_order<T: Copy + Eq>(raw: &str, defaults: &[T], id: impl Fn(T) -> u8) -> Vec<T> {
    let mut order = Vec::with_capacity(defaults.len());
    let saved = raw.split(',').filter_map(|part| part.trim().parse::<u8>().ok())
        .filter_map(|key| defaults.iter().copied().find(|&entry| id(entry) == key));
    for entry in saved.chain(defaults.iter().copied()) {
        if !order.contains(&entry) { order.push(entry); }
    }
    order
}

#[cfg(windows)]
fn format_order(order: impl Iterator<Item = u8>) -> String {
    order.map(|id| id.to_string()).collect::<Vec<_>>().join(",")
}

// -------------------------------------------------------------------- apps

#[derive(Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub args: String,
    #[cfg(windows)]
    pub icon: String,
    /// Tags shown as `[标签|标签]` sections in apps.txt (Windows only).
    #[cfg(windows)]
    pub tags: Vec<String>,
}

#[cfg(not(windows))]
const DEFAULT_APPS: &str = "\
# Pinned apps for the notch launcher. One per line:  Name|target|optional arguments
# target can be a command, a .desktop file, a folder or a URL.
# The first 12 entries are shown.
Files|xdg-open|~
Terminal|x-terminal-emulator
Browser|https://www.google.com
";

/// Write the pinned apps back (the picker pins and unpins from the panel).
#[cfg(not(windows))]
pub fn save_apps(apps: &[AppEntry]) -> std::io::Result<()> {
    let header = "# Pinned apps for the notch launcher. One per line:  Name|target|optional arguments\n# You can edit this file, or just use the + and x buttons in the Apps tab.\n";
    let mut text = String::from(header);
    for a in apps {
        text.push_str(&format!("{}|{}", a.name.replace('|', " "), a.target));
        if !a.args.is_empty() {
            text.push_str(&format!("|{}", a.args));
        }
        text.push('\n');
    }
    let path = apps_path();
    files::replace(&path, text.as_bytes())
}

#[cfg(not(windows))]
pub fn load_apps() -> Vec<AppEntry> {
    let path = apps_path();
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => {
            files::save(&path, DEFAULT_APPS);
            DEFAULT_APPS.to_string()
        }
    };
    let entries = text.lines()
        .map(str::trim)
        .filter_map(|l| {
            if l.is_empty() || l.starts_with('#') { return None; }
            let mut it = l.splitn(3, '|');
            let name = it.next()?.trim().to_string();
            let target = it.next()?.trim().to_string();
            let args = it.next().unwrap_or("").trim().to_string();
            if name.is_empty() || target.is_empty() {
                None
            } else {
                Some(AppEntry { name, target, args })
            }
        });
    #[cfg(not(windows))]
    let entries = entries.take(12);
    entries.collect()
}

// --------------------------------------------------------------- clipboard

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClipKind {
    Link,
    Mail,
    Path,
    Code,
    Text,
}

/// A single web address, used for both category filtering and the icon action.
pub fn is_clip_link(text: &str) -> bool {
    let s = text.trim();
    let Some(prefix) = ["https://", "http://", "www."].into_iter().find(|p| {
        s.get(..p.len()).is_some_and(|head| head.eq_ignore_ascii_case(p))
    }) else { return false };
    let host = s[prefix.len()..].split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.starts_with(['.', ':'])
        && !s.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '"'))
}

/// What kind of thing was copied.
pub fn clip_kind_of(s: &str) -> ClipKind {
    let t = s.trim();
    if is_clip_link(t) {
        ClipKind::Link
    } else if t.contains('@') && !t.contains(' ') && t.contains('.') {
        ClipKind::Mail
    } else if t.contains(":\\") || t.starts_with("\\\\") || t.starts_with('/') || t.starts_with("~/") {
        ClipKind::Path
    } else if t.contains(" --") || t.contains("();") || t.contains("=>") || t.contains('{') || t.contains("::") || t.starts_with("cargo ") || t.starts_with("git ") {
        ClipKind::Code
    } else {
        ClipKind::Text
    }
}

/// One-line preview of copied text (whitespace collapsed, capped).
pub fn preview(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 160 {
        one.chars().take(160).collect()
    } else {
        one
    }
}

// ------------------------------------------------------------------- todos

#[derive(Clone)]
pub struct Todo {
    pub done: bool,
    #[cfg(windows)]
    pub schedule: crate::extras::Schedule,
    pub text: String,
}

pub fn load_todos() -> Vec<Todo> {
    fs::read_to_string(data_dir().join("todos.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (flag, text) = l.split_once('|')?;
            Some(Todo {
                done: flag.split(',').next().unwrap_or("").trim() == "1",
                #[cfg(windows)]
                schedule: crate::extras::Schedule::read(flag),
                text: text.to_string(),
            })
        })
        .collect()
}

fn today_key() -> String {
    let (y, m, d, ..) = crate::sys::local_time();
    format!("{y:04}-{m:02}-{d:02}")
}

/// (focus minutes, tasks finished) for today; resets itself on a new day.
pub fn load_focus_today() -> (u32, u32) {
    let text = fs::read_to_string(data_dir().join("focus_today.txt")).unwrap_or_default();
    let mut it = text.trim().split('|');
    if it.next() != Some(today_key().as_str()) {
        return (0, 0);
    }
    let mins = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let done = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    (mins, done)
}

pub fn save_focus_today(mins: u32, done: u32) {
    files::save(&data_dir().join("focus_today.txt"), format!("{}|{mins}|{done}", today_key()));
}

/// One pinned item <-> one line of text: newlines and backslashes are escaped.
pub(crate) fn pin_escape(p: &str) -> String {
    p.replace('\\', "\\\\").replace('\n', "\\n").replace('\r', "\\r")
}

pub(crate) fn pin_unescape(l: &str) -> String {
    let mut out = String::new();
    let mut chars = l.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Pinned clipboard items (they double as saved snippets) survive restarts.
pub fn load_pins() -> Vec<String> {
    fs::read_to_string(data_dir().join("pinned_clips.txt"))
        .unwrap_or_default()
        .lines()
        .map(pin_unescape)
        .filter(|s| !s.trim().is_empty())
        .collect()
}

pub fn save_pins(pins: &[String]) {
    let text: Vec<String> = pins.iter().map(|p| pin_escape(p)).collect();
    files::save(&data_dir().join("pinned_clips.txt"), text.join("\n"));
}

/// Files parked on the Shelf tab, one full path per line. Files that have since
/// been moved or deleted are marked as unavailable on Windows.
pub fn load_shelf() -> Vec<String> {
    fs::read_to_string(data_dir().join("shelf.txt"))
        .unwrap_or_default()
        .lines()
        .filter(|p| !p.is_empty() && (cfg!(windows) || std::path::Path::new(p).exists()))
        .map(String::from)
        .collect()
}

pub fn save_shelf(items: &[String]) {
    files::save(&data_dir().join("shelf.txt"), items.join("\n"));
}

/// Best scores of the four notch games (flight, bricks, slicer, run). The flying
/// game's old single-score file is read once if the new one is missing.
pub fn load_bests() -> [u32; 4] {
    let text = fs::read_to_string(data_dir().join("games_best.txt")).unwrap_or_default();
    let v: Vec<u32> = text.trim().split('|').filter_map(|p| p.parse().ok()).collect();
    if v.len() == 4 {
        [v[0], v[1], v[2], v[3]]
    } else {
        [load_game_best(), 0, 0, 0]
    }
}

pub fn save_bests(b: &[u32; 4]) {
    files::save(&data_dir().join("games_best.txt"), format!("{}|{}|{}|{}", b[0], b[1], b[2], b[3]));
}

/// Best score of the notch mini game.
pub fn load_game_best() -> u32 {
    fs::read_to_string(data_dir().join("game_best.txt"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

pub fn save_todos(todos: &[Todo]) {
    let mut s = String::new();
    for t in todos {
        s.push(if t.done { '1' } else { '0' });
        #[cfg(windows)]
        if t.schedule.due > 0 {
            s.push_str(&format!(",{},{},{}", t.schedule.due, t.schedule.repeat, t.schedule.notified as u8));
        }
        s.push('|');
        s.push_str(&t.text.replace('\n', " "));
        s.push('\n');
    }
    files::save(&data_dir().join("todos.txt"), s);
}

#[cfg(test)]
mod clip_tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(clip_kind_of("https://example.com"), ClipKind::Link);
        assert_eq!(clip_kind_of("a@b.co"), ClipKind::Mail);
        assert_eq!(clip_kind_of("/usr/bin"), ClipKind::Path);
        assert_eq!(clip_kind_of("cargo build --release"), ClipKind::Code);
        assert_eq!(clip_kind_of("hello there"), ClipKind::Text);
    }
}

#[cfg(test)]
mod pin_tests {
    use super::*;

    #[test]
    fn pins_survive_multiline_and_backslashes() {
        for t in ["plain", "two\nlines", r"C:\Users\me\file.txt", "tab\there\r\nwindows", r"ends with \"] {
            let one_line = pin_escape(t);
            assert!(!one_line.contains('\n') && !one_line.contains('\r'));
            assert_eq!(pin_unescape(&one_line), t);
        }
    }
}

#[cfg(all(test, windows))]
mod control_order_tests {
    use super::*;
    use crate::app::{ControlCard::*, CONTROL_CARDS};
    #[test]
    fn legacy_controls_move_actions_first_and_keep_hidden_ids_and_custom_order() {
        let legacy = parse_control_order("8,1,6,0,2,3,4,5,7,8,255");
        assert_eq!(legacy.len(), 13);
        assert_eq!(&legacy[..9], &[Recycle, Display, Desktop, Screenshot, Sound, Network, Power, Settings, Installed]);
        assert_eq!(parse_control_order("9,10,11,12,0,6,1,2,3,4,5,7,8"), CONTROL_CARDS);
        assert_eq!(parse_control_order("0,1,2,3,6,4,5,7,8"), CONTROL_CARDS);
        for (card, id) in [(Screenshot,0), (Display,1), (Sound,2), (Network,3), (Power,4),
            (Settings,5), (Desktop,6), (Installed,7), (Recycle,8)] {
            assert_eq!(card as u8, id);
            assert!(!card.visible(1 << id));
        }
        let mut custom = CONTROL_CARDS.to_vec();
        custom.reverse();
        let saved = format_order(custom.iter().map(|card| *card as u8));
        assert_eq!(parse_control_order(&saved), custom);
        assert!(Sound.definition().is_none());
        assert_eq!(CONTROL_CARDS.iter().filter(|card| card.definition().is_some()).count(), 12);
    }
}

#[cfg(windows)]
pub fn ai_copy_dpi(value:u16)->u16 {if (72..=600).contains(&value){value}else{150}}
