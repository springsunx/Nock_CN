//! Application state, animation and input handling. All of this runs on the
//! single UI thread, driven purely by window messages and a few short-lived
//! timers. When nothing is animating the process sits in GetMessage().

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::{Beep, MessageBeep};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desktop_layout;
use crate::gfx::*;
use crate::hotkey::Hotkey;
use crate::media::{self, Cmd, MediaState};
use crate::radio::{self, Kind, Radios, Req};
use crate::player_volume;
use crate::store::{self, AppEntry, Config, Todo};
use crate::sys;
use crate::text_input;
mod panels;
mod todo_drag;
mod favorite_players;
#[cfg(test)]
pub(crate) mod panel_layout_tests;
mod actions;
mod lyrics_ui;
mod notices;
pub(crate) mod pdf;
pub(crate) mod viewer;
mod shell_preview;
mod preview_input;
mod image_ops;
mod bitmap_export;
mod page_image;
mod preview_nav;
#[cfg(feature = "psd-preview")]
pub(crate) mod psd;
#[cfg(feature = "preview-probe")]
pub(crate) mod preview_probe;
pub(crate) const WM_VIEW_INPUT: u32 = viewer::WM_VIEW_INPUT;
pub(crate) const WM_SHELL_KEY: u32 = shell_preview::KEY;
pub(crate) const WM_SHELL_READY: u32 = shell_preview::READY;
pub(crate) const WM_PREVIEW_COPY: u32 = image_ops::WM_READY;
pub(crate) const WM_PREVIEW_NAV: u32 = preview_nav::WM_READY;
mod agenda;
mod alarms;
mod recycle;
mod shelf_folder;
mod shelf_recycle;
pub(crate) mod controls;
mod icon_jobs;
mod capture;
pub(crate) use capture::ocr::OcrPaths;
mod history;
mod archive;
pub use history::{ClipCategory, file_paths};
mod usage;
pub use agenda::{Agenda, FIXED_TIMES, QUICK_DAYS};

// ------------------------------------------------------------------ layout

pub const EXP_W: f32 = 600.0;
/// Sentinel stored in config `app_tag_tab` for the grouped 全部 overview tab.
pub const APP_TAB_ALL: &str = "|all";
pub const EXP_H: f32 = 250.0;
pub const TALL_EXP_H: f32 = 366.0;
pub const COL_H: f32 = 34.0;
pub const AUTO_HIDE_SPACE: f32 = 34.0;
pub(crate) const TALL_NOTICE_H: f32 = 64.0;
pub(crate) const ALARM_TEXT_X: f32 = 58.0;
pub(crate) const ALARM_TEXT_GAP: f32 = 8.0;
const NOTICE_MAX_CONTENT_W: f32 = 380.0;
pub const COL_DATE_W: f32 = 104.0;
pub const COL_IDLE_W: f32 = COL_DATE_W + 122.0 + AUTO_HIDE_SPACE;
pub const COL_MEDIA_W: f32 = 296.0 + AUTO_HIDE_SPACE;
pub const MEDIA_TEXT_X: f32 = 38.; // cover and its margins
pub const MEDIA_TEXT_END: f32 = 42.; // 12 px gap, 20 px equalizer, 10 px inset
pub const MEDIA_TIME_GAP: f32 = 10.;
pub const COL_TIMER_W: f32 = 132.0 + AUTO_HIDE_SPACE;
pub const MARGIN: f32 = 24.0; // room for spring overshoot
pub const TODO_ROWS: usize = 5;

/// Rows the app picker shows at once.
pub const PICK_ROWS: usize = 7;

/// Settings pages the Controls tab links to (display, sound, network, power, all settings).
pub const SETTINGS_PAGES: [&str; 5] = [
    "ms-settings:display",
    "ms-settings:sound",
    "ms-settings:network",
    "ms-settings:powersleep",
    "ms-settings:",
];
pub const CLIP_ROWS: usize = 5;

pub(crate) fn wheel_volume(level: f32, delta: i32) -> f32 {
    (level + 0.05 * delta as f32 / WHEEL_DELTA as f32).clamp(0.0, 1.0)
}

/// Posted once per display refresh while something animates (see `pump`).
pub const WM_FRAME: u32 = 0x8000 + 12; // WM_APP + 12
pub const WM_SHELF_FOLDER: u32 = 0x8000 + 14;
pub const WM_DISK_SPACE: u32 = 0x8000 + 15;
pub const WM_RECYCLE_READY: u32 = recycle::WM_READY;
pub const WM_ICONS_READY: u32 = icon_jobs::WM_READY;
pub const WM_PREVIEW_READY: u32 = preview_input::WM_READY;
pub const WM_RICH_CLIPBOARD: u32 = capture::WM_RICH_READY;
pub const WM_OCR_READY: u32 = WM_APP + 59;
pub const WM_MEDIA_TAB: u32 = WM_APP + 61;
pub const WM_PICTURE_PASTE: u32 = capture::WM_PASTE_READY;
pub const WM_CONTROLS_READY: u32 = controls::WM_READY;
pub const WM_PREVIEW_CLOSE: u32 = WM_APP + 39;

/// Seconds a page cross-fade takes.
const PAGE_FADE_S: f32 = 0.20;

/// Display-synced frame source. WM_TIMER is the lowest-priority message and ticks at
/// the ~15.6 ms system clock, so animation driven by it stutters. This thread sleeps
/// in `DwmFlush` (returns at each vblank) and posts WM_FRAME, which beats WM_TIMER in
/// the queue. It parks when nothing animates, so idle cost stays zero.
mod pump {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::thread::{self, Thread};
    use std::time::Duration;

    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    static ON: AtomicBool = AtomicBool::new(false);
    /// A WM_FRAME is queued and not yet handled; never queue a second one.
    static PENDING: AtomicBool = AtomicBool::new(false);
    static THREAD: OnceLock<Thread> = OnceLock::new();

    pub fn set(hwnd: isize, on: bool) {
        ON.store(on, Ordering::Release);
        if !on {
            return;
        }
        let t = THREAD.get_or_init(|| {
            thread::spawn(move || loop {
                while !ON.load(Ordering::Acquire) {
                    thread::park();
                }
                if unsafe { DwmFlush() }.is_err() {
                    thread::sleep(Duration::from_millis(16));
                }
                if ON.load(Ordering::Acquire) && !PENDING.swap(true, Ordering::AcqRel) {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), super::WM_FRAME, WPARAM(0), LPARAM(0));
                    }
                }
            })
            .thread()
            .clone()
        });
        t.unpark();
    }

    pub fn handled() {
        PENDING.store(false, Ordering::Release);
    }
}

const T_ANIM: usize = 1;
const T_SEC: usize = 2;
const T_MIN: usize = 3;
const T_LEAVE: usize = 4;
const T_HOVER: usize = 5;
const T_PASTE: usize = 6;
const T_EDGE: usize = 8;
const T_PEEK: usize = 9;
const T_FSCHK: usize = 10;
const T_STATS: usize = 18;
const T_GAME: usize = 19;
const T_WATER: usize = 20;
const T_EYES: usize = 21;
/// One-shot: hides the cycle page dots 2 s after the last scroll.
const T_DOTS: usize = 22;
/// One-shot, rare (3 to 8 minutes): the next buddy peek over the notch.
const T_BPEEK: usize = 23;
const T_PANEL_TIP: usize = 24;
const T_LAUNCH_HOTKEY: usize = 25;
const T_CONTROL_SORT: usize = 26;
const T_DESKTOP_REFRESH: usize = 27;
const T_MEDIA_PAUSE: usize = 29;
const T_SHELF_UPDATE: usize = 340;
/// How long a peek lasts, seconds.
const PEEK_SECS: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Media,
    Controls,
    Today,
    Stats,
    Clipboard,
    Shelf,
    Apps,
    Game,
    Power,
    Todo,
    Usage,
}

// Page discriminants are persisted. PAGES is the default display order.
pub const PAGES: [Page; 11] = [
    Page::Media,
    Page::Controls,
    Page::Today,
    Page::Todo,
    Page::Usage,
    Page::Stats,
    Page::Clipboard,
    Page::Shelf,
    Page::Apps,
    Page::Game,
    Page::Power,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ControlCard {
    Screenshot,
    Display,
    Sound,
    Network,
    Power,
    Settings,
    Desktop,
    Installed,
    Recycle,
    Topmost,
    ShowDesktop,
    Microphone,
    AudioOutput,
}

pub const CONTROL_CARDS: [ControlCard; 13] = [
    ControlCard::AudioOutput, ControlCard::Microphone,
    ControlCard::Screenshot, ControlCard::ShowDesktop, ControlCard::Topmost,
    ControlCard::Desktop, ControlCard::Recycle,
    ControlCard::Display, ControlCard::Network, ControlCard::Power, ControlCard::Installed, ControlCard::Settings,
    ControlCard::Sound, // Reserved persisted ID; no longer shown on the home page.
];

impl ControlCard {
    pub fn visible(self, hidden: u64) -> bool { hidden & (1 << self as u8) == 0 }
}

fn move_entry<T>(items: &mut [T], from: usize, to: usize) {
    if from < to {
        items[from..=to].rotate_left(1);
    } else if from > to {
        items[to..=from].rotate_right(1);
    }
}

impl Page {
    /// Stable config code: 1.. = page discriminant + 1.
    pub fn code(self) -> u8 {
        self as u8 + 1
    }
    pub fn from_code(code: u8) -> Option<Page> {
        Some(match code {
            1 => Page::Media,
            2 => Page::Controls,
            3 => Page::Today,
            4 => Page::Stats,
            5 => Page::Clipboard,
            6 => Page::Shelf,
            7 => Page::Apps,
            8 => Page::Game,
            9 => Page::Power,
            10 => Page::Todo,
            11 => Page::Usage,
            _ => return None,
        })
    }
    pub fn visible(self, hidden_tabs: u16) -> bool {
        hidden_tabs & (1 << self as u16) == 0
    }

    pub fn expanded_height(self) -> f32 {
        if self.uses_tall_layout() { TALL_EXP_H } else { EXP_H }
    }

    pub fn uses_tall_layout(self) -> bool {
        matches!(self, Self::Controls | Self::Todo | Self::Usage | Self::Stats | Self::Clipboard | Self::Shelf | Self::Apps)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Options,
    Notes,
    TextEntry,
    Collapse,
    Pin,
    AutoHide,
    Tab(Page),
    PrevSource,
    NextSource,
    OpenCover(u64),
    OpenSource(u64),
    Prev,
    PlayPause,
    Next,
    Seek,
    SeekUnavailable,
    JumpBackward,
    JumpForward,
    MediaVolume,
    MediaMute,
    LyricsToggle,
    LyricsNext,
    Player(usize),
    PlayerManage,
    PlayerPick(usize),
    PlayerDone(bool),
    PlayerClear,
    Quick(u8),
    ClipItem(usize),
    ClipCategory(ClipCategory),
    ClipLimit,
    ClipSave(usize),
    ClipLocate(usize),
    ClipOpenLink(usize),
    ClipScroll,
    PicturePreview(usize),
    Capture(bool),
    ExtractText,
    ClipClear,
    Launch(usize),
    TimerPreset(u32),
    /// type any number of minutes
    TimerCustom,
    /// pin / unpin the n-th clipboard row
    ClipPin(usize),
    ClipDel(usize),
    /// type to filter the clipboard list
    ClipSearch,
    ClipSearchClear,
    /// start a focus session on the n-th to-do
    TodoFocus(usize),
    /// open a Windows Settings page: an index into `SETTINGS_PAGES`
    OpenSettings(usize),
    /// Apps tab: open the picker / pin the n-th listed app / unpin the n-th pinned app / leave
    AppAdd,
    AppPick(usize),
    AppUnpin(usize),
    /// Apps tab: select 无标签 (0) or the n-th tag
    AppTagTab(usize),
    /// Apps tab: grouped overview of every tag
    AppAll,
    AppDone,
    AppSearch,
    AppGridScroll,
    AppPickerScroll,
    AppSmallIcons(bool),
    AddHotkey,
    HotkeyField(usize),
    SaveHotkey,
    CancelHotkey,
    /// the app list took too long: ask again
    AppRetry,
    /// look for new / changed apps again (keeps showing the current list meanwhile)
    AppRefresh,
    /// restart / shut down (asks to click twice)
    PowerRestart,
    PowerShutdown,
    /// click inside the running game
    GameClick,
    /// pick a game on the arcade screen
    GamePick(usize),
    /// back to the arcade screen
    GameBack,
    TimerToggle,
    TimerReset,
    TodoToggle(usize),
    TodoDel(usize),
    TodoAdd,
    TodoEdit(usize),
    TodoExpand,
    TodoSchedule,
    Agenda(Agenda),
    UsageRange(usize),
    UsagePause,
    TodoUndo,
    TodoScroll,
    AppWebsite,
    GridClear,
    ShelfSort,
    ShelfRefresh,
    ShelfUndo,
    /// Shelf tab: press on the n-th file (click opens it, dragging takes it out) / remove it / remove all
    ShelfItem(usize),
    ShelfPin(usize),
    ShelfDel(usize),
    ShelfClear,
    ShelfAdd,
    ShelfOpenMode,
    ShelfFolderMode(bool),
    ShelfBack,
    ShelfRoot,
    ShelfSearch,
    ShelfSearchClear,
    ShelfScroll,
    ShelfListView(bool),
    StatusSettings,
    StatusCard(u8),
    StatusScroll,
    StatusOpenDisk(u8),
    StatusOpenTaskManager(u8),
    ControlSettings,
    ControlCard(ControlCard),
    ControlGrip(ControlCard),
    /// Top-right corner of the Recycle Bin card: open the Recycle Bin window.
    RecycleOpen,
    ControlReset,
    MicrophoneMute,
    AudioSettings,
    OutputBack,
    OutputRefresh,
    OutputPick(usize),
    OutputPage(bool),
    DesktopUndo,
}

#[derive(Clone, Copy)]
pub struct Hit {
    pub r: Rect,
    pub act: Act,
}

#[derive(Clone, Copy)]
enum ScrollPane {
    Clips,
    Todos,
    Apps,
    AppPicker,
    Shelf,
    Status,
}

#[derive(Clone, Copy)]
enum Drag {
    Seek { rect: Rect, track_gen: u64 },
    MediaVolume { rect: Rect, player: bool },
    Scroll { track: Rect, thumb_height: f32, grab: f32, pane: ScrollPane },
    ControlSort(ControlCard),
    Reorder { source: Act, x: f32, y: f32, moved: bool },
}

#[derive(Clone, Copy)]
struct ShelfPress {
    index: usize,
    x: f32,
    y: f32,
    plain: bool,
}

#[derive(Clone)]
pub struct ShelfTile {
    pub icon: Option<ID2D1Bitmap>,
    pub kind: &'static str,
}

struct ShelfBox {
    origin: (f32, f32),
    bounds: Option<Rect>,
    previous_selection: Vec<usize>,
    additive: bool,
}

#[derive(Default)]
pub struct HotkeyEditor {
    pub fields: [Vec<u16>; 2],
    pub active: usize,
    pub cursor: Option<usize>,
    pub error: Option<&'static str>,
}

impl HotkeyEditor {
    /// Caret index in the active field (UTF-16 units); None keeps it at the end.
    pub(crate) fn cursor(&self) -> usize {
        let len = self.fields[self.active].len();
        self.cursor.unwrap_or(len).min(len)
    }
}

// ------------------------------------------------------------------ spring

#[derive(Clone, Copy)]
pub struct Spring {
    pub x: f32,
    v: f32,
}

impl Spring {
    fn new(x: f32) -> Self {
        Spring { x, v: 0.0 }
    }
    fn step(&mut self, target: f32, dt: f32) {
        const K: f32 = 520.0; // stiffness
        const ZETA: f32 = 0.82; // slightly under-damped: a hint of overshoot
        let c = 2.0 * ZETA * K.sqrt();
        let a = K * (target - self.x) - c * self.v;
        self.v += a * dt;
        self.x += self.v * dt;
    }
    fn settled(&self, target: f32) -> bool {
        (target - self.x).abs() < 0.25 && self.v.abs() < 3.0
    }
}

/// A Previous / Next press that has not shown up as a new track yet. The panel keeps
/// showing the old track (with a spinner) instead of dropping to "Nothing playing"
/// while the player loads the next one.
pub struct Skip {
    pub t0: Instant,
    pub next: bool,
    pub snap: MediaState,
    pub art: Option<ID2D1Bitmap>,
}

// --------------------------------------------------------------------- app

pub struct App {
    pub(crate) ime: crate::ime::ImeCaret,
    pub(crate) options: Option<crate::options::Options>,
    pub(crate) updates: crate::update::State,
    pub hwnd: HWND,
    pub gfx: Gfx,
    pub scale: f32,
    pub mon: RECT,
    pub cfg: Config,

    // window animation
    pub sw: Spring,
    pub sh: Spring,
    /// Last collapsed shape height, kept until a tall notice finishes shrinking.
    collapsed_height: f32,
    pub expanded: bool,
    pub pinned: bool,
    // Explorer can hand focus back to the previous window just after a tray click.
    tray_opened_at: Option<Instant>,
    pub hidden: bool,
    pub tucked: bool,
    /// A full-screen app (or tuck) is hiding the bar and notch, ignoring any peek.
    fs_hidden: bool,
    /// The bar/notch are temporarily shown over a full-screen video/browser.
    peek: bool,
    fs_peekable: bool,
    pub bar: Option<crate::bar::Bar>,
    pub pop: Option<crate::pop::Pop>,
    pub page: Page,
    pub eq_phase: f32,
    last_tick: Instant,
    /// page being faded out, and how far the cross-fade has got (1.0 = finished)
    pub prev_page: Page,
    pub page_t: f32,
    /// waiting for the player to load the track a Previous / Next press asked for
    pub skip: Option<Skip>,
    /// a window covers the notch (only tracked with the smart-hide option)
    smart_hit: bool,
    /// opacity of the notch and bar while they fade in or out, and where that is heading
    fade: f32,
    fade_to: f32,
    /// the fade-out has finished: now really hide
    fade_out_done: bool,
    /// the sliding highlight behind the active tab (x and width, in points)
    pub tab_x: f32,
    pub tab_w: f32,
    /// hover fade per control: (control, 0..1), so highlights ease in and out
    pub hover: Vec<(Act, f32)>,
    /// Smoothly animated CPU and memory usage bars.
    pub bar_cpu: f32,
    pub bar_mem: f32,
    anim_ms: u32,
    sec_on: bool,

    // input
    pub hits: Vec<Hit>,
    pub hot: Option<Act>,
    drag: Option<Drag>,
    drag_temporary_focus: bool,
    /// CPU and memory percent for the top bar (when enabled)
    pub stats: Option<(u32, u32)>,
    cpu_prev: (u64, u64),
    pub seek_frac: Option<f32>,
    tracking: bool,

    // media
    pub media: media::Handle,
    pub mstate: MediaState,
    pending_media_tab: Option<Arc<std::sync::OnceLock<Option<isize>>>>,
    media_caption: std::cell::OnceCell<(String, f32, f32)>,
    media_time_measure: std::cell::Cell<(&'static str, f32)>,
    pub(crate) lyrics: crate::lyrics::Lyrics,
    media_paused_at: Option<Instant>,
    pub art: Option<ID2D1Bitmap>,
    art_bytes: Option<Arc<Vec<u8>>>,
    art_gen: u64,
    cover_accent: Color,

    // controls
    pub volume: f32,
    pub muted: bool,
    pub has_volume: bool,
    pub media_volume: Option<(f32, bool)>,
    media_audio: Option<sys::AppAudio>,
    player_volume: player_volume::Handle,
    native_volume: Option<player_volume::Volume>,
    pub radio: radio::Handle,
    pub radios: Radios,
    pub brightness: Option<u32>,
    bri_asked: bool,

    // clipboard
    pub clips: Vec<String>,
    pub history_error: bool,
    pub pictures: capture::Pictures,
    /// pinned items: kept first, never cleared, saved between runs (also works as snippets)
    pub pins: Vec<String>,
    /// files parked on the Shelf tab (full paths) and their icons
    pub shelf: Vec<String>,
    pub shelf_tiles: Vec<ShelfTile>,
    pub shelf_folders: Vec<PathBuf>,
    pub shelf_filter: String,
    pub shelf_folder_error: bool,
    shelf_directory: crate::shelf::Directory,
    shelf_folder_load: Option<shelf_folder::Folder>,
    shelf_recycling: Option<Receiver<shelf_recycle::Outcome>>,
    shelf_matches: Option<Vec<usize>>,
    shelf_row: usize,
    /// a file is being dragged over the notch
    pub shelf_hover: bool,
    pub apps_drop_hover: bool,
    /// the drag itself opened the panel, so closing it again if nothing is dropped
    drop_auto_open: bool,
    shelf_press: Option<ShelfPress>,
    shelf_box: Option<ShelfBox>,
    pub shelf_selection: Vec<usize>,
    shelf_anchor: Option<usize>,
    panel_prev_fg: Option<HWND>,
    modal_open: bool,
    /// our own drag-out is running (no auto-close meanwhile)
    shelf_out: bool,
    pub clip_filter: String,
    pub clip_category: ClipCategory,
    clip_press: Option<history::ClipPress>,
    clip_icons: std::cell::RefCell<std::collections::HashMap<String,Option<ID2D1Bitmap>>>,
    pub entry_search: bool,
    pub clip_scroll: usize,
    /// months the top-bar calendar is shown away from the current month
    pub cal_off: i32,
    ignore_clip: Option<String>,

    // launcher
    pub apps: Vec<AppEntry>,
    pub players: favorite_players::Players,
    /// Tag names in tab order (also kept in apps.txt as `[tag]` sections).
    pub app_tags: Vec<String>,
    /// Selected tag tab: None = 无标签, Some(index) = app_tags[index].
    pub app_tag: Option<usize>,
    /// Grouped overview tab (全部) selected instead of a single tag.
    pub app_all: bool,
    /// Vertical scroll of the grouped overview, in logical pixels.
    pub app_all_scroll: f32,
    /// Horizontal scroll of the app tag bar, in logical pixels.
    pub app_tag_scroll: f32,
    /// Icons keyed by app identity for the grouped overview.
    pub app_all_icons: std::collections::HashMap<crate::icon_work::Key, Option<ID2D1Bitmap>>,
    pub app_icons: Vec<Option<ID2D1Bitmap>>,
    icon_jobs: icon_jobs::Jobs,

    // tasks
    pub timer_total_s: u32,
    /// Which page the scroll-up cycle is on: 0 time only, 1 date, 2 tasks left, 3 focus today.
    pub cycle: u8,
    /// The page dots stay visible until then.
    pub cycle_until: Option<Instant>,
    /// When the running buddy peek started.
    bpeek: Option<Instant>,
    /// Width of the glance last time the minute timer looked (to resize the pill when it changes).
    glance_last: f32,
    /// the task being focused on, and whether the timer is running a break
    timer_todo: Option<usize>,
    pub break_mode: bool,
    /// focus length to come back to after an automatic break
    cycle_focus_s: u32,
    /// today's focus minutes and finished tasks
    pub focus_today: u32,
    pub done_today: u32,
    timer_left_ms: i64,
    timer_start: Option<Instant>,
    pub todos: Vec<Todo>,
    pub todo_row: usize,
    todo_sort: Option<todo_drag::Preview>,
    pub draft: agenda::Draft,
    pub clock: agenda::Countdown,
    pub alarm: alarms::Alarm,
    pub usage: usage::Usage,
    pub show_done: bool,
    pub todo_undo: Option<(usize, Todo)>,
    pub grid_filter: String,
    pub shelf_pins: HashSet<String>,
    pub shelf_undo: Vec<(usize,String,bool)>,
    preview: Option<viewer::Viewer>,
    preview_loader: Option<preview_input::Loader>,
    preview_nav: preview_nav::State,
    preview_hold: Option<u32>,
    preview_clip: Option<String>,
    /// Last user-chosen compact preview placement `(x, y, w, h)`, remembered
    /// across previews in this session.
    preview_rect: Option<(i32, i32, i32, i32)>,
    preview_hook: Option<shell_preview::Hook>,
    shell_session: Option<shell_preview::Session>,
    pub recycle_available: Option<bool>,
    recycle_job: recycle::Worker,
    pub traffic: crate::extras::Traffic,
    pub entering: Option<Vec<u16>>,
    /// Caret index in `entering` (UTF-16 units); None keeps it at the end.
    entry_cursor: Option<usize>,
    /// the text being typed is a timer length in minutes, not a task
    pub entry_timer: bool,
    /// the notch was opened by the quick-add hotkey, so close it again afterwards
    capture_open: bool,
    /// output level 0..1 driving the music glow, smoothed
    pub level: f32,
    /// click squish and hover jiggle, both decaying 1 -> 0
    pub squish: f32,
    pub jiggle: f32,
    pub fx_phase: f32,
    beat_start: Option<Instant>,
    confetti_start: Option<Instant>,
    /// Transient notices; media, editors and clocks retain their own live state.
    pub notices: crate::notice::Queue,
    notice_sources: Option<crate::notice::sources::Sources>,
    audio_feedback: crate::notice::audio::Feedback,
    pub hub: crate::games::Hub,
    /// Apps tab picker: open?, the installed apps (None while loading), search text, scroll
    pub picking: bool,
    pub app_list: Option<Vec<(String, String)>>,
    pub app_loading: bool,
    /// when the current app-list request started (for the "taking too long" retry)
    pub app_load_t0: Option<Instant>,
    pub app_filter: String,
    pub app_scroll: usize,
    pub app_grid_row: usize,
    pub hotkey_editor: Option<HotkeyEditor>,
    pending_hotkey: Option<Hotkey>,
    /// icons of the rows shown so far, by app id
    pub picker_icons: Vec<(String, Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap>)>,
    /// seconds, for spinners
    pub spin_t: f32,
    /// which power button (1 restart, 2 shut down) was clicked once, and when
    pub power_confirm: Option<(u8, Instant)>,
    /// live numbers for the Stats page
    pub stat_cpu: u32,
    pub stat_mem: Option<sys::MemoryUsage>,
    stat_prev: (u64, u64),
    pub stat_hist: Vec<f32>,
    pub status_disks: Vec<sys::DiskSpace>,
    pub status_scroll: usize,
    pub control_options: bool,
    pub controls: controls::State,
    pub desktop_feedback: String,
    desktop_undo: Vec<desktop_layout::Undo>,
    desktop_layouts: Vec<desktop_layout::Undo>,
    desktop_exit: Option<desktop_layout::Display>,
    desktop_watch: Option<desktop_layout::RefreshWatch>,
    desktop_job: Option<Receiver<desktop_layout::Finished>>,
    pub status_options: bool,
    status_options_scroll: usize,
    status_load: Option<Receiver<Vec<sys::DiskSpace>>>,
    status_last_query: Option<Instant>,
    /// pointer inside the open panel (logical px) and whether the button is held, for the games
    cursor_x: f32,
    cursor_y: f32,
    mouse_down: bool,
    /// interval of the page animation timer (0 = off)
    page_ms: u32,
    game_last: Instant,
    prev_fg: HWND,
    /// Bluetooth device being connected/disconnected: (address, connect?, name).
    pub bt_busy: Option<(u64, bool, String)>,
    /// Frame counter for the connecting animations.
    pub link_phase: u32,
    /// Result of the last Wi-Fi/Bluetooth attempt, shown briefly: (which, text, ok).
    pub link_msg: Option<(crate::bar::BarAct, String, bool)>,
    /// Wi-Fi password being typed in the dropdown.
    pub pw: Option<crate::pop::PwEntry>,
    pub pw_prev_fg: HWND,
    pub buddy: Option<crate::buddy::Buddy>,
    pub stage: Option<crate::scene::Stage>,
    pub(crate) launcher: Option<crate::launcher::Launcher>,
    pub scene_seen: bool,
    /// smart hints: low-battery warning already shown, minutes of continuous use so far
    batt_warned: bool,
    active_min: u16,
    /// when the microphone started being used (a call), for the pill
    pub call_since: Option<Instant>,
    pub mic_muted: bool,
    /// minutes since the calendar link was fetched, and the meeting already announced
    cal_age: u16,
    cal_seen: Option<(i64, u8)>,
}

type AlertAct = crate::notice::Action;

pub const DEFAULT_ACCENT: Color = Color::rgb(105, 163, 255);

impl App {
    pub fn new(hwnd: HWND, scale: f32) -> Result<App> {
        let max_w = ((EXP_W + MARGIN) * scale).ceil() as i32 + 2;
        let max_h = ((TALL_EXP_H + MARGIN) * scale).ceil() as i32 + 2;
        let gfx = Gfx::new(max_w, max_h, scale)?;
        let mut cfg = store::load_config();
        cfg.ocr_ready = cfg.ocr_enabled && cfg.ocr_ready
            && OcrPaths::from_config(&cfg).and_then(|p| p.check()).is_ok();
        let (apps, app_tags) = store::load_apps_with_tags();
        let app_all = cfg.app_tag_tab == APP_TAB_ALL;
        let app_tag = if app_all || cfg.app_tag_tab.is_empty() {
            None
        } else {
            app_tags.iter().position(|t| *t == cfg.app_tag_tab)
        };
        let collapsed_height=if cfg.top_bar {crate::bar::BAR_H}else{COL_H};
        let page = cfg.tab_order.iter().copied().find(|p| p.visible(cfg.hidden_tabs)).unwrap_or(Page::Media);
        let mut a = App {
            ime: crate::ime::ImeCaret::default(),
            options: None,
            updates: Default::default(),
            hwnd,
            gfx,
            scale,
            mon: RECT::default(),
            cfg,
            sw: Spring::new(COL_IDLE_W),
            sh: Spring::new(COL_H), // corrected in new() once cfg is known
            collapsed_height,
            expanded: false,
            pinned: false,
            tray_opened_at: None,
            hidden: false,
            tucked: false,
            fs_hidden: false,
            peek: false,
            fs_peekable: false,
            bar: None,
            pop: None,
            page,
            eq_phase: 0.0,
            last_tick: Instant::now(),
            prev_page: page,
            page_t: 1.0,
            skip: None,
            smart_hit: false,
            fade: 1.0,
            fade_to: 1.0,
            fade_out_done: false,
            tab_x: 0.0,
            tab_w: 0.0,
            hover: Vec::new(),
            bar_cpu: 0.0,
            bar_mem: 0.0,
            anim_ms: 0,
            sec_on: false,
            hits: Vec::new(),
            hot: None,
            drag: None,
            drag_temporary_focus: false,
            stats: None,
            cpu_prev: (0, 0),
            seek_frac: None,
            tracking: false,
            media: media::start(hwnd.0 as isize),
            mstate: MediaState::default(),
            pending_media_tab: None,
            media_caption: Default::default(),
            media_time_measure: Default::default(),
            lyrics: crate::lyrics::Lyrics::default(),
            media_paused_at: None,
            art: None,
            art_bytes: None,
            art_gen: 0,
            cover_accent: DEFAULT_ACCENT,
            volume: 0.0,
            muted: false,
            has_volume: false,
            media_volume: None,
            media_audio: None,
            player_volume: player_volume::Handle::start(hwnd.0 as isize),
            native_volume: None,
            radio: radio::start(hwnd.0 as isize),
            radios: Radios::default(),
            brightness: None,
            bri_asked: false,
            clips: Vec::new(),
            history_error: false,
            pictures: Default::default(),
            pins: store::load_pins(),
            shelf: store::load_shelf(),
            shelf_folders: Vec::new(),
            shelf_filter: String::new(),
            shelf_folder_error: false,
            shelf_directory: Default::default(),
            shelf_folder_load: None,
            shelf_recycling: None,
            shelf_matches: None,
            shelf_tiles: Vec::new(),
            shelf_row: 0,
            shelf_hover: false,
            apps_drop_hover: false,
            drop_auto_open: false,
            shelf_press: None,
            shelf_box: None,
            shelf_selection: Vec::new(),
            shelf_anchor: None,
            panel_prev_fg: None,
            modal_open: false,
            shelf_out: false,
            clip_filter: String::new(),
            clip_category: ClipCategory::All,
            clip_press: None,
            clip_icons: Default::default(),
            entry_search: false,
            clip_scroll: 0,
            cal_off: 0,
            ignore_clip: None,
            apps,
            app_tags,
            app_tag,
            app_all,
            app_all_scroll: 0.0,
            app_tag_scroll: 0.0,
            app_all_icons: std::collections::HashMap::new(),
            app_icons: Vec::new(),
            players: Default::default(),
            icon_jobs: Default::default(),
            timer_total_s: 25 * 60,
            cycle: 0,
            cycle_until: None,
            bpeek: None,
            glance_last: 0.0,
            timer_todo: None,
            break_mode: false,
            cycle_focus_s: 25 * 60,
            focus_today: store::load_focus_today().0,
            done_today: store::load_focus_today().1,
            timer_left_ms: 25 * 60 * 1000,
            timer_start: None,
            todos: store::load_todos(),
            todo_row: 0,
            draft: Default::default(),
            usage: Default::default(),
            clock: agenda::Countdown { fields:[0,5,0], ..Default::default() },
            alarm: alarms::Alarm::default(),
            show_done: false,
            todo_undo: None,
            todo_sort: None,
            grid_filter: String::new(),
            shelf_pins: std::fs::read_to_string(store::data_dir().join("shelf_pins.txt"))
                .unwrap_or_default().lines().map(String::from).collect(),
            shelf_undo: Vec::new(),
            preview: None,
            preview_loader: None,
            preview_nav: preview_nav::State::default(),
            preview_hold: None,
            preview_clip: None,
            preview_rect: None,
            preview_hook: None,
            shell_session: None,
            recycle_available: None,
            recycle_job: Default::default(),
            traffic: Default::default(),
            entering: None,
            entry_cursor: None,
            entry_timer: false,
            capture_open: false,
            level: 0.0,
            squish: 0.0,
            jiggle: 0.0,
            fx_phase: 0.0,
            beat_start: None,
            confetti_start: None,
            notices: Default::default(),
            notice_sources: None,
            audio_feedback: Default::default(),
            hub: crate::games::Hub::new(store::load_bests()),
            picking: false,
            app_list: None,
            app_loading: false,
            app_load_t0: None,
            app_filter: String::new(),
            app_scroll: 0,
            app_grid_row: 0,
            hotkey_editor: None,
            pending_hotkey: None,
            picker_icons: Vec::new(),
            spin_t: 0.0,
            power_confirm: None,
            stat_cpu: 0,
            stat_mem: None,
            stat_prev: (0, 0),
            stat_hist: Vec::new(),
            status_disks: Vec::new(),
            status_scroll: 0,
            control_options: false,
            controls: controls::State::default(),
            desktop_feedback: String::new(),
            desktop_undo: Vec::new(),
            desktop_layouts: Vec::new(),
            desktop_exit: None,
            desktop_watch: None,
            desktop_job: None,
            status_options: false,
            status_options_scroll: 0,
            status_load: None,
            status_last_query: None,
            cursor_x: 0.0,
            cursor_y: 0.0,
            mouse_down: false,
            page_ms: 0,
            game_last: Instant::now(),
            prev_fg: HWND::default(),
            bt_busy: None,
            link_phase: 0,
            link_msg: None,
            pw: None,
            pw_prev_fg: HWND::default(),
            buddy: None,
            stage: None,
            launcher: None,
            scene_seen: false,
            batt_warned: false,
            call_since: None,
            mic_muted: false,
            cal_age: 60,
            cal_seen: None,
            active_min: 0,
        };
        a.update_monitor();
        sys::watch_mic(hwnd.0 as isize);
        sys::watch_mic_sessions(hwnd.0 as isize);
        a.resolve_players();
        a.load_app_icons();
        a.update_shelf_matches();
        a.load_shelf_icons();
        a.snap_tab();
        a.load_pictures();
        a.restore_history();
        a.remember_control_window(unsafe { GetForegroundWindow() });
        let (w, h) = a.target_size();
        a.sw = Spring::new(w);
        a.sh = Spring::new(h);
        Ok(a)
    }

    // ------------------------------------------------------------ helpers --

    pub(crate) fn set_timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, ms, None);
        }
    }
    pub(crate) fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }

    pub fn update_monitor(&mut self) {
        let Some(m) = sys::monitor_for_config(&self.cfg.monitor_id, self.cfg.monitor) else { return };
        self.mon = m.rect;
        // for "I can't see it" reports: which monitor Nock drew on, and how many there are
        let count = unsafe { GetSystemMetrics(SM_CMONITORS) };
        sys::log_visibility(&format!(
            "monitor {} {},{},{},{} (of {count} monitor(s)), scale {:.2}",
            m.id, m.rect.left, m.rect.top, m.rect.right, m.rect.bottom, self.scale
        ));
    }

    /// Rebuild all GPU-side resources (new DPI).
    pub fn rebuild_gfx(&mut self, scale: f32) {
        let max_w = ((EXP_W + MARGIN) * scale).ceil() as i32 + 2;
        let max_h = ((TALL_EXP_H + MARGIN) * scale).ceil() as i32 + 2;
        if let Ok(g) = Gfx::new(max_w, max_h, scale) {
            self.invalidate_shelf_icon_surfaces();
            self.gfx = g;
            self.scale = scale;
            self.media_caption.take();
            self.media_time_measure.set(("", 0.));
            self.alarm.measure_todo(&self.gfx);
            self.load_art();
            self.load_app_icons();
            self.load_shelf_icons();
        }
        self.update_reserve();
    }

    // This controls only the collapsed notch. Keep the session and controls
    // available on the Media tab even when the clock is showing.
    pub fn has_media(&self) -> bool {
        self.mstate.has_track() && self.pause_remaining_ms() != Some(0)
    }

    pub(crate) fn media_caption(&self) -> (&str, f32, f32) {
        let (label, width, title_width) = self.media_caption.get_or_init(|| {
            let title = self.mstate.title.trim();
            let artist = self.mstate.artist.trim();
            let title = if title.is_empty() { "未知曲目" } else { title };
            let label = if artist.is_empty() { title.to_owned() } else { format!("{title}  ·  {artist}") };
            let width = self.gfx.text_width(&label, &self.gfx.fonts.small).ceil() + 1.;
            let title_width = if artist.is_empty() { width } else {
                self.gfx.text_width(title, &self.gfx.fonts.small).ceil()
            };
            (label, width, title_width)
        });
        (label, *width, *title_width)
    }

    /// Measure one tabular-digit sample per format, never per animation frame.
    pub(crate) fn media_time_width(&self) -> f32 {
        let countdown = self.clock.active();
        let sample = if countdown {
            if self.clock.remaining().as_millis().div_ceil(1000) >= 3600 { "00:00:00" } else { "00:00" }
        } else if self.timer_running() {
            match self.timer_remaining_ms() / 1000 {
                0..=599 => "0:00",
                600..=3599 => "00:00",
                3600..=35999 => "0:00:00",
                _ => "00:00:00",
            }
        } else {
            return 0.;
        };
        let (last, mut width) = self.media_time_measure.get();
        if last != sample {
            width = self.gfx.text_width(sample, &self.gfx.fonts.small).ceil() + 2.;
            self.media_time_measure.set((sample, width));
        }
        width + if countdown { 24. } else { 0. }
    }

    fn sync_media_time_width(&mut self) {
        if !self.expanded && self.has_media() && !self.alerting() && self.alarm.started.is_none()
            && (self.sw.x - self.target_size().0).abs() > 0.5 {
            self.retarget();
        }
    }

    fn pause_remaining_ms(&self) -> Option<u32> {
        if self.cfg.media_pause_seconds == 0 || self.mstate.playing { return None; }
        let elapsed = self.media_paused_at?.elapsed().as_millis();
        Some((self.cfg.media_pause_seconds as u128 * 1000).saturating_sub(elapsed) as u32)
    }

    fn arm_pause_timer(&self) {
        self.kill_timer(T_MEDIA_PAUSE);
        if let Some(ms) = self.pause_remaining_ms().filter(|&ms| ms > 0) {
            self.set_timer(T_MEDIA_PAUSE, ms);
        }
    }

    pub(crate) fn set_media_pause_seconds(&mut self, seconds: u16) {
        self.cfg.media_pause_seconds = seconds;
        store::save_config(&self.cfg);
        self.arm_pause_timer();
        self.retarget();
        self.sync_timers();
    }

    pub fn timer_running(&self) -> bool {
        self.timer_start.is_some()
    }
    pub fn timer_remaining_ms(&self) -> i64 {
        match self.timer_start {
            Some(t) => self.timer_left_ms - t.elapsed().as_millis() as i64,
            None => self.timer_left_ms,
        }
        .max(0)
    }

    fn eq_active(&self) -> bool {
        !self.expanded
            && !self.hidden
            && self.cfg.eq_animation
            && self.mstate.playing
            && self.mstate.has_track()
    }

    /// Heartbeat after copying a link: 0..1, two quick bumps ("lub-dub").
    pub fn beat_factor(&self) -> f32 {
        let Some(t0) = self.beat_start else { return 0.0 };
        let t = t0.elapsed().as_secs_f32();
        let bump = |c: f32, w: f32| (-((t - c) / w).powi(2)).exp();
        (bump(0.08, 0.06) + 0.8 * bump(0.36, 0.07)).min(1.0)
    }

    /// Seconds since the confetti burst, while it is still falling.
    pub fn confetti_t(&self) -> Option<f32> {
        self.confetti_start.map(|t| t.elapsed().as_secs_f32()).filter(|t| *t < 3.0)
    }

    fn fx_active(&self) -> bool {
        self.squish > 0.0
            || self.jiggle > 0.0
            || self.beat_start.is_some_and(|t| t.elapsed().as_secs_f32() < 1.0)
            || self.confetti_t().is_some()
            || self.bpeek.is_some()
    }

    pub fn alerting(&self) -> bool {
        self.notice().is_some()
    }

    /// Height of the collapsed pill: flush with the top bar when it is on.
    pub fn col_h(&self) -> f32 {
        if self.cfg.top_bar {
            crate::bar::BAR_H
        } else {
            COL_H
        }
    }

    /// Bottom-corner radius of the collapsed pill.
    pub fn col_rad(&self) -> f32 {
        if self.cfg.top_bar {
            12.0
        } else {
            17.0
        }
    }

    fn target_size(&self) -> (f32, f32) {
        let (w, h) = self.base_size();
        if self.expanded || self.alarm.started.is_some() || self.alerting() {
            (w, h)
        } else {
            (w + self.indicators().width() + self.notes_space(), h)
        }
    }

    fn base_size(&self) -> (f32, f32) {
        if self.expanded {
            (EXP_W, self.page.expanded_height())
        } else if self.alarm.started.is_some() {
            (self.alarm.notch_width(), TALL_NOTICE_H)
        } else if self.clock.active() && !self.alerting() && !self.has_media() {
            (COL_TIMER_W+18.,self.col_h())
        } else if let Some(showing) = self.notice() {
            let n=&showing.notice;
            let width=if n.level.is_some(){230.0}else{
                let title=self.gfx.text_width(&n.title,&self.gfx.fonts.body);
                let detail=self.gfx.text_width(&n.detail,&self.gfx.fonts.small);
                (title.max(detail)+64.0).clamp(220.0,NOTICE_MAX_CONTENT_W)
            };
            (width+AUTO_HIDE_SPACE,if n.tall(){TALL_NOTICE_H}else{self.col_h()})
        } else if self.call_since.is_some() && !self.timer_running() && !self.clock.active() {
            (COL_TIMER_W + 20.0, self.col_h())
        } else if self.has_media() {
            let time = self.media_time_width();
            let extra = if time > 0. { time + MEDIA_TIME_GAP } else { 0. };
            let width = MEDIA_TEXT_X + self.media_caption().1 + extra + MEDIA_TEXT_END + AUTO_HIDE_SPACE;
            (width.min(COL_MEDIA_W), self.col_h())
        } else if self.timer_running() {
            (COL_TIMER_W, self.col_h())
        } else {
            (COL_IDLE_W + self.glance_extra_w() + self.date_width() - COL_DATE_W
                + if self.cfg.show_seconds {24.}else{0.}, self.col_h())
        }
    }

    /// Text and reserved width (fixed, so numbers never jitter) of the idle glance slot.
    pub fn glance(&self) -> Option<(String, f32)> {
        let kind = self.glance_kind();
        let left = self.todos.iter().filter(|t| !t.done).count();
        let meeting = if kind == 4 {
            let (now, _) = crate::cal::now();
            let hours = self.cfg.idle_meeting_hours as i64;
            next_meeting(&crate::cal::EVENTS.lock().unwrap(), now, hours).map(|e| meeting_text(&e.title, e.start, self.cfg.clock_24h))
        } else {
            None
        };
        glance_text(&GlanceIn { kind, has_todos: !self.todos.is_empty(), left, focus_min: self.focus_today, stats: self.stats, meeting })
    }

    /// What the slot shows right now: the cycle page when cycling is on, else the chosen glance.
    /// Kinds: 0 none, 1 tasks left, 2 focus today, 3 CPU and RAM, 4 next meeting, 5 date.
    pub fn glance_kind(&self) -> u8 {
        if self.cfg.idle_cycle {
            [0, 5, 1, 2][(self.cycle % 4) as usize]
        } else {
            self.cfg.idle_glance
        }
    }

    /// What the state glyph shows: the mic and battery states win over a running focus session.
    pub fn dot_state(&self) -> DotState {
        dot_state(self.call_since.is_some(), self.mic_muted, self.batt_warned, self.timer_running())
    }

    /// Height factor of the running buddy peek, 0 to 1 (None when no peek is running).
    pub fn peek_k(&self) -> Option<f32> {
        peek_height(self.bpeek?.elapsed().as_secs_f32())
    }

    /// Seconds into the running peek (0 when none).
    pub fn peek_t(&self) -> f32 {
        self.bpeek.map_or(0.0, |t| t.elapsed().as_secs_f32())
    }

    /// Arm the next peek with one long one-shot timer (nothing at all when peeks are off).
    pub fn plan_peek(&mut self) {
        self.kill_timer(T_BPEEK);
        let kind = crate::buddy::BuddyKind::from_id(self.cfg.buddy);
        if self.cfg.peek && matches!(kind, Some(crate::buddy::BuddyKind::Robot | crate::buddy::BuddyKind::Cat)) {
            let (_, _, _, _, h, m, s, ms) = sys::local_time();
            self.set_timer(T_BPEEK, peek_delay_ms((h * 3600 + m * 60 + s) * 1000 + ms));
        }
    }

    fn on_peek_timer(&mut self) {
        self.kill_timer(T_BPEEK);
        if !self.cfg.peek {
            return;
        }
        // only when the notch is visible, closed and showing just the clock or a timer, and no scene plays
        let ok = !self.hidden && !self.fs_hidden && !self.expanded && !self.scene_active() && self.cfg.buddy != 0 && !self.alerting() && !self.has_media();
        if !ok {
            self.set_timer(T_BPEEK, 60_000);
            return;
        }
        self.bpeek = Some(Instant::now());
        self.last_tick = Instant::now();
        self.set_anim(16);
        self.render();
        self.plan_peek();
    }

    pub fn toggle_peek(&mut self) {
        self.cfg.peek = !self.cfg.peek;
        store::save_config(&self.cfg);
        self.plan_peek();
    }

    pub(crate) fn notes_space(&self) -> f32 {
        if self.cfg.notes_icon { 27. } else { 0. }
    }

    pub(crate) fn toggle_notes_icon(&mut self) {
        self.cfg.notes_icon = !self.cfg.notes_icon;
        store::save_config(&self.cfg);
        self.retarget();
        if !self.hidden { self.render(); }
    }

    pub fn toggle_state_dot(&mut self) {
        self.cfg.state_dot = !self.cfg.state_dot;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    /// Page dots are showing (during and just after a scroll).
    pub fn cycle_dots(&self) -> bool {
        self.cfg.idle_cycle && self.cycle_until.is_some_and(|t| Instant::now() < t)
    }

    /// True when the collapsed pill would show only the clock.
    fn idle_pill(&self) -> bool {
        !self.clock.active() && self.alarm.started.is_none() && !self.alerting() && !(self.call_since.is_some() && !self.timer_running()) && !self.has_media() && !self.timer_running()
    }

    /// Scroll up over the idle pill: next page. A one-shot timer hides the dots afterwards.
    fn cycle_next(&mut self) {
        self.cycle = (self.cycle + 1) % 4;
        self.cycle_until = Some(Instant::now() + std::time::Duration::from_secs(2));
        self.set_timer(T_DOTS, 2000);
        self.retarget();
        self.render();
    }

    pub fn toggle_day_line(&mut self) {
        self.cfg.day_line = !self.cfg.day_line;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    pub fn toggle_idle_cycle(&mut self) {
        self.cfg.idle_cycle = !self.cfg.idle_cycle;
        self.cycle = 0;
        store::save_config(&self.cfg);
        // the CPU and RAM sampling follows what the slot shows
        self.sync_stats();
        if !self.hidden && !self.expanded {
            self.retarget();
            self.render();
        }
    }

    /// Extra pill width for the glance (separator and padding included).
    pub fn glance_extra_w(&self) -> f32 {
        self.glance().map_or(0.0, |(_, w)| w + 16.0)
    }

    pub fn set_idle_glance(&mut self, v: u8) {
        self.cfg.idle_glance = v.min(4);
        store::save_config(&self.cfg);
        self.sync_stats();
        if !self.hidden && !self.expanded {
            self.retarget();
            self.render();
        }
    }

    pub fn toggle_idle_focus_bar(&mut self) {
        self.cfg.idle_focus_bar = !self.cfg.idle_focus_bar;
        store::save_config(&self.cfg);
        if !self.hidden {
            self.render();
        }
    }

    /// The shared panel chrome finishes opening at the compact height.
    /// Tall pages can continue growing without fading the tabs again.
    pub fn t_expand(&self) -> f32 {
        let base=self.collapsed_height.max(self.col_h());
        ((self.sh.x-base)/(EXP_H-base)).clamp(0.0,1.0)
    }

    fn retarget(&mut self) {
        self.last_tick = Instant::now();
        self.set_anim(16);
    }

    fn set_anim(&mut self, ms: u32) {
        if self.anim_ms == ms {
            return;
        }
        // 16 means "every frame": use the display-synced pump instead of WM_TIMER
        pump::set(self.hwnd.0 as isize, ms == 16);
        if ms == 0 || ms == 16 {
            self.kill_timer(T_ANIM);
        } else {
            self.set_timer(T_ANIM, ms);
        }
        self.anim_ms = ms;
    }

    /// One display refresh while animating (posted by the pump).
    pub fn on_frame(&mut self) {
        pump::handled();
        if self.anim_ms == 16 {
            self.on_anim_tick();
        }
    }

    fn needs_second_ui_tick(&self) -> bool {
        !self.hidden && (
            (self.expanded && (self.mstate.playing || matches!(self.page, Page::Media | Page::Stats)))
            || self.timer_running()
            || (self.cfg.show_seconds && ((!self.expanded && self.idle_pill())
                || (self.bar_visible() && self.cfg.clock_style == 0)))
        )
    }

    /// Share one 1 Hz timer across the UI and the network card.
    pub fn sync_timers(&mut self) {
        self.update_lyrics();
        self.refresh_notices();
        let source = (!self.hidden && self.expanded && self.page == Page::Media)
            .then_some(self.mstate.source_app_id.as_str());
        if self.player_volume.watch(source) {
            self.native_volume = None;
        }
        let network = self.status_card_visible(30);
        if network {
            self.traffic.ensure_started();
        } else {
            self.traffic = Default::default();
        }
        let need = network || self.needs_second_ui_tick();
        if need && !self.sec_on {
            self.set_timer(T_SEC, 1000);
            self.sec_on = true;
        } else if !need && self.sec_on {
            self.kill_timer(T_SEC);
            self.sec_on = false;
        }
        // the mini game ticks at 60 Hz only while its tab is open
        let want: u32 = if self.expanded && !self.hidden {
            match self.page {
                Page::Game if self.hub.is_playing() => 16,
                Page::Controls if !self.control_options && (self.controls.output_open
                    || [ControlCard::Recycle, ControlCard::Microphone, ControlCard::AudioOutput].iter()
                        .any(|card| card.visible(self.cfg.hidden_control_cards))) => 2000,
                Page::Apps if self.picking && (self.app_list.is_none() || self.app_loading) => 33,
                _ => 0,
            }
        } else {
            0
        };
        if want != self.page_ms {
            if want == 0 {
                self.kill_timer(T_GAME);
            } else {
                self.game_last = Instant::now();
                self.set_timer(T_GAME, want);
            }
            self.page_ms = want;
        }
        // keep the equaliser running (or not)
        if self.eq_active() && self.anim_ms == 0 {
            self.last_tick = Instant::now();
            self.set_anim(50);
        }
    }

    /// One-shot timer that fires at the next minute boundary (for the clock).
    pub fn arm_minute_timer(&self) {
        let (_, _, _, _, _, _, s, ms) = sys::local_time();
        let wait = (60 - s) * 1000 - ms + 30;
        self.set_timer(T_MIN, wait.max(100));
    }

    // -------------------------------------------------------------- render --

    pub fn render(&mut self) {
        self.refresh_notices();
        if self.hidden || self.capturing() {
            self.ime.clear(self.hwnd);
            return;
        }
        let w = self.sw.x.clamp(60.0, EXP_W + MARGIN);
        let h = self.sh.x.clamp(20.0, TALL_EXP_H + MARGIN);
        // The hover squash grows the pill a few points past its resting size, so the
        // window gets a little spare room (sides and bottom) while it plays.
        let squash = !self.expanded && self.jiggle > 0.0;
        let pad = if squash { (6.0 * self.scale).round() as i32 } else { 0 };
        let padb = if squash { (3.0 * self.scale).round() as i32 } else { 0 };
        let pw = (w * self.scale).round() as i32 + 2 * pad;
        let ph = (h * self.scale).round() as i32 + padb;
        if self.gfx.begin(pw, ph).is_err() {
            return;
        }
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
        if squash {
            let (sx, sy) = crate::ui::squash(self.jiggle);
            let g = &self.gfx;
            g.shifted(pad as f32 / self.scale, 0.0, || {
                g.scaled(w / 2.0, 0.0, sx, sy, || crate::ui::draw(self, w, h, &mut hits))
            });
            for hit in &mut hits {
                hit.r.x = pad as f32 / self.scale + w / 2.0 + (hit.r.x - w / 2.0) * sx;
                hit.r.y *= sy;
                hit.r.w *= sx;
                hit.r.h *= sy;
            }
        } else {
            crate::ui::draw(self, w, h, &mut hits);
        }
        self.hits = hits;
        let _ = self.gfx.end();
        let mon_w = self.mon.right - self.mon.left;
        let x = self.mon.left + (mon_w - pw) / 2;
        let y = self.mon.top;
        let _ = self.gfx.present(self.hwnd, x, y, pw, ph);
        let caret = if self.is_entering() { self.gfx.caret_rect() } else { None };
        self.ime.sync(self.hwnd, caret, self.scale);
    }

    // ----------------------------------------------------------- animation --

    fn on_anim_tick(&mut self) {
        let previous_width=self.sw.x;
        let now = Instant::now();
        let mut dt = (now - self.last_tick).as_secs_f32().min(0.05);
        self.last_tick = now;
        if self.bpeek.is_some_and(|t| t.elapsed().as_secs_f32() >= PEEK_SECS) {
            self.bpeek = None; // the peek is over
        }
        self.refresh_notices();
        if self.eq_active() || self.alerting() {
            self.eq_phase += dt * 9.0;
        }
        self.fx_phase += dt * 45.0;
        self.squish = (self.squish - dt * 4.5).max(0.0);
        self.jiggle = (self.jiggle - dt * 2.5).max(0.0); // the 0.4 s hover squash
        if self.eq_active() {
            // music glow follows the real output level (with a slow release)
            let peak = sys::audio_peak().unwrap_or(0.5 + 0.4 * self.eq_phase.sin());
            self.level = peak.max(self.level - dt * 2.2);
        } else {
            self.level = (self.level - dt * 4.0).max(0.0);
        }
        if self.page_t < 1.0 {
            self.page_t = (self.page_t + dt / PAGE_FADE_S).min(1.0);
        }
        let (tw, th) = self.target_size();
        let dt0 = dt;
        while dt > 0.0 {
            let h = dt.min(1.0 / 240.0);
            self.sw.step(tw, h);
            self.sh.step(th, h);
            dt -= h;
        }
        if self.skip.is_some() {
            self.spin_t += dt0;
            if self.skip_done() {
                self.skip = None;
            }
        }
        let ui_busy = self.step_ui(dt0) || self.skip.is_some();
        let moving = !(self.sw.settled(tw) && self.sh.settled(th)) || self.page_t < 1.0 || ui_busy;
        if !moving {
            self.sw = Spring::new(tw);
            self.sh = Spring::new(th);
        }
        self.render();
        if self.cfg.lyrics_enabled && !self.lyrics.text.is_empty()
            && (self.sw.x-previous_width).abs()>0.01 {self.render_bar();}
        let next = if moving || self.fx_active() {
            16
        } else if self.eq_active() || self.alerting() {
            50
        } else {
            0
        };
        self.set_anim(next);
    }

    pub fn on_timer(&mut self, id: usize) {
        match id {
            crate::lyrics::TIMER => self.update_lyrics(),
            notices::TIMER => self.notice_tick(),
            capture::T_CAPTURE=>self.poll_capture(),
            capture::ocr::IDLE_TIMER => self.release_idle_ocr(),
            capture::T_CLIP_RETRY => self.retry_clipboard(),
            capture::T_DRAG_CLEANUP => self.clean_drag_images(false),
            usage::T_USAGE=>self.update_usage(),
            agenda::CLOCK => self.clock_tick(),
            alarms::TICK | alarms::SOUND => self.alarm_tick(id),
            T_ANIM => self.on_anim_tick(),
            T_SHELF_UPDATE => self.on_shelf_folder_ready(),
            T_EDGE => {
                self.kill_timer(T_EDGE);
                if self.fs_peekable && !self.peek && self.cursor_in_edge_zone() {
                    // The search card is an ordinary window now: peeking the
                    // notch at the top edge must not close it (the notch and
                    // bar overlay the card instead).
                    self.peek = true;
                    if crate::tray_menu_open() {
                        // The native menu holds mouse input. Release it before
                        // revealing the notch with the normal foreground state.
                        let _ = unsafe { EndMenu() };
                    } else {
                        self.on_foreground();
                    }
                    self.set_timer(T_PEEK, 450);
                }
            }
            T_PEEK => self.on_peek_tick(),
            T_MEDIA_PAUSE => {
                // A stale or early timer must not hide a recently resumed track.
                self.arm_pause_timer();
                if self.pause_remaining_ms() == Some(0) {
                    self.retarget();
                    self.sync_timers();
                }
            }
            T_CONTROL_SORT => {
                if matches!(self.drag,Some(Drag::Reorder{moved:true,..})) {
                    self.scroll_reorder();
                }
            }
            T_DESKTOP_REFRESH => {
                if self.desktop_job.is_none() {
                    self.kill_timer(T_DESKTOP_REFRESH);
                    if !self.desktop_layouts.is_empty() {
                        self.desktop_job = desktop_layout::check_refresh(self.hwnd, self.desktop_layouts.clone()).ok();
                    }
                }
            }
            T_GAME => self.on_game_tick(),
            T_WATER => self.water_reminder(),
            T_EYES => self.eye_reminder(),
            T_BPEEK => self.on_peek_timer(),
            T_DOTS => {
                self.kill_timer(T_DOTS);
                self.cycle_until = None;
                if !self.expanded && !self.hidden {
                    self.render();
                }
            }
            T_STATS => self.on_stats_tick(),
            T_FSCHK => {
                self.kill_timer(T_FSCHK);
                self.on_foreground();
            }
            crate::pop::T_POPLEAVE => self.on_pop_leave_timer(),
            crate::pop::T_LINK => self.on_link_tick(),
            crate::buddy::T_BUDDY => self.on_buddy_tick(),
            crate::buddy::T_BWAKE => self.on_buddy_wake(),
            crate::scene::T_SCENE => self.on_scene_timer(),
            crate::scene::T_SCENEANIM => self.on_scene_anim(),
            crate::pop::T_TIP => self.on_tip_timer(),
            T_PANEL_TIP => self.on_panel_tip_timer(),
            crate::pop::T_LINKMSG => self.on_linkmsg_timer(),
            T_SEC => {
                if self.status_card_visible(30) {
                    self.traffic.sample();
                }
                // Sampling alone must not redraw the notch or update an inactive panel.
                if !self.needs_second_ui_tick() { return; }
                if self.expanded && self.page == Page::Stats {
                    self.refresh_status();
                }
                if self.cfg.show_seconds && self.cfg.clock_style==0 && self.bar_visible(){self.render_bar();}
                if self.timer_running() && self.timer_remaining_ms() <= 0 {
                    self.timer_done();
                } else if self.timer_running() && !self.clock.active() {
                    self.sync_media_time_width();
                }
                if self.expanded && self.page == Page::Media
                    && !matches!(self.drag, Some(Drag::MediaVolume { player: false, .. }))
                {
                    self.read_media_volume();
                }
                if !self.hidden {
                    self.render();
                }
            }
            T_MIN => {
                self.arm_minute_timer();
                self.updates.tick(self.hwnd, &self.cfg);
                self.smart_tick();
                self.check_tasks();
                if self.bar_visible() {
                    self.refresh_bar_data();
                    self.render_bar();
                }
                // a meeting entering or leaving the window changes the glance width
                let gx = self.glance_extra_w();
                if (gx - self.glance_last).abs() > 0.5 || self.cfg.use_date_pattern {
                    self.glance_last = gx;
                    if !self.expanded && !self.hidden {
                        self.retarget();
                    }
                }
                if !self.expanded && (self.call_since.is_some() || (!self.has_media() && !self.timer_running())) {
                    self.render();
                }
            }
            T_LEAVE => {
                self.cancel_auto_close();
                if self.can_auto_close() && !self.cursor_inside() {
                    self.set_expanded(false);
                }
            }
            T_HOVER => {
                self.kill_timer(T_HOVER);
                if !self.expanded && !matches!(self.hot, Some(Act::AutoHide | Act::Notes)) && self.cursor_inside() {
                    if self.launcher_open() {
                        self.close_launcher();
                    }
                    self.set_expanded(true);
                }
            }
            T_PASTE => {
                self.kill_timer(T_PASTE);
                sys::send_ctrl_v();
            }
            T_LAUNCH_HOTKEY => {
                self.kill_timer(T_LAUNCH_HOTKEY);
                if let Some(hotkey) = self.pending_hotkey.take() {
                    if !hotkey.send() {
                        self.pill_alert("快捷键未发送", 6);
                    }
                }
            }
            _ => {}
        }
    }

    fn cursor_inside(&self) -> bool {
        unsafe {
            let mut p = POINT::default();
            let mut r = RECT::default();
            GetCursorPos(&mut p).is_ok()
                && GetWindowRect(self.hwnd, &mut r).is_ok()
                && p.x >= r.left
                && p.x < r.right
                && p.y >= r.top
                && p.y < r.bottom
        }
    }

    fn cancel_auto_close(&mut self) {
        self.tray_opened_at = None;
        self.kill_timer(T_LEAVE);
    }

    fn can_auto_close(&self) -> bool {
        self.expanded && self.cfg.auto_close && !self.pinned && self.entering.is_none() && self.clock.editing.is_none()
            && self.drag.is_none() && self.clip_press.is_none() && self.shelf_press.is_none() && self.shelf_box.is_none()
            && !self.modal_open && self.preview_hold.is_none() && self.preview.is_none()
            && !self.picture_copy_pending()
            && !self.shelf_out && !self.shelf_hover && !self.apps_drop_hover
    }

    // ------------------------------------------------------ expand/collapse --

    pub fn set_expanded(&mut self, on: bool) {
        if self.capturing() || self.expanded == on {
            return;
        }
        if !on {self.clock.editing=None;}
        self.expanded = on;
        if !on { self.pending_media_tab = None; }
        self.cancel_panel_tip();
        if on && !self.page.visible(self.cfg.hidden_tabs) {
            self.page = self.first_visible_page();
            self.prev_page = self.page;
        }
        self.cancel_auto_close();
        self.kill_timer(T_HOVER);
        if on {
            if self.page == Page::Usage {self.update_usage();}
            if self.page == Page::Controls {
                self.refresh_controls();
            } else if self.page == Page::Media {
                self.read_media_volume();
            } else if self.page == Page::Stats {
                self.stat_mem = sys::memory_usage();
                self.refresh_disks();
            } else if self.page == Page::Shelf {
                self.load_shelf_icons();
            }
        } else {
            self.close_preview();
            self.dismiss_player_picker(false);
            self.controls.output_open = false;
            self.status_options = false;
            self.page_t = 1.0;
            self.finish_entry(false, false);
            self.cancel_pointer_drag();
            self.release_panel_focus(true);
            self.hot = None;
            self.hover.clear();
        }
        if on {
            self.snap_tab();
        }
        self.retarget();
        self.sync_timers();
    }

    fn reveal_for_shortcut(&mut self) {
        if self.launcher_open() {
            self.close_launcher();
        }
        self.tucked = false;
        if self.fs_peekable || self.cfg.auto_hide || self.smart_hit {
            self.peek = true;
            self.set_timer(T_PEEK, 450);
        }
        self.on_foreground();
    }

    pub(crate) fn open_shortcut_tab(&mut self, page: Page) {
        if self.modal_open { return; }
        self.pinned = true;
        self.reveal_for_shortcut();
        self.set_expanded(true);
        self.do_act(Act::Tab(page), 0.0);
        self.render();
    }

    /// Launch a pinned app's `hotkey:` target once the card has handed the
    /// foreground back (same delay as the Apps tab's shortcut tile).
    pub(crate) fn launch_app_hotkey(&mut self, hotkey: Hotkey) {
        self.pending_hotkey = Some(hotkey);
        self.set_timer(T_LAUNCH_HOTKEY, 120);
    }

    /// Open the notch straight into the to-do box. Enter saves, Esc
    /// cancels, and the notch closes again if the hotkey was what opened it.
    pub fn quick_capture(&mut self) {
        if self.modal_open { return; }
        if self.launcher_open() {
            self.close_launcher();
        }
        let was_open = self.expanded;
        if !was_open || self.hidden { self.reveal_for_shortcut(); }
        self.set_expanded(true);
        self.select_page(Page::Todo);
        self.begin_todo(None,false);
        self.capture_open = !was_open && self.entering.is_some();
        self.render();
    }

    /// Tray: hide while a full-screen app is in front (on by default).
    pub fn toggle_fs_hide(&mut self) {
        self.cfg.fs_hide = !self.cfg.fs_hide;
        crate::store::save_config(&self.cfg);
        self.on_foreground();
    }

    /// Hide the notch until the pointer touches the top edge.
    pub fn toggle_auto_hide(&mut self) {
        self.cfg.auto_hide = !self.cfg.auto_hide;
        self.kill_timer(T_HOVER);
        self.cancel_panel_tip();
        crate::store::save_config(&self.cfg);
        self.on_foreground();
        self.render();
    }

    /// Tray: close the open panel automatically (on by default) or keep it until closed.
    pub fn toggle_auto_close(&mut self) {
        self.cfg.auto_close = !self.cfg.auto_close;
        crate::store::save_config(&self.cfg);
    }

    /// Move the notch and bar to another display (0 = primary, 1.. = index in
    /// `sys::monitor_list()`). The stable device id is saved alongside the
    /// legacy index so unplugging and reordering displays does not move it.
    pub fn set_monitor(&mut self, idx: u8) {
        let list = sys::monitor_list();
        let target = if idx == 0 {
            list.iter().find(|m| m.primary).or_else(|| list.first()).cloned()
        } else {
            list.get(idx as usize - 1).cloned()
        };
        self.cfg.monitor = idx;
        if let Some(m) = &target {
            self.cfg.monitor_id = m.id.clone();
        }
        store::save_config(&self.cfg);
        let scale = target.map_or(1.0, |m| m.scale);
        self.on_display_change(scale);
    }

    pub fn toggle_tucked(&mut self) {
        if self.launcher_open() {
            self.close_launcher();
        }
        self.tucked = !self.tucked;
        if self.tucked {
            self.pinned = false;
            self.set_expanded(false);
        }
        self.on_foreground();
    }

    /// Turn the "reserve screen space" strip on or off and remember the choice.
    pub fn toggle_top_bar(&mut self) {
        self.cfg.top_bar = !self.cfg.top_bar;
        if !self.cfg.top_bar {self.cfg.lyrics_enabled=false;}
        self.sync_lyrics();
        store::save_config(&self.cfg);
        self.sync_bar();
        self.sync_timers();
        self.update_reserve();
        if !self.expanded {
            let (w, h) = self.target_size();
            self.sw = Spring::new(w);
            self.sh = Spring::new(h);
        }
        self.render();
    }

    /// Start or stop the 3 s CPU/RAM sampling to match the setting.
    pub fn sync_stats(&mut self) {
        if self.cfg.stats || self.glance_kind() == 3 {
            self.cpu_prev = sys::cpu_times();
            self.set_timer(T_STATS, 3000);
        } else {
            self.kill_timer(T_STATS);
            self.stats = None;
        }
    }

    /// Tray: show 13:05 instead of 1:05 PM (on the bar, the pill and the clock pop-up).
    pub fn toggle_clock24(&mut self) {
        self.cfg.clock_24h = !self.cfg.clock_24h;
        store::save_config(&self.cfg);
        self.render_bar();
        self.render();
    }

    pub fn set_clock_style(&mut self, n: u8) {
        self.cfg.clock_style = n.min(3);
        self.sync_timers();
        store::save_config(&self.cfg);
        self.render_bar();
    }

    pub(crate) fn refresh_clock(&mut self) {
        store::save_config(&self.cfg);
        self.sync_timers();
        self.retarget();
        self.render_bar();
        self.render();
    }

    pub(crate) fn date_width(&self) -> f32 {
        if !self.cfg.use_date_pattern {return COL_DATE_W;}
        let date = crate::datetime::date(&self.cfg,false);
        (self.gfx.text_width(&date,&self.gfx.fonts.small)+6.).clamp(50.,246.)
    }

    /// (Re)arm the repeating water reminder to match the setting.
    pub fn sync_water(&mut self) {
        if self.cfg.water_min > 0 {
            self.set_timer(T_WATER, self.cfg.water_min as u32 * 60_000);
        } else {
            self.kill_timer(T_WATER);
        }
    }

    /// (Re)arm the repeating look-away reminder (the 20-20-20 rule) to match the setting.
    pub fn sync_eyes(&mut self) {
        if self.cfg.eye_min > 0 {
            self.set_timer(T_EYES, self.cfg.eye_min as u32 * 60_000);
        } else {
            self.kill_timer(T_EYES);
        }
    }

    pub fn set_eye_min(&mut self, mins: u16) {
        self.cfg.eye_min = mins;
        store::save_config(&self.cfg);
        self.sync_eyes();
    }

    /// Submit a typed notice; priority and suspension are handled centrally.
    fn pill_alert(&mut self, msg: &str, secs: u64) {
        self.push_notice(self.message_notice(msg,secs));
    }

    /// Show or hide the call pill when the microphone starts or stops being used.
    pub fn update_call(&mut self) {
        if !self.watches_recording() && !self.cfg.notices.pinned.mic_muted {
            self.apply_microphone_usage(false, Instant::now());
            return;
        }
        let in_use = self.watches_recording() && sys::mic_in_use();
        let previous = self.mic_muted;
        self.mic_muted = sys::mic_muted();
        self.apply_microphone_usage(in_use, Instant::now());
        if previous != self.mic_muted {
            self.retarget();
        }
    }

    /// Re-read the calendar link about hourly and announce a meeting that starts within 5 minutes.
    fn meeting_hint(&mut self) {
        self.cal_age = self.cal_age.saturating_add(1);
        if self.cal_age >= 60 {
            self.cal_age = 0;
            crate::cal::refresh(&self.cfg.calendar_url);
        }
        let (now, _) = crate::cal::now();
        let Some(e) = crate::cal::soon(&crate::cal::EVENTS.lock().unwrap(), now).cloned() else { return };
        let mins = (e.start - now + 59).div_euclid(60);
        // stage 1: five minutes out; stage 2: the last minute
        let stage = if mins <= 1 { 2 } else { 1 };
        if self.cal_seen == Some((e.start, stage)) {
            return;
        }
        self.cal_seen = Some((e.start, stage));
        let short: String = if e.title.chars().count() > 24 { e.title.chars().take(23).chain(std::iter::once('\u{2026}')).collect() } else { e.title.clone() };
        self.buddy_say(&format!("{}{}", e.title, if mins > 0 { format!("将在 {mins} 分钟后开始") } else { "即将开始".to_string() }), 7000);
        // A held reminder expires shortly after the meeting starts.
        let mut notice=crate::notice::Notice::new(crate::notice::Key::Meeting(e.start),short,'\u{E787}',crate::notice::Priority::Reminder,Instant::now());
        notice.detail="会议提醒".into();
        notice.meeting=Some(e.start);
        notice.expires=Instant::now()+std::time::Duration::from_secs((e.start-now+60).clamp(1,900)as u64);
        notice.action=e.link.map(AlertAct::Open);
        self.push_notice(notice);
        self.chime();
    }

    /// The Windows notification sound (follows the user's sound scheme and volume).
    fn chime(&self) {
        if self.cfg.smart_sound {
            unsafe {
                let _ = MessageBeep(MB_ICONASTERISK);
            }
        }
    }

    pub fn toggle_smart_sound(&mut self) {
        self.cfg.smart_sound = !self.cfg.smart_sound;
        store::save_config(&self.cfg);
        self.chime();
    }

    pub fn toggle_smart(&mut self) {
        self.cfg.smart = !self.cfg.smart;
        self.update_call();
        store::save_config(&self.cfg);
    }

    /// Once a minute: warn on low battery, and nudge a break after 90 minutes of steady use.
    fn smart_tick(&mut self) {
        self.update_call();
        if !self.cfg.smart {
            return;
        }
        if let Some(b) = sys::battery_info() {
            if b.plugged || b.charging || b.percent > 20 {
                self.batt_warned = false;
                self.notices.cancel(&crate::notice::Key::Battery);
                self.refresh_notices();
                self.retarget();
            } else if b.percent <= 15 && !self.batt_warned {
                self.batt_warned = true;
                self.buddy_say("电量低，请连接充电器", 6000);
                self.pill_alert("Battery low", 60);
                self.chime();
            }
        }
        if !self.cfg.calendar_url.is_empty() {
            self.meeting_hint();
        }
        // a 5 minute gap in typing or mouse use counts as a break
        self.active_min = if sys::idle_secs() < 300 { self.active_min + 1 } else { 0 };
        if self.active_min >= 90 {
            self.active_min = 0;
            self.buddy_say("已经连续使用 90 分钟了，起来活动一下吧！", 7000);
            self.pill_alert("Take a break", 60);
            self.chime();
        }
    }

    fn eye_reminder(&mut self) {
        self.buddy_say("远眺 20 秒，让眼睛休息一下", 7000);
        self.pill_alert("Look away",5);
    }

    pub fn set_water_min(&mut self, mins: u16) {
        self.cfg.water_min = mins;
        store::save_config(&self.cfg);
        self.sync_water();
    }

    fn water_reminder(&mut self) {
        self.buddy_say("该喝点水了！", 6000);
        self.pill_alert("Drink water",4);
    }

    pub fn toggle_stats(&mut self) {
        self.cfg.stats = !self.cfg.stats;
        store::save_config(&self.cfg);
        self.sync_stats();
        self.render_bar();
    }

    fn on_stats_tick(&mut self) {
        // sampled for the bar read-out and/or the idle glance, never otherwise
        let on_bar = self.cfg.stats && self.bar_visible();
        let on_pill = self.glance_kind() == 3 && !self.hidden;
        if !on_bar && !on_pill {
            return;
        }
        let (idle, total) = sys::cpu_times();
        let (di, dt) = (idle.wrapping_sub(self.cpu_prev.0), total.wrapping_sub(self.cpu_prev.1));
        self.cpu_prev = (idle, total);
        let cpu = if dt == 0 { 0 } else { (100 - (di.min(dt) * 100 / dt)) as u32 };
        let now = Some((cpu, sys::memory_usage().map_or(0, |m| m.percent)));
        if now != self.stats {
            let first = self.stats.is_none();
            self.stats = now;
            if on_bar {
                self.render_bar();
            }
            if on_pill && !self.expanded {
                // the slot only changes width when the first sample arrives
                if first {
                    self.retarget();
                }
                self.render();
            }
        }
    }

    pub fn toggle_reserve(&mut self) {
        self.cfg.reserve_space = !self.cfg.reserve_space;
        store::save_config(&self.cfg);
        self.update_reserve();
    }

    pub fn update_reserve(&self) {
        let on = (self.cfg.reserve_space || self.cfg.top_bar) && !self.fs_hidden;
        let strip = if self.cfg.top_bar { crate::bar::BAR_H } else { COL_H + 4.0 };
        let h = if on { (strip * self.scale).round() as i32 } else { 0 };
        sys::reserve_top(self.hwnd, &self.mon, h);
    }

    /// Switch to the tab configured for mouse-click activation, when visible.
    /// 0 or a hidden tab keeps the previous (last used) tab.
    pub fn apply_activate_page(&mut self) {
        let Some(page) = Page::from_code(self.cfg.activate_page) else { return };
        // Favorites are launch shortcuts. Only a playing or paused track may
        // override the last tab, even if a stopped session still has metadata.
        if page == Page::Media && !(self.mstate.has_track() && (self.mstate.playing || self.mstate.paused)) {
            return;
        }
        if page.visible(self.cfg.hidden_tabs) && self.page != page {
            self.select_page(page);
        }
    }

    pub(crate) fn toggle_panel(&mut self, pin_on_open: bool) {
        if self.launcher_open() {
            self.close_launcher();
        }
        if self.expanded {
            self.pinned = false;
            self.set_expanded(false);
        } else {
            self.pinned = pin_on_open;
            self.reveal_for_shortcut();
            self.set_expanded(true);
            if !pin_on_open {
                // Tray left-click opens the panel: apply the configured tab.
                self.apply_activate_page();
            }
            if !pin_on_open && self.can_auto_close() {
                // From the notification area the pointer starts outside the panel.
                // No WM_MOUSELEAVE arrives unless the user actually enters it.
                self.tray_opened_at = Some(Instant::now());
                self.set_timer(T_LEAVE, 2000);
            }
        }
    }

    // --------------------------------------------------------------- input --

    fn hit_at(&self, x: f32, y: f32) -> Option<Act> {
        self.hits.iter().rev().find_map(|h| {
            let r = match h.act {
                Act::Seek => {
                    Rect::new(h.r.x - 8.0, h.r.y, h.r.w + 16.0, h.r.h)
                }
                _ => h.r,
            };
            r.contains(x, y).then_some(h.act)
        })
    }

    fn rect_of(&self, act: Act) -> Option<Rect> {
        self.hits.iter().rev().find(|h| h.act == act).map(|h| h.r)
    }

    pub fn on_mouse_move(&mut self, px: i32, py: i32) {
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        self.cursor_x = x;
        self.cursor_y = y;
        self.cancel_auto_close();
        if !self.tracking {
            unsafe {
                let mut t = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut t).is_ok() {
                    self.tracking = true;
                    if !self.expanded {
                        self.jiggle = 1.0;
                        self.retarget();
                    }
                }
            }
        }
        if !self.expanded {
            let hot = self.hit_at(x, y).filter(|a| matches!(a, Act::AutoHide | Act::Notes));
            if self.hot != hot {
                self.hot = hot;
                if hot.is_some() {
                    self.set_timer(T_PANEL_TIP, 400);
                } else {
                    self.cancel_panel_tip();
                }
                self.render();
            }
            if hot.is_some() {
                self.kill_timer(T_HOVER);
            } else if self.cfg.hover_expand {
                self.set_timer(T_HOVER, 120);
            }
            return;
        }
        if self.shelf_box.is_some() {
            self.update_shelf_box(x, y);
            self.render();
            return;
        }
        if self.move_clip_press(x,y) { return; }
        if let Some(press) = self.shelf_press {
            if (x - press.x).hypot(y - press.y) > 6.0 {
                if self.shelf_folders.is_empty() && self.shelf_selection.len()==1
                    && (0.0..=EXP_W).contains(&x) && (0.0..=TALL_EXP_H).contains(&y) {
                    self.shelf_press=None;
                    self.drag=Some(Drag::Reorder {source:Act::ShelfItem(press.index),x:press.x,y:press.y,moved:true});
                    self.set_timer(T_CONTROL_SORT, 320);
                    self.apply_drag(x,y);
                    self.render();
                    return;
                }
                self.shelf_press = None;
                unsafe { let _ = ReleaseCapture(); }
                self.shelf_drag_out(press.index);
                return;
            }
        }
        if let Some(Drag::Reorder {source: Act::ShelfItem(i),..})=self.drag {
            if x < 0. || x > EXP_W || y < 0. || y > TALL_EXP_H {
                self.cancel_pointer_drag();
                self.shelf_drag_out(i);
                return;
            }
        }
        if self.drag.is_some() {
            self.apply_drag(x, y);
            self.render();
            return;
        }
        let hot = self.hit_at(x, y);
        if hot != self.hot {
            self.cancel_panel_tip();
            self.hot = hot;
            if self.panel_tip_text().is_some() && !self.modal_open {
                self.set_timer(T_PANEL_TIP, 450);
            }
            // the hover fade runs on the frame clock
            if self.anim_ms != 16 {
                self.retarget();
            }
        }
    }

    pub fn on_mouse_leave(&mut self) {
        self.tracking = false;
        self.kill_timer(T_HOVER);
        self.cancel_panel_tip();
        if self.hot.take().is_some() {
            if self.expanded && self.anim_ms != 16 {
                self.retarget();
            } else if !self.expanded {
                self.render();
            }
        }
        if self.can_auto_close() {
            self.set_timer(T_LEAVE, 450);
        }
    }

    fn cancel_panel_tip(&mut self) {
        self.kill_timer(T_PANEL_TIP);
        if self.pop.as_ref().is_some_and(|p| p.panel_tip) {
            self.close_pop();
        }
    }

    fn on_panel_tip_timer(&mut self) {
        self.kill_timer(T_PANEL_TIP);
        if self.hidden || self.mouse_down || self.modal_open || self.preview.is_some() {
            return;
        }
        let Some(label) = self.panel_tip_text() else { return };
        let Some(act) = self.hot else { return };
        let Some(hit) = self.rect_of(act) else { return };
        let mut cursor = POINT::default();
        let mut bounds = RECT::default();
        let found = unsafe { GetCursorPos(&mut cursor).is_ok() && GetWindowRect(self.hwnd, &mut bounds).is_ok() };
        if found && hit.contains(
            (cursor.x - bounds.left) as f32 / self.scale,
            (cursor.y - bounds.top) as f32 / self.scale,
        ) {
            let anchor = panel_tip_anchor(hit, bounds, self.scale, cursor.x);
            if let Act::ClipItem(i) = act {
                let key = self.clip_view().get(i).map(|it|it.0);
                let paths = key.and_then(file_paths);
                let detail = paths.map(|paths| paths.into_iter().take(5).collect::<Vec<_>>().join("\n"));
                self.show_panel_tip(detail.as_deref().unwrap_or(label), anchor.x, anchor.y);
            } else if let Act::ShelfItem(i) = act {
                if let Some(p) = self.shelf_entries().get(i) {
                    let text = crate::extras::file_info(p);
                    self.show_panel_tip(&text, anchor.x, anchor.y);
                }
            } else {
                let detail = match act {
                    Act::OpenCover(_) | Act::OpenSource(_) => Some(format!("打开{}", self.mstate.app)),
                    Act::Player(slot) => self.players.order.get(slot).and_then(|&i| self.apps.get(i)).map(|e| e.name.clone()),
                    Act::PlayerPick(i) => self.apps.get(i).map(|e| e.name.clone()),
                    _ => self.control_tip(act),
                };
                let text = detail.as_deref().unwrap_or(label);
                if let Some(key) = self.panel_tip_shortcut(act) {
                    self.show_panel_tip(&format!("{text}  ·  {key}"), anchor.x, anchor.y);
                } else {
                    self.show_panel_tip(text, anchor.x, anchor.y);
                }
            }
        }
    }

    fn panel_tip_shortcut(&self, act: Act) -> Option<String> {
        match act {
            Act::ControlCard(ControlCard::Topmost) => None,
            _ => self.control_shortcut(act),
        }
    }

    fn panel_tip_text(&self) -> Option<&'static str> {
        match self.hot {
            Some(Act::ShelfItem(_)) => Some("文件信息"),
            Some(Act::ControlCard(_)) if self.control_options => None,
            Some(Act::ControlCard(ControlCard::Topmost)) => Some("切换打开 Nock 前工作窗口的置顶状态，再次点击取消"),
            Some(act @ Act::ControlCard(ControlCard::Desktop)) if self.control_shortcut(act).is_some() => Some("整理桌面图标"),
            // The desktop action calls MinimizeAll, not the Win+D toggle.
            Some(Act::ControlCard(ControlCard::ShowDesktop)) => Some("Win+M"),
            Some(Act::ControlCard(ControlCard::Settings)) => Some("Win+I"),
            Some(Act::ControlCard(ControlCard::Microphone)) => Some("选择默认录音设备，保留通话设备设置"),
            Some(Act::MicrophoneMute) => Some("切换默认输入与默认通话输入的静音状态"),
            Some(Act::OutputPick(_)) => Some("选择音频设备"),
            Some(Act::ControlCard(ControlCard::AudioOutput)) => Some("在当前面板选择耳机或扬声器，不改变通话设备"),
            Some(Act::ControlCard(ControlCard::Recycle)) => Some("点击清空回收站，需确认"),
            Some(Act::RecycleOpen) => Some("打开回收站"),
            Some(Act::ShelfPin(i)) => self.shelf.get(i).map(|path| {
                if self.shelf_pins.contains(path) { "取消固定" } else { "固定到顶部" }
            }),
            Some(Act::ClipPin(i)) => self.clip_view().get(i).map(|(_, pinned)| {
                if *pinned { "取消固定" } else { "固定到顶部" }
            }),
            Some(Act::ShelfDel(_)) => Some("从暂存区移除"),
            Some(Act::TodoFocus(_)) => Some("为这条待办开始 25 分钟专注，完成后仍需手动勾选"),
            Some(Act::PicturePreview(_))=>Some("点击图标或缩略图内置预览 · 右键关闭"),
            Some(Act::Capture(false))=>Some("移动鼠标切换屏幕 · 单击窗口或拖动框选 · Esc 取消"),
            Some(Act::Capture(true))=>Some("截取鼠标所在屏幕并复制到剪贴板"),
            Some(Act::ExtractText)=>Some("框选文字、二维码或 EAN-13 条码，自动识别并复制"),
            Some(Act::ClipItem(_)) => Some("单击粘贴 · 按住拖出"),
            Some(Act::ClipLimit) => Some("设置历史上限及退出后是否保留普通记录"),
            Some(Act::LyricsToggle) if self.cfg.lyrics_enabled => Some("隐藏歌词"),
            Some(Act::LyricsToggle) => Some("显示歌词"),
            Some(Act::LyricsNext) => Some("下一条匹配歌词"),
            Some(Act::ClipSave(_)) => Some("另存为 PNG 图片"),
            Some(Act::ClipLocate(_)) => Some("在资源管理器中选中第一个文件"),
            Some(Act::ClipOpenLink(_)) => Some("用默认浏览器打开链接 · 点击文字仍粘贴"),
            Some(Act::ClipClear) => Some("清空当前筛选结果，保留固定项"),
            Some(Act::ClipDel(_)) => Some("从剪贴板历史移除"),
            Some(Act::ShelfRefresh) => Some("刷新目录 (F5)"),
            Some(Act::ShelfClear) => Some("清空未固定的暂存记录"),
            Some(Act::ShelfSort) => Some("更改排序方式"),
            Some(Act::Launch(_)) => Some("拖动排序 · 右键编辑"),
            Some(Act::Player(_) | Act::PlayerPick(_)) => Some("常用播放器"),
            Some(Act::PlayerManage) => Some("从应用中选择"),
            Some(Act::TodoEdit(_)) => Some("点击编辑或设置提醒 · 拖动排序"),
            Some(Act::AutoHide) if !self.expanded => Some("自动隐藏"),
            Some(Act::Notes) => Some("打开笔记"),
            Some(Act::Options) if self.expanded => Some("选项"),
            Some(act @ Act::Tab(page)) if self.expanded && self.control_shortcut(act).is_some() => Some(crate::ui::tab_label(page)),
            Some(act) if self.expanded && self.page == Page::Media => match act {
                Act::PrevSource => Some("上一个播放源"),
                Act::OpenCover(_) | Act::OpenSource(_) => Some("打开当前播放器"),
                Act::NextSource => Some("下一个播放源"),
                Act::Prev if self.mstate.audiobook.is_some() => Some("上一项"),
                Act::Next if self.mstate.audiobook.is_some() => Some("下一项"),
                Act::Prev => Some("上一首"),
                Act::Next => Some("下一首"),
                Act::JumpBackward => Some("向后跳转"),
                Act::JumpForward => Some("向前跳转"),
                Act::PlayPause if self.mstate.button_playing() => Some("暂停"),
                Act::PlayPause => Some("播放"),
                Act::SeekUnavailable => Some("此播放器暂不支持拖动进度"),
                Act::MediaMute if self.native_media_volume().map(|v| v.muted)
                    .or(self.media_volume.map(|(_, muted)| muted)) == Some(true) => Some("取消静音"),
                Act::MediaMute => Some("静音"),
                Act::MediaVolume if self.native_media_volume().is_some() => Some("音量（可滚轮调节）"),
                Act::MediaVolume => Some("Windows 混音器音量（可滚轮调节）"),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn on_lbutton_down(&mut self, px: i32, py: i32) {
        // The notch and panel are no-activate windows: a click there never
        // takes the foreground from the search card, so dismiss it explicitly.
        if self.launcher_open() {
            self.close_launcher();
        }
        if self.alarm.can_dismiss(){self.dismiss_alarm();return;}
        // WM_INPUT may have stopped the alarm just before the same click reaches the panel.
        if self.alarm.dismiss_click.take().is_some_and(|at| at.elapsed().as_millis()<100) {return;}
        self.cancel_panel_tip();
        self.cancel_auto_close();
        self.mouse_down = true;
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        self.cursor_x = x;
        self.cursor_y = y;
        if self.preview.is_some() {
            if self.switch_panel_preview(self.hit_at(x, y)) { return; }
            self.close_preview();
        }
        if !self.expanded && self.hit_at(x, y) == Some(Act::Notes) {
            self.kill_timer(T_HOVER);
            crate::notes::request(self.hwnd, false);
            return;
        }
        if !self.expanded && self.hit_at(x, y) == Some(Act::AutoHide) {
            self.toggle_auto_hide();
            return;
        }
        if !self.expanded && self.hit_at(x, y) == Some(Act::MicrophoneMute) {
            self.toggle_control_microphone();
            return;
        }
        let mic_mid = (self.sw.x - AUTO_HIDE_SPACE - self.indicators().width() - self.notes_space()) / 2.0;
        if !self.expanded && !self.alerting() && !self.timer_running() && !self.clock.active() && self.call_since.is_some() && x > mic_mid - 58.0 && x < mic_mid - 18.0 {
            self.toggle_control_microphone();
            self.render();
            return;
        }
        if !self.expanded && self.alerting() && self.activate_notice() { return; }
        if !self.expanded {
            self.squish = 1.0;
            self.retarget();
            self.set_expanded(true);
            self.apply_activate_page();
            return;
        }
        if self.page == Page::Shelf {
            self.focus_panel();
        }
        let action = self.hit_at(x, y);
        if self.clock.editing.is_some() && !matches!(action,Some(Act::Agenda(Agenda::Field(_)|Agenda::Confirm|Agenda::Back))) {
            self.clock.editing=None;
            if !self.is_entering(){self.release_panel_focus(false)}
        }
        if self.status_options && !matches!(action, Some(Act::StatusSettings | Act::StatusCard(_) | Act::StatusScroll)) {
            self.status_options = false;
            self.scroll_status_to(self.status_scroll);
        }
        if let Some(act) = action {
            if matches!(act,Act::ClipItem(_) | Act::PicturePreview(_) | Act::ClipOpenLink(_)) {
                self.press_clip(act,x,y);
            } else if matches!(act, Act::Launch(_)) && self.app_grouped() {
                // Grouped overview tiles launch directly; no drag reorder there.
                self.do_act(act, x);
            } else if matches!(act, Act::Launch(_) | Act::TodoEdit(_) | Act::Player(_))
                || matches!(act, Act::AppTagTab(tab) if tab > 0)
            {
                if self.entry_search { self.finish_entry(true,false); }
                self.drag=Some(Drag::Reorder{source:act,x,y,moved:false});
                unsafe { SetCapture(self.hwnd); }
            } else if let Act::ShelfItem(i) = act {
                let (ctrl, shift) = shelf_modifiers();
                self.select_shelf_item(i, ctrl, shift);
                if self.shelf_selection.contains(&i) {
                    self.shelf_press = Some(ShelfPress {
                        index: i, x, y, plain: !ctrl && !shift,
                    });
                    unsafe { SetCapture(self.hwnd); }
                }
            } else {
                self.do_act(act, x);
            }
        } else if self.preview.is_none() && self.can_focus_shelf() && !self.shelf_hover && self.shelf_visible_count() != 0
            && crate::ui::SHELF_GRID.contains(x, y)
        {
            self.begin_shelf_box(x, y, shelf_modifiers().0);
        }
        if self.anim_ms == 0 {
            self.render();
        }
    }

    pub fn on_lbutton_double_click(&mut self, px: i32, py: i32) {
        if self.preview.is_some() { return; }
        if self.launcher_open() {
            self.close_launcher();
        }
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        // The first click may have moved a different item under the pointer.
        if matches!(self.hit_at(x, y), Some(Act::ClipPin(_) | Act::ClipDel(_) | Act::ClipLocate(_) | Act::ClipSave(_) | Act::ShelfPin(_) | Act::ShelfDel(_))) {
            return;
        }
        if self.can_focus_shelf() && self.cfg.shelf_double_click && shelf_modifiers() == (false, false) {
            if let Some(Act::ShelfItem(i)) = self.hit_at(x, y) {
                if self.shelf_selection.as_slice() == [i] {
                    self.shelf_open([i]);
                    return;
                }
            }
        }
        self.on_lbutton_down(px, py);
    }

    pub fn on_capture_lost(&mut self) {
        let slider = self.drag.is_some();
        self.kill_timer(T_CONTROL_SORT);
        let restore_focus = std::mem::take(&mut self.drag_temporary_focus);
        if matches!(self.drag, Some(Drag::MediaVolume { player: true, .. })) {
            self.native_volume = self.player_volume.volume();
        }
        self.mouse_down = false;
        self.drag = None;
        self.controls.sort = None;
        self.todo_sort = None;
        self.seek_frac = None;
        self.clip_press = None;
        self.shelf_press = None;
        let box_cancelled = if let Some(selection_box) = self.shelf_box.take() {
            self.shelf_selection = selection_box.previous_selection;
            true
        } else {
            false
        };
        if restore_focus {
            self.release_panel_focus(true);
        }
        if slider || box_cancelled {
            self.render();
        }
    }

    fn cancel_pointer_drag(&mut self) {
        let captured = self.drag.is_some() || self.clip_press.is_some() || self.shelf_press.is_some() || self.shelf_box.is_some();
        self.on_capture_lost();
        if captured && unsafe { GetCapture() == self.hwnd } {
            unsafe { let _ = ReleaseCapture(); }
        }
    }

    pub fn on_lbutton_up(&mut self, px: i32, py: i32) {
        self.mouse_down = false;
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        if self.shelf_box.is_some() {
            self.update_shelf_box(x, y);
            self.shelf_box = None;
            self.shelf_anchor = self.shelf_selection.first().copied();
            unsafe { let _ = ReleaseCapture(); }
            self.render();
            return;
        }
        if self.release_clip_press(x,y) {return;}
        if let Some(press) = self.shelf_press.take() {
            unsafe { let _ = ReleaseCapture(); }
            if press.plain && self.hit_at(x, y) == Some(Act::ShelfItem(press.index)) {
                if self.cfg.shelf_double_click {
                    self.shelf_selection = vec![press.index];
                    self.shelf_anchor = Some(press.index);
                    self.render();
                } else {
                    self.shelf_open([press.index]);
                }
            }
            return;
        }
        self.apply_drag(x, y);
        // Compute the tag insertion slot before `drag` is taken out.
        let tag_drop = match self.drag {
            Some(Drag::Reorder { source: Act::AppTagTab(_), moved: true, .. }) => {
                Some(crate::ui::app_tag_drop_index(self, x))
            }
            _ => None,
        };
        let Some(d) = self.drag.take() else { return };
        let restore_focus = std::mem::take(&mut self.drag_temporary_focus);
        match d {
            Drag::Seek { track_gen, .. } => {
                if let Some(fraction) = self.seek_frac.take() {
                    if let Some(pos) = self.mstate.seek_position(fraction).filter(|_| self.mstate.track_gen == track_gen) {
                        let _ = self.media.tx.send(Cmd::Seek { fraction, track_gen });
                        self.mstate.pos_ticks = pos;
                        self.mstate.pos_stamp = sys::filetime_now();
                    }
                }
            }
            Drag::Reorder{source,moved,..} => {
                self.kill_timer(T_CONTROL_SORT);
                let target=if matches!(source, Act::TodoEdit(_)) && moved {
                    self.todo_sort.take().and_then(|sort| sort.target.map(Act::TodoEdit))
                } else if let Some(slot) = tag_drop {
                    Some(Act::AppTagTab(slot + 1))
                } else { self.hit_at(x,y) };
                unsafe { let _=ReleaseCapture(); }
                if moved {self.reorder(source,target);}
                else if target==Some(source) {self.do_act(source,x);}
                self.render();
                return;
            }
            Drag::ControlSort(_) => {
                self.kill_timer(T_CONTROL_SORT);
                if let Some(sort) = self.controls.sort.take() {
                    if sort.target.is_some() && sort.order != self.cfg.control_order {
                        self.cfg.control_order = sort.order;
                        store::save_config(&self.cfg);
                    }
                }
            }
            Drag::MediaVolume { .. } | Drag::Scroll { .. } => {}
        }
        unsafe { let _ = ReleaseCapture(); }
        if restore_focus {
            self.release_panel_focus(true);
        }
        self.render();
    }

    fn apply_drag(&mut self, x: f32, y: f32) {
        match self.drag {
            Some(Drag::Seek { rect, .. }) => {
                self.seek_frac = Some(((x - rect.x) / rect.w).clamp(0.0, 1.0));
            }
            Some(Drag::MediaVolume { rect, player }) => {
                let fraction = ((x - rect.x) / rect.w).clamp(0.0, 1.0);
                self.set_media_volume(player, fraction);
            }
            Some(Drag::Scroll { track, thumb_height, grab, pane }) => {
                let fraction = ((y - track.y - grab) / (track.h - thumb_height)).clamp(0.0, 1.0);
                let max = match pane {
                    ScrollPane::Clips => self.clip_max(),
                    ScrollPane::Todos => self.todo_max(),
                    ScrollPane::Apps => self.max_app_grid_row(),
                    ScrollPane::AppPicker => self.max_app_picker_row(),
                    ScrollPane::Shelf => self.max_shelf_row(),
                    ScrollPane::Status => crate::ui::status_max_scroll(self),
                };
                let row = (fraction * max as f32).round() as usize;
                match pane {
                    ScrollPane::Clips => { self.clip_scroll=row; true },
                    ScrollPane::Todos => { self.todo_row=row; true },
                    ScrollPane::Apps if self.app_grouped() => {
                        let max_scroll = crate::ui::app_all_scroll_max(self);
                        let next = fraction * max_scroll;
                        if (next - self.app_all_scroll).abs() < 0.01 { false } else { self.app_all_scroll = next; true }
                    }
                    ScrollPane::Apps => self.scroll_apps_to(row),
                    ScrollPane::AppPicker => self.scroll_app_picker_to(row),
                    ScrollPane::Shelf => self.scroll_shelf_to(row),
                    ScrollPane::Status => self.scroll_status_to(row),
                };
            }
            Some(Drag::Reorder{source,x:sx,y:sy,moved}) => {
                if !moved && (x-sx).hypot(y-sy)>6.0 {
                    self.drag=Some(Drag::Reorder{source,x:sx,y:sy,moved:true});
                    if let Act::TodoEdit(i) = source { self.begin_todo_sort(i); }
                    self.set_timer(T_CONTROL_SORT,320);
                }
                self.hot=self.hit_at(x,y);
                if let Act::TodoEdit(_) = source { self.preview_todo_sort(x,y); }
            }
            Some(Drag::ControlSort(card)) => self.preview_control_sort(card, x, y),
            None => {}
        }
    }

    fn start_drag(&mut self, d: Drag, x: f32) {
        self.drag_temporary_focus = !self.is_entering()
            && self.page != Page::Shelf && self.panel_prev_fg.is_none();
        if !self.is_entering() {
            self.focus_panel();
        }
        self.drag = Some(d);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.apply_drag(x, self.cursor_y);
    }

    pub fn on_wheel(&mut self, delta: i32, px: i32, py: i32) {
        if delta == 0 {
            return;
        }
        if self.launcher_open() {
            self.close_launcher();
        }
        let (x, y) = (px as f32 / self.scale, py as f32 / self.scale);
        if !self.expanded {
            if delta < 0 {
                // scrolling down opens the panel, as always
                self.set_expanded(true);
            } else if delta > 0 && self.cfg.idle_cycle && self.idle_pill() {
                // scrolling up cycles the idle extra
                self.cycle_next();
            }
            return;
        }
        if self.preview.is_some() { return; }
        if self.drag.is_none() && self.hit_at(x, y) == Some(Act::MediaVolume) {
            let native = self.native_media_volume();
            let level = native.map(player_volume::Volume::fraction).or_else(|| {
                self.media_audio.as_ref()?.state().map(|(level, _)| level)
            });
            if let Some(level) = level {
                let next = wheel_volume(level, delta);
                if next != level {
                    self.set_media_volume(native.is_some(), next);
                    self.render();
                }
            }
        } else if y < crate::ui::CONTENT_Y && !matches!(self.drag, Some(Drag::ControlSort(_))) {
            // over the tab row: switch pages
            let pages: Vec<_> = self.visible_pages().collect();
            if let Some(i) = pages.iter().position(|p| *p == self.page) {
                let n = (i as i32 + if delta < 0 { 1 } else { -1 }).clamp(0, pages.len() as i32 - 1);
                self.select_page(pages[n as usize]);
            } else {
                self.select_page(self.first_visible_page());
            }
        } else if self.page == Page::Usage {
            let u=&mut self.usage;
            u.scroll=if delta<0{(u.scroll+1).min(u.rows.len().saturating_sub(5))}else{u.scroll.saturating_sub(1)};
            self.render();
        } else if self.page == Page::Todo {
            if let Some(Act::Agenda(Agenda::Field(i)))=self.hit_at(x,y) {
                let n=self.clock.fields[i] as i32+delta.signum();
                self.clock.fields[i]=n.rem_euclid(if i==0{100}else{60}) as u32;
                self.agenda(Agenda::Field(i));return;
            }
            if self.is_entering(){return}
            self.todo_row=if delta<0 {(self.todo_row+1).min(self.todo_max())}else{self.todo_row.saturating_sub(1)};
            self.render();
        } else if self.page == Page::Controls {
            if self.controls.output_open {
                let next = if delta < 0 { self.controls.output_scroll.saturating_add(1) }
                    else { self.controls.output_scroll.saturating_sub(1) };
                self.scroll_outputs(next);
                self.render();
            }
        } else if self.page == Page::Media && self.players.picker.is_some() {
            self.scroll_player_picker(delta);
        } else if self.page == Page::Apps && self.picking {
            let row = if delta < 0 { self.app_scroll.saturating_add(1) } else { self.app_scroll.saturating_sub(1) };
            if delta != 0 && self.scroll_app_picker_to(row) {
                self.render();
            }
        } else if self.page == Page::Apps && self.hotkey_editor.is_none() && !self.apps_drop_hover {
            if crate::ui::app_tag_bar_y(y) {
                if delta != 0 {
                    let max = crate::ui::app_tag_scroll_max(self);
                    let next = (self.app_tag_scroll - delta.signum() as f32 * 40.0).clamp(0.0, max);
                    if next != self.app_tag_scroll {
                        self.app_tag_scroll = next;
                        self.render();
                    }
                }
            } else if self.app_grouped() {
                if delta != 0 {
                    let max = crate::ui::app_all_scroll_max(self);
                    let next = (self.app_all_scroll - delta.signum() as f32 * 46.0).clamp(0.0, max);
                    if next != self.app_all_scroll {
                        self.app_all_scroll = next;
                        self.render();
                    }
                }
            } else if delta != 0 {
                let rows = (delta.unsigned_abs() as usize / 120).max(1);
                let row = if delta < 0 { self.app_grid_row.saturating_add(rows) }
                    else { self.app_grid_row.saturating_sub(rows) };
                if self.scroll_apps_to(row) {
                    self.render();
                }
            }
        } else if self.page == Page::Shelf && delta != 0 && !self.shelf_hover && !self.shelf_out
            && self.shelf_press.is_none() && self.shelf_box.is_none() && self.drag.is_none()
        {
            let rows = (delta.unsigned_abs() as usize / 120).max(1);
            let row = if delta < 0 { self.shelf_row.saturating_add(rows) }
                else { self.shelf_row.saturating_sub(rows) };
            if self.scroll_shelf_to(row) {
                self.render();
            }
        } else if self.page == Page::Stats && delta != 0 && self.drag.is_none() {
            let amount = (delta.unsigned_abs() as usize / 120).max(1) * 44;
            let offset = self.status_scroll_position();
            let position = if delta < 0 { offset.saturating_add(amount) } else { offset.saturating_sub(amount) };
            if self.scroll_status_to(position) { self.render(); }
        } else if self.page == Page::Clipboard {
            if self.clip_press.is_some() {return;}
            let max = self.clip_max();
            if delta < 0 {
                self.clip_scroll = (self.clip_scroll + 1).min(max);
            } else {
                self.clip_scroll = self.clip_scroll.saturating_sub(1);
            }
            self.render();
        }
    }

    fn visible_pages(&self) -> impl Iterator<Item = Page> + '_ {
        let hidden = self.cfg.hidden_tabs;
        self.cfg.tab_order.iter().copied().filter(move |p| p.visible(hidden))
    }

    pub(crate) fn control_cards(&self) -> impl Iterator<Item = ControlCard> + '_ {
        self.controls.sort.as_ref().map_or(self.cfg.control_order.as_slice(), |s| s.order.as_slice()).iter().copied().filter(|card| {
            card.definition().is_some() && (self.control_options || card.visible(self.cfg.hidden_control_cards))
        })
    }

    fn control_card_at(&self, x: f32, y: f32) -> Option<ControlCard> {
        if let Some(sort) = self.controls.sort.as_ref() {
            return sort.slots.iter().find_map(|(card, r)| r.contains(x, y).then_some(*card));
        }
        match self.hit_at(x, y) {
            Some(Act::ControlCard(card) | Act::ControlGrip(card)) => Some(card),
            _ => None,
        }
    }

    pub(crate) fn control_sort_marker(&self) -> Option<(ControlCard, Option<ControlCard>)> {
        let Some(Drag::ControlSort(card)) = self.drag else { return None };
        Some((card, self.controls.sort.as_ref().and_then(|s| s.target)))
    }

    pub(crate) fn can_undo_desktop(&self) -> bool {
        self.desktop_job.is_none() && !self.desktop_undo.is_empty()
            && desktop_layout::Display::at_window(self.hwnd).is_some_and(|display| {
                self.desktop_undo.iter().any(|undo| undo.display.same_except_top(&display))
            })
    }
    pub(crate) fn desktop_busy(&self) -> bool { self.desktop_job.is_some() }

    pub(crate) fn arrange_desktop_icons(&mut self) {
        self.controls.feedback.clear();
        self.run_desktop_layout(false);
    }

    fn run_desktop_layout(&mut self, restore: bool) {
        if self.desktop_job.is_some() { return; }
        let Some(display) = desktop_layout::Display::at_window(self.hwnd) else {
            self.desktop_feedback = "无法识别当前显示器".into();
            return;
        };
        let undo = if restore {
            let Some(undo) = self.desktop_undo.iter().find(|undo| undo.display.same_except_top(&display)) else { return };
            Some(undo.clone())
        } else {
            None
        };
        match desktop_layout::start(self.hwnd, display, undo) {
            Ok(job) => {
                self.desktop_job = Some(job);
                self.desktop_feedback = if restore { "正在撤销整理…" } else { "正在整理当前屏幕…" }.into();
            }
            Err(_) => self.desktop_feedback = "无法启动桌面整理".into(),
        }
    }

    pub(crate) fn on_desktop_layout(&mut self) {
        let Some(job) = self.desktop_job.take() else { return };
        self.desktop_feedback = match job.try_recv() {
            Ok(desktop_layout::Finished::Arranged(count, undo)) => {
                self.desktop_exit = Some(undo.display.clone());
                self.desktop_undo.retain(|saved| !saved.display.same_device(&undo.display));
                self.remember_desktop_layout(undo.clone());
                self.desktop_undo.push(undo);
                if count == 0 { "已切换为手动排列".into() } else { format!("已整理 {count} 个图标") }
            }
            Ok(desktop_layout::Finished::Confirmed(layout)) => {
                self.desktop_exit = Some(layout.display.clone());
                if !self.desktop_layouts.iter().any(|old| old.same_target(&layout)) {
                    self.remember_desktop_layout(layout);
                }
                "当前屏幕图标已在目标位置".into()
            }
            Ok(desktop_layout::Finished::Unchanged) => "当前屏幕图标已在目标位置".into(),
            Ok(desktop_layout::Finished::Restored(layout)) => {
                self.desktop_exit = None;
                self.desktop_undo.retain(|saved| !saved.display.same_device(&layout.display));
                self.remember_desktop_layout(layout);
                "已恢复整理前的位置".into()
            }
            Ok(desktop_layout::Finished::RefreshChecked) => {
                if self.expanded && self.page == Page::Controls { self.render(); }
                return;
            }
            Ok(desktop_layout::Finished::Failed(message)) => message.into(),
            Err(_) => "无法读取桌面整理结果".into(),
        };
        if self.expanded && self.page == Page::Controls { self.render(); }
    }

    fn remember_desktop_layout(&mut self, layout: desktop_layout::Undo) {
        self.desktop_layouts.retain(|saved| saved.view == layout.view && !saved.display.same_device(&layout.display));
        if self.desktop_watch.as_ref().is_none_or(|watch| watch.view() != layout.view) {
            self.desktop_watch = None;
            self.desktop_watch = desktop_layout::RefreshWatch::new(layout.view, self.hwnd);
        }
        self.desktop_layouts.push(layout);
    }

    pub(crate) fn desktop_on_exit(&self) -> Option<desktop_layout::Undo> {
        if self.desktop_busy() || self.fs_hidden || !(self.cfg.top_bar || self.cfg.reserve_space) {
            return None;
        }
        let display = desktop_layout::Display::at_window(self.hwnd)?;
        if self.desktop_exit.as_ref() != Some(&display) { return None; }
        self.desktop_layouts.iter().find(|saved| saved.display == display).cloned()
    }

    pub(crate) fn on_desktop_view_refresh(&self) {
        if self.desktop_watch.is_some() {
            self.set_timer(T_DESKTOP_REFRESH, 220);
        }
    }

    fn first_visible_page(&self) -> Page {
        self.visible_pages().next().unwrap_or(Page::Media)
    }

    pub fn toggle_tab(&mut self, page: Page) {
        let hidden = self.cfg.hidden_tabs ^ (1 << page as u16);
        if hidden == store::WINDOWS_TAB_MASK {
            return;
        }
        self.cfg.hidden_tabs = hidden;
        store::save_config(&self.cfg);
        if !self.page.visible(hidden) {
            self.select_page(self.first_visible_page());
        }
        self.snap_tab();
        self.render();
    }

    pub fn move_tab(&mut self, page: Page, down: bool) {
        let Some(from) = self.cfg.tab_order.iter().position(|&entry| entry == page) else { return };
        let to = if down { from + 1 } else { from.saturating_sub(1) };
        if from == to || to >= self.cfg.tab_order.len() { return; }
        move_entry(&mut self.cfg.tab_order, from, to);
        store::save_config(&self.cfg);
        self.snap_tab();
        self.render();
    }

    pub(crate) fn select_page(&mut self, p: Page) {
        if self.page == p {
            return;
        }
        self.cancel_panel_tip();
        self.dismiss_player_picker(false);
        self.finish_entry(false, false);
        self.clock.editing=None;
        // A tab change is inside the panel. Restoring the previous app here
        // makes the foreground hook hide the panel when auto-hide is enabled.
        self.drag_temporary_focus = false;
        self.cancel_pointer_drag();
        self.status_options = false;
        self.controls.output_open = false;
        if self.control_options {
            self.control_options = false;
        }
        self.close_preview();
        self.prev_page = self.page;
        self.pending_media_tab = None;
        self.page = p;
        self.page_t = if self.expanded { 0.0 } else { 1.0 };
        if p == Page::Usage {self.usage.summary(crate::cal::now().0/86400);}
        if p == Page::Controls {
            self.refresh_controls();
        } else if p == Page::Media {
            self.read_media_volume();
        } else if p == Page::Stats {
            self.stat_mem = sys::memory_usage();
            self.refresh_disks();
        } else if p == Page::Shelf {
            self.load_shelf_icons();
        }
        if p != Page::Apps {
            self.picking = false;
            self.app_filter.clear();
        }
        self.sync_timers();
        if self.page_t < 1.0 {
            self.retarget(); // runs the cross-fade, and renders the first frame
        } else {
            self.render();
        }
    }

    // ------------------------------------------------------------- actions --

    pub(crate) fn do_act(&mut self, act: Act, x: f32) {
        if matches!(act, Act::ControlCard(card) if !matches!(card,
            ControlCard::Topmost | ControlCard::ShowDesktop | ControlCard::Microphone | ControlCard::AudioOutput))
            || act == Act::DesktopUndo { self.controls.feedback.clear(); }
        match act {
            Act::Options => crate::options::request_open(self.hwnd),
            Act::Notes => crate::notes::request(self.hwnd, false),
            Act::LyricsToggle => {
                if self.mstate.has_session {self.toggle_lyrics();}
            },
            Act::LyricsNext => self.next_lyrics(),
            Act::Player(_) | Act::PlayerManage | Act::PlayerPick(_) | Act::PlayerDone(_) | Act::PlayerClear =>
                self.player_action(act),
            Act::TextEntry => {
                if self.is_entering() && self.hotkey_editor.is_none() && self.clock.editing.is_none() {
                    let hit = self.rect_of(Act::TextEntry);
                    let buf = self.entering.as_ref();
                    if let (Some(hit), Some(buf)) = (hit, buf) {
                        let field = if self.entry_timer {
                            Some((hit, &self.gfx.fonts.big))
                        } else if self.entry_search {
                            Some((Rect::new(hit.x + 31.0, hit.y, hit.w - 41.0, hit.h), &self.gfx.fonts.small))
                        } else if self.page == Page::Todo {
                            Some((Rect::new(hit.x + 10.0, hit.y, hit.w - 24.0, hit.h), &self.gfx.fonts.body))
                        } else {
                            None
                        };
                        if let Some((field, font)) = field {
                            let text = String::from_utf16_lossy(buf);
                            let at = self.gfx.text_index_at(&text, field, font, x, self.entry_cursor());
                            self.entry_cursor = Some(at);
                            self.render();
                        }
                    }
                }
            }
            Act::Collapse => {
                self.pinned = false;
                self.set_expanded(false);
            }
            Act::Pin => self.pinned = !self.pinned,
            Act::AutoHide => self.toggle_auto_hide(),
            Act::Tab(p) => {
                self.select_page(p);
                if p == Page::Shelf || (p == Page::Clipboard && self.cfg.panel_preview) {
                    self.focus_panel();
                }
            }
            Act::OpenCover(gen) | Act::OpenSource(gen) => {
                let m = &self.mstate;
                if !m.has_session || m.source_gen != gen { return; }
                #[cfg(feature = "media")]
                if crate::audiobookshelf::browser_exe(&m.source_app_id).is_some() {
                    self.find_media_tab();
                    return;
                }
                self.open_player_window(None);
            }
            Act::PrevSource | Act::NextSource | Act::PlayPause | Act::Prev | Act::Next | Act::JumpBackward | Act::JumpForward | Act::Seek | Act::SeekUnavailable | Act::MediaVolume | Act::MediaMute => self.media_action(act, x),
            Act::Quick(i) => match i {
                0 => match self.radios.wifi {
                    Some(on) => {
                        self.radios.wifi = Some(!on); // optimistic; the worker confirms
                        let _ = self.radio.tx.send(Req::Toggle(Kind::Wifi));
                    }
                    None => sys::open("ms-settings:network-wifi", ""),
                },
                1 => match self.radios.bluetooth {
                    Some(on) => {
                        self.radios.bluetooth = Some(!on);
                        let _ = self.radio.tx.send(Req::Toggle(Kind::Bluetooth));
                    }
                    None => sys::open("ms-settings:bluetooth", ""),
                },
                2 => self.capture_screen(false),
                3 => sys::lock_pc(),
                _ => sys::sleep_pc(),
            },
            Act::ExtractText => self.capture_ocr(),
            Act::ClipCategory(_) | Act::ClipLimit | Act::ClipSave(_) | Act::ClipLocate(_) | Act::ClipOpenLink(_) | Act::PicturePreview(_) | Act::Capture(_) | Act::ClipItem(_) | Act::ClipPin(_) | Act::ClipDel(_) | Act::ClipSearch | Act::ClipSearchClear | Act::ClipClear => self.clipboard_action(act, x),
            Act::Launch(i) => {
                if let Some(e) = self.apps.get(i) {
                    if Hotkey::is_target(&e.target) {
                        let Some(hotkey) = Hotkey::from_target(&e.target) else {
                            self.buddy_say("快捷键格式无效", 4000);
                            return;
                        };
                        self.finish_entry(false, true);
                        self.pending_hotkey = Some(hotkey);
                        self.set_timer(T_LAUNCH_HOTKEY, 100);
                    } else {
                        sys::open_app(&e.target, &e.args);
                    }
                    self.pinned = false;
                    self.set_expanded(false);
                }
            }
            Act::TimerPreset(_) | Act::TimerToggle | Act::TimerReset | Act::TodoToggle(_) | Act::TodoFocus(_) | Act::TodoDel(_) => self.task_action(act, x),
            Act::UsageRange(i)=>{self.usage.period=i;self.usage.scroll=0;self.update_usage();}
            Act::UsagePause=>self.toggle_usage(),
            Act::Agenda(op) => self.agenda(op),
            Act::TodoAdd => self.begin_todo(None,false),
            Act::TodoEdit(i) => self.edit_task(Some(i)),
            Act::TodoSchedule => self.edit_task(None),
            Act::TodoExpand => {
                self.show_done = !self.show_done;
                self.todo_row=if self.show_done {self.todos.iter().filter(|t|!t.done).count().min(self.todo_max())}else{0};
            }
            Act::TodoUndo => self.undo_task(),
            Act::AppWebsite => self.edit_launcher(None),
            Act::GridClear => {
                if self.entry_search {self.finish_entry(true,false);}
                self.grid_filter.clear();
                self.app_grid_row=0;
                self.load_app_icons();
            }
            Act::ShelfSort => self.choose_sort(),
            Act::ShelfRefresh => self.refresh_shelf(),
            Act::ShelfUndo => self.undo_shelf(),
            Act::AppAdd => {
                if self.entry_search {self.finish_entry(true,false);}
                self.picking = true;
                self.app_filter.clear();
                self.app_scroll = 0;
                // always look again, so apps installed (or icons fixed) since last time show up;
                // the old list stays visible until the new one arrives
                if !self.app_loading {
                    self.app_loading = true;
                    self.app_load_t0 = Some(Instant::now());
                    sys::list_start_apps(self.hwnd.0 as isize);
                }
                self.ensure_picker_icons();
                self.sync_timers();
            }
            Act::AppRefresh => {
                if !self.app_loading {
                    self.app_loading = true;
                    self.app_load_t0 = Some(Instant::now());
                    sys::list_start_apps(self.hwnd.0 as isize);
                    self.sync_timers();
                }
            }
            Act::AppRetry => {
                self.app_list = None;
                self.app_loading = true;
                self.app_load_t0 = Some(Instant::now());
                sys::list_start_apps(self.hwnd.0 as isize);
            }
            Act::AppDone => {
                if self.entry_search {self.finish_entry(true,false);}
                self.picking = false;
                self.app_filter.clear();
                self.sync_timers();
            }
            Act::AppSearch => {
                self.start_entry();
                if self.entering.is_some() {
                    self.entry_search = true;
                    let query = if let Some(p) = &self.players.picker { &p.filter }
                        else if self.picking { &self.app_filter } else { &self.grid_filter };
                    self.entering = Some(query.encode_utf16().collect());
                }
            }
            Act::ClipScroll | Act::TodoScroll | Act::AppGridScroll | Act::AppPickerScroll | Act::ShelfScroll | Act::StatusScroll => {
                if let Some(track) = self.rect_of(act) {
                    let (pane, thumb) = match act {
                        Act::ClipScroll => (ScrollPane::Clips, crate::ui::scroll_thumb(track,CLIP_ROWS,self.clip_max(),self.clip_scroll)),
                        Act::TodoScroll => (ScrollPane::Todos, crate::ui::scroll_thumb(track,TODO_ROWS,self.todo_max(),self.todo_row)),
                        Act::AppGridScroll => (ScrollPane::Apps, self.apps_thumb(track)),
                        Act::AppPickerScroll => (
                            ScrollPane::AppPicker,
                            crate::ui::scroll_thumb(track, PICK_ROWS, self.max_app_picker_row(), self.app_scroll),
                        ),
                        Act::StatusScroll => (ScrollPane::Status, crate::ui::status_thumb(self, track)),
                        _ => (ScrollPane::Shelf, self.shelf_thumb(track)),
                    };
                    if let Some(thumb) = thumb {
                        let grab = if self.cursor_y >= thumb.y && self.cursor_y < thumb.y + thumb.h {
                            self.cursor_y - thumb.y
                        } else {
                            thumb.h * 0.5
                        };
                        self.start_drag(Drag::Scroll { track, thumb_height: thumb.h, grab, pane }, x);
                    }
                }
            }
            Act::AppSmallIcons(small) => {
                if self.cfg.app_small_icons != small {
                    let first = self.app_grid_start();
                    self.cfg.app_small_icons = small;
                    self.app_grid_row = (first / self.app_grid_shape().0).min(self.max_app_grid_row());
                    self.load_app_icons();
                    store::save_config(&self.cfg);
                }
            }
            Act::AddHotkey => {
                self.finish_entry(false, false);
                self.start_entry();
                self.hotkey_editor = Some(HotkeyEditor::default());
            }
            Act::HotkeyField(i) => {
                let hit = self.rect_of(Act::HotkeyField(i));
                let mut render = false;
                if let Some(form) = &mut self.hotkey_editor {
                    let i = i.min(form.fields.len() - 1);
                    if form.active != i {
                        form.active = i;
                        form.cursor = None;
                    } else if let Some(hit) = hit {
                        let input = Rect::new(hit.x + 12.0, hit.y, hit.w - 24.0, hit.h);
                        let text = String::from_utf16_lossy(&form.fields[i]);
                        let cur = form.cursor();
                        let at = self.gfx.text_index_at(&text, input, &self.gfx.fonts.body, x, cur);
                        form.cursor = Some(at);
                        render = true;
                    }
                }
                if render {
                    self.render();
                }
            }
            Act::SaveHotkey => self.finish_entry(true, true),
            Act::CancelHotkey => self.finish_entry(false, true),
            Act::AppPick(i) => {
                let item = self.app_view().get(i).map(|(n, id)| (n.clone(), id.clone()));
                if let Some((name, id)) = item {
                    let target = format!("shell:AppsFolder\\{id}");
                    let tags = self.default_app_tags();
                    self.pin_apps([AppEntry { icon: String::new(), name, target, args: String::new(), tags }]);
                }
            }
            Act::AppTagTab(tab) => {
                let next = if tab == 0 { None } else if tab - 1 < self.app_tags.len() { Some(tab - 1) } else { None };
                if self.entry_search {
                    self.finish_entry(false, false);
                }
                if self.app_tag != next || self.app_all || !self.grid_filter.is_empty() {
                    self.app_tag = next;
                    self.app_all = false;
                    self.grid_filter.clear();
                    self.app_grid_row = 0;
                    self.app_all_scroll = 0.0;
                    self.load_app_icons();
                    self.sync_active_tag_cfg();
                }
            }
            Act::AppAll => {
                if self.entry_search {
                    self.finish_entry(false, false);
                }
                if !self.app_all || !self.grid_filter.is_empty() {
                    self.app_all = true;
                    self.app_tag = None;
                    self.grid_filter.clear();
                    self.app_grid_row = 0;
                    self.app_all_scroll = 0.0;
                    self.load_app_icons();
                    self.sync_active_tag_cfg();
                }
            }
            Act::AppUnpin(i) => {
                if i < self.apps.len() {
                    let mut apps = self.apps.clone();
                    apps.remove(i);
                    self.update_apps(apps);
                }
            }
            Act::ShelfItem(_) | Act::ShelfPin(_) | Act::ShelfDel(_) | Act::ShelfClear | Act::ShelfAdd | Act::ShelfOpenMode | Act::ShelfFolderMode(_) | Act::ShelfBack | Act::ShelfRoot | Act::ShelfSearch | Act::ShelfSearchClear => self.shelf_action(act, x),
            Act::StatusSettings => {
                self.status_options = !self.status_options;
                self.status_options_scroll = 0;
                self.scroll_status_to(self.status_scroll_position());
            }
            Act::ControlSettings => {
                self.controls.output_open = false;
                self.control_options = !self.control_options;
                if !self.control_options && ControlCard::Recycle.visible(self.cfg.hidden_control_cards) {
                    self.refresh_recycle();
                }
                self.sync_timers();
                self.hot = None;
            }
            Act::ControlReset => {
                self.cfg.control_order = CONTROL_CARDS.to_vec();
                self.cfg.hidden_control_cards = 0;
                store::save_config(&self.cfg);
                self.hot = None;
            }
            Act::ControlGrip(card) => {
                self.begin_control_sort(card, x);
            }
            Act::ControlCard(card) if self.control_options => {
                self.cfg.hidden_control_cards ^= 1u64 << card as u8;
                store::save_config(&self.cfg);
            }
            Act::ControlCard(ControlCard::Screenshot) => self.do_act(Act::Quick(2), x),
            Act::ControlCard(ControlCard::Installed) => sys::open("ms-settings:appsfeatures", ""),
            Act::ControlCard(ControlCard::Recycle) => self.recycle(),
            Act::RecycleOpen => sys::open("shell:RecycleBinFolder", ""),
            Act::ControlCard(ControlCard::Desktop) => self.arrange_desktop_icons(),
            Act::ControlCard(ControlCard::Topmost) => self.toggle_control_topmost(),
            Act::ControlCard(ControlCard::ShowDesktop) => self.show_control_desktop(),
            Act::ControlCard(ControlCard::Microphone) => self.open_control_devices(controls::DeviceKind::Input),
            Act::MicrophoneMute => self.toggle_control_microphone(),
            Act::AudioSettings => sys::open(if self.controls.kind == controls::DeviceKind::Input { "ms-settings:sound-devices" } else { "ms-settings:sound" }, ""),
            Act::ControlCard(ControlCard::AudioOutput) => self.open_control_outputs(),
            Act::OutputBack => { self.controls.output_open = false; self.hot = None; }
            Act::OutputRefresh => self.refresh_control_audio(),
            Act::OutputPick(index) => self.pick_control_output(index),
            Act::OutputPage(next) => {
                let row = if next { self.controls.output_scroll.saturating_add(self.controls.kind.rows()) }
                    else { self.controls.output_scroll.saturating_sub(self.controls.kind.rows()) };
                self.scroll_outputs(row);
            }
            Act::ControlCard(card) => {
                let index = match card {
                    ControlCard::Display => 0,
                    ControlCard::Sound => 1,
                    ControlCard::Network => 2,
                    ControlCard::Power => 3,
                    ControlCard::Settings => 4,
                    _ => unreachable!(),
                };
                self.do_act(Act::OpenSettings(index), x);
            }
            Act::DesktopUndo => self.run_desktop_layout(true),
            Act::StatusCard(id) => {
                self.cfg.hidden_status_cards ^= 1 << id;
                if id == 30 {
                    self.sync_timers();
                }
                store::save_config(&self.cfg);
            }
            Act::StatusOpenDisk(drive) => {
                if !self.status_options && self.status_disks.iter().any(|disk| disk.drive == drive) {
                    let root = format!("{}:\\", char::from(b'A' + drive));
                    sys::open("explorer.exe", &root);
                }
            }
            Act::StatusOpenTaskManager(_) => sys::open("taskmgr.exe", ""),
            Act::ShelfListView(list) => {
                if self.cfg.shelf_list_view != list {
                    let first = self.shelf_start();
                    self.cfg.shelf_list_view = list;
                    self.shelf_row = (first / self.shelf_shape().0).min(self.max_shelf_row());
                    self.load_shelf_icons();
                    store::save_config(&self.cfg);
                }
            }
            Act::OpenSettings(k) => sys::open(SETTINGS_PAGES[k.min(SETTINGS_PAGES.len() - 1)], ""),
            Act::PowerRestart => self.power_press(1),
            Act::PowerShutdown => self.power_press(2),
            Act::GameClick => self.hub.click(),
            Act::GamePick(k) => {
                self.hub.pick(k);
                self.sync_timers();
            }
            Act::GameBack => {
                self.hub.back();
                self.sync_timers();
            }
            Act::TimerCustom => {
                self.start_entry();
                self.entry_timer = self.entering.is_some();
            }
        }
    }

    fn refresh_status(&mut self) {
        self.refresh_disks();
        let (idle, total) = sys::cpu_times();
        if self.stat_prev != (0, 0) {
            let (di, dt) = (idle.wrapping_sub(self.stat_prev.0), total.wrapping_sub(self.stat_prev.1));
            self.stat_cpu = if dt == 0 { 0 } else { (100 - (di.min(dt) * 100 / dt)) as u32 };
        }
        self.stat_prev = (idle, total);
        self.stat_mem = sys::memory_usage();
        self.stat_hist.push(self.stat_cpu as f32 / 100.0);
        if self.stat_hist.len() > 40 {
            self.stat_hist.remove(0);
        }
        self.retarget(); // the bars glide to the new values
    }

    fn on_game_tick(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.game_last).as_secs_f32().min(0.05);
        self.game_last = now;
        self.spin_t += dt;
        match self.page {
            Page::Game => {
                let ox = (EXP_W - crate::game::W) / 2.0;
                let inp = crate::games::Input { x: self.cursor_x - ox, y: self.cursor_y - 14.0 - crate::ui::CONTENT_Y, down: self.mouse_down };
                let out = self.hub.step(dt, &inp);
                if out.new_best {
                    store::save_bests(&self.hub.best);
                }
                play_sfx(out.sfx);
            }
            Page::Controls if !self.modal_open && !self.control_options => {
                if (self.controls.output_open || ControlCard::Microphone.visible(self.cfg.hidden_control_cards)
                    || ControlCard::AudioOutput.visible(self.cfg.hidden_control_cards))
                    && self.controls.last_read.is_none_or(|at| at.elapsed().as_secs() >= 6) {
                    self.refresh_control_audio();
                }
                let before = (self.recycle_available, self.recycle_busy());
                if !self.controls.output_open && ControlCard::Recycle.visible(self.cfg.hidden_control_cards) { self.refresh_recycle(); }
                if before == (self.recycle_available, self.recycle_busy()) { return; }
            }
            _ => {}
        }
        self.render();
    }

    /// Restart / shut down only on a second click within a few seconds.
    fn power_press(&mut self, k: u8) {
        let armed = matches!(self.power_confirm, Some((p, t)) if p == k && t.elapsed().as_secs_f32() < 3.5);
        if armed {
            self.power_confirm = None;
            if k == 1 {
                sys::restart_pc();
            } else {
                sys::shutdown_pc();
            }
        } else {
            self.power_confirm = Some((k, Instant::now()));
        }
    }

    fn after_timer_change(&mut self) {
        self.retarget(); // pill width depends on the timer
        self.sync_timers();
    }

    pub fn timer_task(&self) -> Option<&str> {
        self.timer_todo.and_then(|i| self.todos.get(i)).map(|todo| todo.text.as_str())
    }

    fn timer_done(&mut self) {
        self.timer_start = None;
        self.timer_left_ms = 0;
        let was_break = self.break_mode;
        if !was_break {
            self.focus_today += self.timer_total_s / 60;
            store::save_focus_today(self.focus_today, self.done_today);
        }
        alarm_sound();
        self.confetti_start = Some(Instant::now());
        self.buddy_event(crate::buddy::BuddyEv::TimerDone);
        // celebrate with the Quidditch scene (the Snitch is caught) when there is room
        if self.cfg.scenes && self.cfg.buddy != 0 && self.stage_has_room() {
            self.play_scene(10);
        }
        if !self.expanded && Page::Today.visible(self.cfg.hidden_tabs) {
            self.page = Page::Today; // so a click on the pill lands on the timer
        }
        if self.cfg.auto_break {
            // focus -> 5 minute break -> focus again, until paused or reset
            if was_break {
                self.break_mode = false;
                self.timer_total_s = self.cycle_focus_s;
            } else {
                self.cycle_focus_s = self.timer_total_s;
                self.break_mode = true;
                self.timer_total_s = 5 * 60;
            }
            self.timer_left_ms = self.timer_total_s as i64 * 1000;
            self.timer_start = Some(Instant::now());
        }
        let mut notice=crate::notice::Notice::new(crate::notice::Key::Focus,
            if self.cfg.auto_break {if was_break {"继续专注"}else{"休息时间"}}else{"时间到"},
            '\u{E916}',crate::notice::Priority::Reminder,Instant::now());
        notice.detail=if self.cfg.auto_break {if was_break {"休息已结束，专注继续".into()}else{"专注已完成，开始休息".into()}}else{"专注计时已结束".into()};
        notice.action=Some(crate::notice::Action::Focus);
        self.push_notice(notice);
        self.retarget();
        self.sync_timers();
        self.render();
    }

    pub fn toggle_auto_break(&mut self) {
        self.cfg.auto_break = !self.cfg.auto_break;
        store::save_config(&self.cfg);
    }

    // ------------------------------------------------------ text entry (todo) --

    fn make_activatable(&self, on: bool) {
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let flag = WS_EX_NOACTIVATE.0 as isize;
            let new = if on { ex & !flag } else { ex | flag };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, new);
        }
    }

    pub fn is_entering(&self) -> bool {
        self.entering.is_some()
    }

    /// The to-do editor is open with an unsaved item.
    fn todo_editing(&self) -> bool {
        self.page == Page::Todo && self.entering.is_some() && !self.entry_search && !self.entry_timer
    }

    /// Caret position in `entering` (UTF-16 units); defaults to the end.
    pub(crate) fn entry_cursor(&self) -> usize {
        let len = self.entering.as_ref().map_or(0, Vec::len);
        self.entry_cursor.unwrap_or(len).min(len)
    }

    /// Move the caret or delete forward while typing in the inline editor.
    pub fn on_entry_key(&mut self, vk: u16) -> bool {
        if self.hotkey_editor.is_some() {
            return self.on_hotkey_key(vk);
        }
        if !self.is_entering() || self.clock.editing.is_some() {
            return false;
        }
        let cur = self.entry_cursor();
        let len = self.entering.as_ref().map_or(0, Vec::len);
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if vk == VK_DELETE.0 {
            let at = {
                let buf = self.entering.as_mut().unwrap();
                text_input::delete_after(buf, cur)
            };
            self.entry_cursor = Some(at);
            self.refresh_entry_search();
            self.render();
            return true;
        }
        let next = match vk {
            k if k == VK_LEFT.0 => {
                let buf = self.entering.as_deref().unwrap_or_default();
                if ctrl { text_input::prev_word(buf, cur) } else { text_input::prev_char(buf, cur) }
            }
            k if k == VK_RIGHT.0 => {
                let buf = self.entering.as_deref().unwrap_or_default();
                if ctrl { text_input::next_word(buf, cur) } else { text_input::next_char(buf, cur) }
            }
            k if k == VK_HOME.0 => 0,
            k if k == VK_END.0 => len,
            _ => return false,
        };
        if next != cur {
            self.entry_cursor = Some(next);
            self.render();
        }
        true
    }

    pub(crate) fn is_editing_window(&self, hwnd: HWND) -> bool {
        (hwnd == self.hwnd && self.is_entering()) || (self.is_pop(hwnd) && self.pw.is_some()) || self.is_launcher(hwnd)
    }

    pub(crate) fn editor_menu_point(&mut self, hwnd: HWND, mouse: Option<POINT>) -> Option<POINT> {
        if hwnd != self.hwnd {
            return self.wifi_password_menu_point(hwnd, mouse);
        }
        if !self.expanded {
            return None;
        }
        let (act, point) = if mouse.is_some() {
            self.hits.iter().rev().find_map(|hit| {
                let field = match hit.act {
                    Act::TextEntry | Act::HotkeyField(_) => self.is_entering(),
                    Act::ClipSearch | Act::AppSearch | Act::ShelfSearch => true,
                    _ => false,
                };
                if !field { return None; }
                text_input::menu_position(hwnd, hit.r, self.scale, mouse).map(|point| (hit.act, point))
            })?
        } else {
            if !self.is_entering() {
                return None;
            }
            let act = self.hotkey_editor.as_ref()
                .map_or(Act::TextEntry, |form| Act::HotkeyField(form.active));
            let rect = self.rect_of(act)?;
            (act, text_input::menu_position(hwnd, rect, self.scale, None)?)
        };
        if act != Act::TextEntry {
            self.do_act(act, 0.0);
            self.render();
        }
        Some(point)
    }

    pub(crate) fn paste_editor(&mut self, hwnd: HWND) {
        if self.is_editing_window(hwnd) {
            if let Some(text) = sys::clipboard_text(hwnd) {
                self.paste_editor_text(hwnd, &text);
            }
        }
    }

    fn paste_editor_text(&mut self, hwnd: HWND, text: &str) {
        if self.is_launcher(hwnd) {
            self.launcher_paste(text);
            return;
        }
        if hwnd != self.hwnd {
            if self.is_pop(hwnd) {
                if let Some(password) = &mut self.pw {
                    let at = password.cursor();
                    let after = text_input::insert(&mut password.buf, at, text, 63, false);
                    password.cursor = Some(after);
                    self.render_pop();
                }
            }
            return;
        }
        if self.entering.is_none() { return; }
        if let Some(form) = &mut self.hotkey_editor {
            let at = {
                let len = form.fields[form.active].len();
                form.cursor.unwrap_or(len).min(len)
            };
            let field = &mut form.fields[form.active];
            let after = text_input::insert(field, at, text, 80, false);
            form.cursor = Some(after);
            form.error = None;
        } else {
            let limit = if self.entry_timer { 3 } else { 80 };
            let at = self.entry_cursor();
            let after = {
                let buf = self.entering.as_mut().unwrap();
                text_input::insert(buf, at, text, limit, self.entry_timer)
            };
            self.entry_cursor = Some(after);
            self.refresh_entry_search();
        }
        self.render();
    }

    fn start_entry(&mut self) {
        self.entry_timer = false;
        self.entry_search = false;
        unsafe {
            self.prev_fg = GetForegroundWindow();
        }
        self.entering = Some(Vec::new());
        self.entry_cursor = None;
        self.make_activatable(true);
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.cancel_auto_close();
    }

    /// `commit`: accept the edit. `refocus`: hand focus back to the
    /// window that had it before.
    pub fn finish_entry(&mut self, commit: bool, refocus: bool) {
        if commit && self.hotkey_editor.is_some() && !self.save_hotkey() {
            return;
        }
        let todo = self.todo_editing();
        if todo && commit && !self.save_todo(){self.render();return}
        if todo {self.draft=Default::default();}
        let Some(buf) = self.entering.take() else {
            return;
        };
        self.entry_cursor = None;
        self.ime.clear(self.hwnd);
        self.make_activatable(self.panel_prev_fg.is_some());
        self.hotkey_editor.take();
        let timer = std::mem::take(&mut self.entry_timer);
        let search = std::mem::take(&mut self.entry_search);
        if search && !commit {
            // Esc drops the filter; Enter keeps it
            if self.page == Page::Media {
                self.filter_players(String::new());
            } else if self.page == Page::Apps {
                if !self.picking {self.grid_filter.clear();self.app_grid_row=0;self.load_app_icons();}
                self.app_filter.clear();
            } else if self.page == Page::Shelf {
                self.set_shelf_filter(String::new());
            } else {
                self.clip_filter.clear();
            }
        }
        if commit && timer {
            let mins = String::from_utf16_lossy(&buf).parse::<u32>().unwrap_or(0).min(600);
            if mins > 0 {
                self.timer_todo = None;
                self.break_mode = false;
                self.timer_total_s = mins * 60;
                self.timer_left_ms = mins as i64 * 60_000;
                self.timer_start = Some(Instant::now());
                self.after_timer_change();
            }
        }
        if refocus && !self.prev_fg.0.is_null() {
            unsafe {
                let _ = SetForegroundWindow(self.prev_fg);
            }
        }
        self.prev_fg = HWND::default();
        if std::mem::take(&mut self.capture_open) {
            self.set_expanded(false);
        }
    }

    pub fn on_char(&mut self, c: u16) {
        if self.clock.editing.is_some() && self.page==Page::Todo {
            match c {
                13=>self.agenda(Agenda::Confirm),
                27=>self.agenda(Agenda::Back),
                9=>self.agenda(Agenda::Field((self.clock.editing.unwrap_or(0)+1)%3)),
                _=>{self.clock.input(c);self.render();}
            }
            return;
        }
        if c == text_input::PASTE_CHAR {
            self.paste_editor(self.hwnd);
            return;
        }
        if self.hotkey_editor.is_some() {
            self.on_hotkey_char(c);
            return;
        }
        enum Do {
            Commit,
            Cancel,
            Redraw,
        }
        let at = self.entry_cursor();
        let d = {
            let Some(buf) = self.entering.as_mut() else {
                return;
            };
            let mut cursor = at.min(buf.len());
            let limit = if self.entry_timer { 3 } else { 80 };
            let d = match c {
                0x0D => Do::Commit,
                0x1B => Do::Cancel,
                0x08 => {
                    cursor = text_input::delete_before(buf, cursor);
                    Do::Redraw
                }
                // Ctrl+Backspace arrives as DEL: delete the word before the cursor
                0x7F => {
                    cursor = text_input::delete_word_before(buf, cursor);
                    Do::Redraw
                }
                c if self.entry_timer && !(0x30..=0x39).contains(&c) && c >= 0x20 => Do::Redraw,
                c if (0xD800..=0xDBFF).contains(&c) && buf.len() + 2 > limit => Do::Redraw,
                c if c >= 0x20 && buf.len() < limit => {
                    buf.insert(cursor, c);
                    cursor += 1;
                    Do::Redraw
                }
                _ => Do::Redraw,
            };
            self.entry_cursor = Some(cursor.min(buf.len()));
            d
        };
        self.refresh_entry_search();
        match d {
            Do::Commit => self.finish_entry(true, true),
            Do::Cancel => self.finish_entry(false, true),
            Do::Redraw => {}
        }
        self.render();
    }

    fn refresh_entry_search(&mut self) {
        let Some(buf) = self.entering.as_ref().filter(|_| self.entry_search) else { return };
        let text = String::from_utf16_lossy(buf);
        match self.page {
            Page::Media => self.filter_players(text),
            Page::Apps if !self.picking => {
                self.grid_filter = text;
                self.app_grid_row = 0;
                // Starting a search switches the selected tab to 全部; the
                // filtered results are shown flat and clearing returns to the
                // grouped 全部 overview.
                if !self.grid_filter.is_empty() && !self.app_all {
                    self.app_all = true;
                    self.app_tag = None;
                    self.app_all_scroll = 0.0;
                    self.sync_active_tag_cfg();
                }
                self.load_app_icons();
            }
            Page::Apps => {
                self.app_filter = text;
                self.app_scroll = 0;
                self.ensure_picker_icons();
            }
            Page::Shelf => self.set_shelf_filter(text),
            _ => {
                self.clip_filter = text;
                self.clip_scroll = 0;
            }
        }
    }

    /// Our window lost focus while typing a task: cancel quietly.
    pub fn on_kill_focus(&mut self) {
        self.close_preview();
        if text_input::menu_open() { return; }
        if self.modal_open { return; }
        // An unsaved to-do keeps its editor and the panel visible while another
        // window has the foreground; Esc or 取消 still discards it.
        if self.todo_editing() {
            self.render();
            return;
        }
        self.release_panel_focus(false);
        if self.clock.editing.take().is_some() { self.render(); }
        if self.entering.is_some() {
            self.finish_entry(false, false);
            self.render();
        }
    }

    // ------------------------------------------------------------- events ---

    /// Previous / Next was pressed: remember the current track so the panel can show
    /// "loading" over it until the new one arrives.
    fn begin_skip(&mut self, next: bool) {
        if self.mstate.has_track() {
            self.skip = Some(Skip { t0: Instant::now(), next, snap: self.mstate.clone(), art: self.art.clone() });
            self.spin_t = 0.0;
            self.retarget();
        }
    }

    /// The press changed the track or jumped within it, or the request timed out.
    fn skip_done(&self) -> bool {
        let Some(s) = &self.skip else { return false };
        let m = &self.mstate;
        let moved = m.has_track() && (m.track_gen != s.snap.track_gen
            || m.jumped_from(&s.snap, sys::filetime_now()));
        moved || s.t0.elapsed().as_secs_f32() > 4.0
    }

    /// The track change that is still loading, if any.
    pub fn skip_loading(&self) -> Option<&Skip> {
        self.skip.as_ref().filter(|s| s.t0.elapsed().as_secs_f32() <= 4.0)
    }

    #[cfg(feature = "media")]
    fn find_media_tab(&mut self) {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        let track = self.mstate.track_gen;
        if self.pending_media_tab.is_some() { return; }
        // Dropping the panel's request cancels the scan, even if the same track is reopened.
        let request = Arc::downgrade(self.pending_media_tab.insert(Arc::default()));
        let source = self.mstate.source_app_id.clone();
        let title = self.mstate.title.clone();
        let state = self.media.state.clone();
        let hwnd = self.hwnd.0 as isize;
        let started = Instant::now();
        std::thread::spawn(move || unsafe {
            let current = || {
                if request.strong_count() == 0 || started.elapsed().as_secs() >= 2 { return false; }
                let m = state.lock().unwrap();
                m.has_session && m.track_gen == track && m.source_app_id == source
            };
            let target = if CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() {
                let result = crate::audiobookshelf::select_media_tab(&source, &title, current);
                CoUninitialize();
                result
            } else { None };
            if let Some(result) = request.upgrade() {
                let _ = result.set(target.map(|h| h.0 as isize));
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_MEDIA_TAB, WPARAM(0), LPARAM(0));
            }
        });
    }

    pub(crate) fn on_media_tab(&mut self) {
        let Some(&target) = self.pending_media_tab.as_ref().and_then(|r| r.get()) else { return };
        self.pending_media_tab = None;
        if self.expanded && self.page == Page::Media && self.mstate.has_session
            && self.media.state.lock().unwrap().track_gen == self.mstate.track_gen
        {
            self.open_player_window(target.map(|h| HWND(h as *mut _)));
        }
    }

    fn open_player_window(&mut self, target: Option<HWND>) {
        if sys::activate_player(&self.mstate.source_app_id, &self.mstate.title, target) {
            self.pinned = false;
            self.set_expanded(false);
        } else {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) }.is_ok() {
                self.show_panel_tip("无法打开当前播放器", cursor.x, cursor.y + (18.0 * self.scale) as i32);
            }
        }
    }

    pub fn on_media(&mut self) {
        let st = self.media.state.lock().unwrap().clone();
        self.apply_media_state(st);
    }

    fn apply_media_state(&mut self, st: MediaState) {
        let previous_accent = self.theme_color();
        if st.show_player() {
            self.dismiss_player_picker(true);
            self.cancel_player_drag();
        }
        let player_changed = self.mstate.source_app_id != st.source_app_id;
        let source_changed = self.mstate.source_gen != st.source_gen || player_changed;
        if source_changed || self.mstate.track_gen != st.track_gen {
            self.pending_media_tab = None;
        }
        if source_changed {
            if matches!(self.hot, Some(Act::OpenCover(_) | Act::OpenSource(_))) {
                self.cancel_panel_tip();
            }
            self.skip = None;
        }
        if self.mstate.track_gen != st.track_gen && matches!(self.drag, Some(Drag::Seek { .. })) {
            self.cancel_pointer_drag();
        }
        if source_changed && matches!(self.drag, Some(Drag::MediaVolume { .. })) {
            self.cancel_pointer_drag();
        }
        if st.art_gen != self.art_gen {
            self.art_gen = st.art_gen;
            self.art_bytes = st.art.clone();
            self.load_art();
        }
        let started = st.playing && !self.mstate.playing;
        // A metadata, cover or position update must not restart the countdown.
        let previous_pause = self.media_paused_at;
        if st.playing || !st.has_track() {
            self.media_paused_at = None;
        } else if previous_pause.is_none() || source_changed || self.mstate.track_gen != st.track_gen {
            self.media_paused_at = Some(Instant::now());
        }
        if self.mstate.title != st.title || self.mstate.artist != st.artist {
            self.media_caption.take();
        }
        self.mstate = st;
        self.sync_lyrics();
        if previous_accent != self.theme_color() {
            self.refresh_theme_windows();
        }
        if previous_pause != self.media_paused_at {
            self.arm_pause_timer();
        }
        if source_changed {
            self.media_audio = None;
            self.media_volume = None;
            if player_changed {
                self.native_volume = None;
            }
            if self.expanded && self.page == Page::Media {
                self.read_media_volume();
            }
        }
        if self.skip_done() {
            self.skip = None;
        }
        if started {
            self.buddy_event(crate::buddy::BuddyEv::MusicStarted);
        }
        self.retarget();
        self.sync_timers();
        if self.anim_ms == 0 {
            self.render();
        }
    }

    /// Keep the sampled colour across pauses, but only use it during playback.
    pub(crate) fn theme_color(&self) -> Color {
        if self.mstate.playing && self.art.is_some() { self.cover_accent } else { DEFAULT_ACCENT }
    }

    // The main panel already redraws after a media event. Independent windows
    // only need another frame when their accent actually changes.
    fn refresh_theme_windows(&mut self) {
        if crate::options::visible_window(self).is_some() {
            crate::options::redraw(self);
        }
        if self.launcher_open() {
            self.render_launcher();
        }
        self.render_bar();
        self.render_pop();
    }

    fn load_art(&mut self) {
        self.art = None;
        self.cover_accent = DEFAULT_ACCENT;
        if let Some(bytes) = self.art_bytes.clone() {
            let edge = (crate::ui::COVER_SIZE * self.scale).round() as u32;
            if let Ok((bmp, col)) = self.gfx.decode_cover(&bytes, edge) {
                self.art = Some(bmp);
                self.cover_accent = boost(col);
            }
        }
    }

    pub fn app_grid_shape(&self) -> (usize, usize) {
        if self.cfg.app_small_icons { (8, 4) } else { (6, 3) }
    }

    pub fn app_grid_start(&self) -> usize {
        self.app_grid_row * self.app_grid_shape().0
    }

    fn max_app_grid_row(&self) -> usize {
        let (columns, rows) = self.app_grid_shape();
        self.grid_items().count().div_ceil(columns).saturating_sub(rows)
    }

    pub fn apps_thumb(&self, track: Rect) -> Option<Rect> {
        if self.app_grouped() {
            let max = crate::ui::app_all_scroll_max(self);
            if max <= 0.0 {
                return None;
            }
            let height = (track.h * track.h / (track.h + max)).clamp(20.0, track.h - 1.0);
            let y = track.y + (track.h - height) * (self.app_all_scroll / max).clamp(0.0, 1.0);
            return Some(Rect::new(track.x, y, track.w, height));
        }
        crate::ui::scroll_thumb(track, self.app_grid_shape().1, self.max_app_grid_row(), self.app_grid_row)
    }

    fn scroll_apps_to(&mut self, row: usize) -> bool {
        let row = row.min(self.max_app_grid_row());
        if row == self.app_grid_row { return false; }
        self.app_grid_row = row;
        self.hot = self.hit_at(self.cursor_x, self.cursor_y)
            .filter(|act| *act == Act::AppGridScroll);
        self.load_app_icons();
        true
    }

    fn max_app_picker_row(&self) -> usize {
        self.app_view().len().saturating_sub(PICK_ROWS)
    }

    fn scroll_app_picker_to(&mut self, row: usize) -> bool {
        let row = row.min(self.max_app_picker_row());
        if row == self.app_scroll { return false; }
        self.app_scroll = row;
        self.ensure_picker_icons();
        true
    }

    fn update_apps(&mut self, apps: Vec<AppEntry>) -> bool {
        if let Err(error) = store::save_apps_with_tags(&apps, &self.app_tags) {
            self.buddy_say(&format!("无法保存固定应用：{error}"), 5000);
            return false;
        }
        self.dismiss_player_picker(true);
        self.cancel_player_drag();
        let old_apps = std::mem::replace(&mut self.apps, apps);
        // A removed (or renamed) pinned app must not linger in the Run history.
        for old in &old_apps {
            if !self.apps.iter().any(|a| a.name.eq_ignore_ascii_case(&old.name)) {
                crate::launcher::forget_run_history(&old.name);
            }
        }
        let added = self.apps.len() > old_apps.len();
        let active_name = self.app_tag.and_then(|i| self.app_tags.get(i)).cloned();
        // Saving fully merges `[tag]` sections and drops tags with no apps;
        // reload so in-memory order and tag order always match what is on disk.
        let (loaded, tags) = store::load_apps_with_tags();
        self.apps = loaded;
        self.resolve_players();
        self.app_tags = tags;
        self.app_tag = if self.app_all {
            None
        } else {
            active_name.and_then(|name| self.app_tags.iter().position(|tag| *tag == name))
        };
        if added {self.grid_filter.clear();}
        let max = self.max_app_grid_row();
        self.app_grid_row = if added { max } else { self.app_grid_row.min(max) };
        self.load_app_icons();
        true
    }

    // ------------------------------------------------------ motion polish --

    fn pin_apps(&mut self, entries: impl IntoIterator<Item = AppEntry>) -> bool {
        let mut apps = self.apps.clone();
        for entry in entries {
            if !apps.iter().any(|a| a.target.eq_ignore_ascii_case(&entry.target) && a.args == entry.args) {
                apps.push(entry);
            }
        }
        apps.len() > self.apps.len() && self.update_apps(apps)
    }

    fn on_hotkey_key(&mut self, vk: u16) -> bool {
        let is_move = vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_HOME.0 || vk == VK_END.0;
        if !is_move && vk != VK_DELETE.0 {
            return false;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let changed = {
            let Some(form) = self.hotkey_editor.as_mut() else { return false };
            let field = &mut form.fields[form.active];
            let cur = form.cursor.unwrap_or(field.len()).min(field.len());
            if vk == VK_DELETE.0 {
                let at = text_input::delete_after(field, cur);
                form.cursor = Some(at);
                true
            } else {
                let next = if vk == VK_LEFT.0 {
                    if ctrl { text_input::prev_word(field, cur) } else { text_input::prev_char(field, cur) }
                } else if vk == VK_RIGHT.0 {
                    if ctrl { text_input::next_word(field, cur) } else { text_input::next_char(field, cur) }
                } else if vk == VK_HOME.0 {
                    0
                } else {
                    field.len()
                };
                if next != cur {
                    form.cursor = Some(next);
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            self.render();
        }
        true
    }

    fn on_hotkey_char(&mut self, c: u16) {
        match c {
            0x0d => self.finish_entry(true, true),
            0x1b => self.finish_entry(false, true),
            c => {
                let Some(form) = &mut self.hotkey_editor else { return };
                if c == 0x09 {
                    form.active = (form.active + 1) % form.fields.len();
                    form.cursor = None;
                } else {
                    let field = &mut form.fields[form.active];
                    let mut cursor = form.cursor.unwrap_or(field.len()).min(field.len());
                    match c {
                        0x08 => cursor = text_input::delete_before(field, cursor),
                        0x7f => cursor = text_input::delete_word_before(field, cursor),
                        c if (0xD800..=0xDBFF).contains(&c) && field.len() + 2 > 80 => {}
                        c if c >= 0x20 && field.len() < 80 => {
                            field.insert(cursor, c);
                            cursor += 1;
                        }
                        _ => {}
                    }
                    form.cursor = Some(cursor.min(field.len()));
                    form.error = None;
                }
            }
        }
        self.render();
    }

    fn save_hotkey(&mut self) -> bool {
        let default_tags = self.default_app_tags();
        let Some(form) = &self.hotkey_editor else { return false };
        let chord = String::from_utf16_lossy(&form.fields[0]);
        let name = String::from_utf16_lossy(&form.fields[1]).replace('|', " ");
        let error = match Hotkey::parse(&chord) {
            None => "请输入有效的组合键，例如 Ctrl+Alt+K",
            Some(hotkey) => {
                if self.apps.iter().any(|e| Hotkey::from_target(&e.target).as_ref() == Some(&hotkey)) {
                    "这个快捷键已经固定"
                } else {
                    let name = if name.trim().is_empty() { hotkey.label() } else { name.trim().to_owned() };
                    if self.pin_apps([AppEntry { icon: String::new(), name, target: hotkey.target(), args: String::new(), tags: default_tags }]) {
                        return true;
                    }
                    "无法保存快捷键"
                }
            }
        };
        if let Some(form) = &mut self.hotkey_editor {
            form.error = Some(error);
            form.active = 0;
            form.cursor = None;
        }
        false
    }

    /// Put the tab highlight straight under the current page (no slide).
    pub(crate) fn snap_tab(&mut self) {
        if let Some(r) = self.current_tab_rect() {
            self.tab_x = r.x;
            self.tab_w = r.w;
        }
    }

    fn current_tab_rect(&self) -> Option<Rect> {
        crate::ui::tab_rects(&self.cfg, self.indicators().width() + self.notes_space()).into_iter()
            .find_map(|(page, rect)| (page == self.page).then_some(rect))
    }

    /// Ease the tab highlight, the stat bars and the hover fades toward where they
    /// belong. Returns true while any of them is still moving.
    fn step_ui(&mut self, dt: f32) -> bool {
        let fading = self.step_fade(dt);
        if !self.expanded {
            return fading;
        }
        let mut busy = false;
        if let Some(r) = self.current_tab_rect() {
            let k = (dt * 20.0).min(1.0);
            self.tab_x += (r.x - self.tab_x) * k;
            self.tab_w += (r.w - self.tab_w) * k;
            if (r.x - self.tab_x).abs() > 0.2 || (r.w - self.tab_w).abs() > 0.2 {
                busy = true;
            } else {
                self.tab_x = r.x;
                self.tab_w = r.w;
            }
        }
        if self.page == Page::Stats {
            let k = (dt * 8.0).min(1.0);
            let mem = self.stat_mem.map_or(0, |m| m.percent);
            for (shown, real) in [(&mut self.bar_cpu, self.stat_cpu), (&mut self.bar_mem, mem)] {
                let want = real as f32 / 100.0;
                *shown += (want - *shown) * k;
                if (want - *shown).abs() > 0.003 {
                    busy = true;
                } else {
                    *shown = want;
                }
            }
        }
        let hot = self.hot;
        if let Some(h) = hot {
            if !self.hover.iter().any(|(a, _)| *a == h) {
                self.hover.push((h, 0.0));
            }
        }
        let k = (dt * 14.0).min(1.0);
        for (a, v) in self.hover.iter_mut() {
            let target = if Some(*a) == hot { 1.0 } else { 0.0 };
            *v += (target - *v) * k;
        }
        self.hover.retain(|(a, v)| Some(*a) == hot || *v > 0.02);
        busy || fading || self.hover.iter().any(|(a, v)| if Some(*a) == hot { *v < 0.98 } else { true })
    }

    fn apply_fade(&self) {
        self.gfx.set_alpha(self.hwnd, self.fade);
        self.set_bar_alpha(self.fade);
    }

    /// Fade the notch and bar in or out (0.18 s). When a fade-out ends, the hide
    /// that was waiting for it goes ahead.
    fn step_fade(&mut self, dt: f32) -> bool {
        if self.fade == self.fade_to {
            return false;
        }
        let step = dt / 0.18;
        self.fade = if self.fade_to > self.fade { (self.fade + step).min(self.fade_to) } else { (self.fade - step).max(self.fade_to) };
        self.apply_fade();
        if self.fade == 0.0 && self.fade_to == 0.0 {
            self.fade_out_done = true;
            self.on_foreground();
            self.fade_out_done = false;
            return false;
        }
        self.fade != self.fade_to
    }

    /// Does `w` cover the notch? Only with the smart-hide option, and never while the
    /// panel is open or for our own and shell windows.
    fn overlaps_notch(&self, w: HWND) -> bool {
        use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
        if !self.cfg.smart_hide || self.expanded || w.is_invalid() || w == self.hwnd {
            return false;
        }
        if self.is_bar(w) || self.is_pop(w) || self.is_buddy(w) || self.is_stage(w) {
            return false;
        }
        unsafe {
            if !IsWindowVisible(w).as_bool() || IsIconic(w).as_bool() {
                return false;
            }
            if matches!(sys::class_of(w).as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
                return false;
            }
            let mut r = RECT::default();
            // the visible frame, without the invisible resize border
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
                let _ = GetWindowRect(w, &mut r);
            }
            let cx = (self.mon.left + self.mon.right) / 2;
            let half = ((self.sw.x * self.scale) / 2.0) as i32;
            let bottom = self.mon.top + (self.col_h() * self.scale) as i32;
            r.top < bottom && r.bottom > self.mon.top && r.left < cx + half && r.right > cx - half
        }
    }

    /// Tray: hide while a window covers the notch, show again when it moves away.
    pub fn toggle_smart_hide(&mut self) {
        self.cfg.smart_hide = !self.cfg.smart_hide;
        store::save_config(&self.cfg);
        self.on_foreground();
    }

    // ------------------------------------------------------------- shelf --

    pub fn status_card_visible(&self, id: u8) -> bool {
        self.cfg.hidden_status_cards & (1 << id) == 0
    }

    pub fn status_scroll_position(&self) -> usize {
        if self.status_options { self.status_options_scroll } else { self.status_scroll }
    }

    fn scroll_status_to(&mut self, position: usize) -> bool {
        let position = position.min(crate::ui::status_max_scroll(self));
        let stored = if self.status_options { &mut self.status_options_scroll } else { &mut self.status_scroll };
        let changed = *stored != position;
        *stored = position;
        changed
    }

    fn refresh_disks(&mut self) {
        if self.status_load.is_some()
            || self.status_last_query.is_some_and(|last| last.elapsed().as_secs() < 10)
        {
            return;
        }
        self.status_last_query = Some(Instant::now());
        let hwnd = self.hwnd.0 as isize;
        let (tx, rx) = mpsc::channel();
        if std::thread::Builder::new().name("disk-space".into()).spawn(move || {
            let disks = sys::fixed_disks();
            if tx.send(disks).is_ok() {
                unsafe {
                    let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_DISK_SPACE, WPARAM(0), LPARAM(0));
                }
            }
        }).is_ok() {
            self.status_load = Some(rx);
        }
    }

    pub fn on_disk_space_ready(&mut self) {
        let Some(disks) = self.status_load.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.status_load = None;
        self.status_disks = disks;
        self.scroll_status_to(self.status_scroll_position());
        if self.expanded && self.page == Page::Stats { self.render(); }
    }

    pub fn shelf_shape(&self) -> (usize, usize) {
        if self.cfg.shelf_list_view { (1, 6) } else { (6, 2) }
    }

    pub fn shelf_start(&self) -> usize {
        self.shelf_row * self.shelf_shape().0
    }

    fn shelf_entries(&self) -> &[String] {
        if self.shelf_folders.is_empty() { &self.shelf } else { &self.shelf_directory.paths }
    }

    fn shelf_indices(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.shelf_visible_count()).map(|i| self.shelf_matches.as_ref().map_or(i, |list| list[i]))
    }

    pub fn shelf_visible_count(&self) -> usize {
        self.shelf_matches.as_ref().map_or(self.shelf_entries().len(), Vec::len)
    }

    pub fn shelf_visible_items(&self) -> impl Iterator<Item = (usize, &str)> + '_ {
        let (columns, rows) = self.shelf_shape();
        self.shelf_indices().skip(self.shelf_start()).take(columns * rows)
            .map(|index| (index, self.shelf_entries()[index].as_str()))
    }

    fn update_shelf_matches(&mut self) {
        self.shelf_matches = self.sorted_shelf();
        self.shelf_row = self.shelf_row.min(self.max_shelf_row());
    }

    fn clear_shelf_selection(&mut self) {
        self.shelf_selection.clear();
        self.shelf_anchor = None;
        if matches!(self.hot, Some(Act::ShelfItem(_) | Act::ShelfPin(_) | Act::ShelfDel(_))) {
            self.hot = None;
        }
    }

    fn set_shelf_filter(&mut self, filter: String) {
        if self.shelf_filter == filter { return; }
        self.shelf_filter = filter;
        self.shelf_row = 0;
        self.clear_shelf_selection();
        self.update_shelf_matches();
        self.load_shelf_icons();
    }

    pub fn shelf_folder_loading(&self) -> bool {
        self.shelf_folder_load.as_ref().is_some_and(|folder| folder.loading)
    }

    fn show_shelf_level(&mut self, depth: usize) {
        self.finish_entry(true, false);
        self.shelf_folders.truncate(depth);
        self.shelf_directory = Default::default();
        self.shelf_folder_error = false;
        self.shelf_folder_load = None;
        self.shelf_filter.clear();
        self.shelf_row = 0;
        self.clear_shelf_selection();
        self.update_shelf_matches();
        self.load_shelf_icons();
        if let Some(path) = self.shelf_folders.last().cloned() {
            self.shelf_folder_load = shelf_folder::Folder::open(path, self.hwnd);
            self.shelf_folder_error = self.shelf_folder_load.is_none();
        }
        self.render();
    }

    fn max_shelf_row(&self) -> usize {
        let (columns, rows) = self.shelf_shape();
        self.shelf_visible_count().div_ceil(columns).saturating_sub(rows)
    }

    pub fn shelf_thumb(&self, track: Rect) -> Option<Rect> {
        crate::ui::scroll_thumb(track, self.shelf_shape().1, self.max_shelf_row(), self.shelf_row)
    }

    fn scroll_shelf_to(&mut self, row: usize) -> bool {
        let row = row.min(self.max_shelf_row());
        if row == self.shelf_row {
            return false;
        }
        self.shelf_row = row;
        if matches!(self.hot, Some(Act::ShelfItem(_) | Act::ShelfPin(_) | Act::ShelfDel(_))) {
            self.hot = None;
        }
        self.load_shelf_icons();
        true
    }

    fn shelf_changed(&mut self) {
        self.update_shelf_matches();
        store::save_shelf(&self.shelf);
        let pins:Vec<_>=self.shelf.iter().filter(|p|self.shelf_pins.contains(*p)).cloned().collect();
        let _=std::fs::write(store::data_dir().join("shelf_pins.txt"),pins.join("\n"));
        self.load_shelf_icons();
    }

    pub fn shelf_dragging(&self) -> bool {
        self.shelf_out
    }

    pub fn file_drop_target(&self, point: POINTL, has_apps: bool, all_apps: bool) -> Option<Page> {
        let apps_visible = Page::Apps.visible(self.cfg.hidden_tabs);
        let shelf_visible = Page::Shelf.visible(self.cfg.hidden_tabs);
        if !self.expanded {
            if apps_visible && (all_apps || (has_apps && !shelf_visible)) {
                return Some(Page::Apps);
            }
            return shelf_visible.then_some(Page::Shelf);
        }
        let mut client = POINT { x: point.x, y: point.y };
        let tab = if unsafe { ScreenToClient(self.hwnd, &mut client) }.as_bool() {
            self.hit_at(client.x as f32 / self.scale, client.y as f32 / self.scale)
        } else {
            None
        };
        match tab {
            Some(Act::Tab(Page::Apps)) if apps_visible => has_apps.then_some(Page::Apps),
            Some(Act::Tab(Page::Shelf)) if shelf_visible => Some(Page::Shelf),
            _ if self.page == Page::Apps && apps_visible => has_apps.then_some(Page::Apps),
            _ if shelf_visible => Some(Page::Shelf),
            _ => (apps_visible && has_apps).then_some(Page::Apps),
        }
    }

    pub fn on_file_drag_hover(&mut self, target: Option<Page>) {
        let apps = target == Some(Page::Apps);
        let shelf = target == Some(Page::Shelf);
        if (apps, shelf) == (self.apps_drop_hover, self.shelf_hover) {
            return;
        }
        self.apps_drop_hover = apps;
        self.shelf_hover = shelf;
        if let Some(page) = target {
            if !self.expanded {
                self.drop_auto_open = true;
                self.tucked = false;
                self.set_expanded(true);
            }
            self.select_page(page);
        }
        self.render();
    }

    /// Fold the panel if the drag opened it and ended without a successful drop.
    pub fn on_file_drag_leave(&mut self) {
        self.on_file_drag_hover(None);
        if std::mem::take(&mut self.drop_auto_open) && !self.pinned {
            self.set_expanded(false);
        }
    }

    pub fn on_file_drop(&mut self, target: Page, paths: Vec<String>) -> bool {
        let added = if target == Page::Apps {
            let tags = self.default_app_tags();
            let entries = paths.into_iter().filter_map(move |target| {
                let path = std::path::Path::new(&target);
                if !crate::shelf::is_app_path(&target) || !path.is_file() {
                    return None;
                }
                let name = path.file_stem()?.to_str()?.to_owned();
                Some(AppEntry { icon: String::new(), name, target, args: String::new(), tags: tags.clone() })
            });
            let added = self.pin_apps(entries);
            if added && self.picking {
                self.finish_entry(false, false);
                self.picking = false;
                self.app_filter.clear();
                self.sync_timers();
            }
            added
        } else {
            self.shelf_add(paths)
        };
        if added {
            self.drop_auto_open = false;
        }
        self.on_file_drag_leave();
        added
    }

    pub(crate) fn shelf_add(&mut self, paths: Vec<String>) -> bool {
        let before = self.shelf.len();
        let mut seen: HashSet<_> = self.shelf.iter().map(|path| path.to_ascii_lowercase()).collect();
        for path in paths {
            if !path.is_empty() && seen.insert(path.to_ascii_lowercase()) {
                self.shelf.push(path);
            }
        }
        if self.shelf.len() == before { return false; }
        if !self.shelf_folders.is_empty() {
            self.show_shelf_level(0);
        }
        self.update_shelf_matches();
        self.shelf_row = self.max_shelf_row();
        self.shelf_changed();
        true
    }

    fn shelf_remove(&mut self, indices: &[usize]) {
        if !self.shelf_folders.is_empty() { return; }
        let indices: HashSet<_> = indices.iter().copied().collect();
        let removed:Vec<_>=self.shelf.iter().enumerate().filter(|(i,_)|indices.contains(i))
            .map(|(i,p)|(i,p.clone(),self.shelf_pins.remove(p))).collect();
        if removed.is_empty(){return;}
        self.shelf_undo=removed;
        let mut index = 0;
        self.shelf.retain(|_| {
            let keep = !indices.contains(&index);
            index += 1;
            keep
        });
        self.clear_shelf_selection();
        self.shelf_changed();
    }

    fn select_shelf_item(&mut self, i: usize, ctrl: bool, shift: bool) {
        if i >= self.shelf_entries().len() { return; }
        if shift {
            let anchor = self.shelf_anchor.unwrap_or(i);
            let position = |index| match &self.shelf_matches {
                Some(order) => order.iter().position(|&j| j == index),
                None => (index < self.shelf_entries().len()).then_some(index),
            };
            let Some(end) = position(i) else { return };
            let start = position(anchor).unwrap_or(end);
            let range = (start.min(end)..=start.max(end))
                .map(|n| self.shelf_matches.as_ref().map_or(n, |order| order[n]));
            if ctrl {
                let selected: HashSet<_> = self.shelf_selection.iter().copied().collect();
                self.shelf_selection.extend(range.filter(|j| !selected.contains(j)));
            } else {
                self.shelf_selection = range.collect();
            }
            self.shelf_anchor = Some(anchor);
        } else if ctrl {
            if let Some(pos) = self.shelf_selection.iter().position(|&j| i == j) {
                self.shelf_selection.remove(pos);
            } else {
                self.shelf_selection.push(i);
            }
            self.shelf_anchor = Some(i);
        } else if !self.shelf_selection.contains(&i) {
            self.shelf_selection = vec![i];
            self.shelf_anchor = Some(i);
        }
    }

    fn begin_shelf_box(&mut self, x: f32, y: f32, additive: bool) {
        self.shelf_box = Some(ShelfBox {
            origin: (x, y),
            bounds: None,
            previous_selection: self.shelf_selection.clone(),
            additive,
        });
        self.hot = None;
        unsafe { SetCapture(self.hwnd); }
    }

    fn update_shelf_box(&mut self, x: f32, y: f32) {
        let Some(selection_box) = &mut self.shelf_box else { return };
        let grid = crate::ui::SHELF_GRID;
        let x = x.clamp(grid.x, grid.x + grid.w);
        let y = y.clamp(grid.y, grid.y + grid.h);
        let (x0, y0) = selection_box.origin;
        let (width, height) = ((x - x0).abs(), (y - y0).abs());
        selection_box.bounds = (width > 0.0 && height > 0.0 && width.hypot(height) >= 3.0)
            .then(|| Rect::new(x.min(x0), y.min(y0), width, height));
        self.shelf_selection = if selection_box.additive {
            selection_box.previous_selection.clone()
        } else {
            Vec::new()
        };
        if let Some(bounds) = selection_box.bounds {
            for hit in &self.hits {
                if let Act::ShelfItem(i) = hit.act {
                    let r = hit.r;
                    let intersects = bounds.x < r.x + r.w && r.x < bounds.x + bounds.w
                        && bounds.y < r.y + r.h && r.y < bounds.y + bounds.h;
                    if intersects && !self.shelf_selection.contains(&i) {
                        self.shelf_selection.push(i);
                    }
                }
            }
        }
    }

    pub(crate) fn shelf_selection_box(&self) -> Option<Rect> {
        self.shelf_box.as_ref().and_then(|selection_box| selection_box.bounds)
    }

    fn can_focus_shelf(&self) -> bool {
        self.expanded && self.page == Page::Shelf
    }

    fn focus_panel(&mut self) {
        if self.panel_prev_fg.is_none() {
            let previous = unsafe { GetForegroundWindow() };
            self.panel_prev_fg = Some(previous);
            self.make_activatable(true);
            if previous != self.hwnd {
                unsafe { let _ = SetForegroundWindow(self.hwnd); }
            }
        }
    }

    fn release_panel_focus(&mut self, refocus: bool) {
        if let Some(previous) = self.panel_prev_fg.take() {
            self.make_activatable(false);
            if refocus && !previous.is_invalid() && previous != self.hwnd
                && unsafe { GetForegroundWindow() } == self.hwnd
            {
                unsafe { let _ = SetForegroundWindow(previous); }
            }
        }
    }

    fn open_shelf_picker(&mut self) {
        self.modal_open = true;
        let paths = crate::shelf::pick_files(self.hwnd);
        self.modal_open = false;
        self.shelf_add(paths);
    }

    fn selected_paths(&self) -> Vec<String> {
        let entries = self.shelf_entries();
        let mut indices = self.shelf_selection.clone();
        indices.sort_unstable();
        indices.dedup();
        indices.into_iter().filter_map(|i| entries.get(i).cloned()).collect()
    }

    pub fn on_shelf_key(&mut self, vk: u16) -> bool {
        if self.players.picker.is_some() && vk == VK_ESCAPE.0 {
            self.player_action(Act::PlayerDone(false));
            self.render();
            return true;
        }
        if self.expanded && self.page == Page::Controls && self.controls.output_open && vk == VK_ESCAPE.0 {
            self.controls.output_open = false;
            self.hot = None;
            self.render();
            return true;
        }
        if self.drag.is_some() && vk==VK_ESCAPE.0 {
            self.cancel_pointer_drag();
            return true;
        }
        if self.can_focus_shelf() && self.entry_search && vk==VK_F5.0 {
            self.refresh_shelf();
            self.render();
            return true;
        }
        if self.modal_open || self.is_entering() || self.drag.is_some() || !self.expanded {
            return false;
        }
        if vk == VK_SPACE.0 && shell_preview::modified() { return false; }
        if self.preview.is_some() { return self.panel_preview_key(vk); }
        if self.page == Page::Clipboard { return self.panel_preview_key(vk); }
        if !self.can_focus_shelf() {
            return false;
        }
        if self.shelf_box.is_some() {
            if vk == VK_ESCAPE.0 {
                self.cancel_pointer_drag();
            }
            return true;
        }
        let (ctrl, _) = shelf_modifiers();
        let handled = self.shelf_key(vk, ctrl);
        if handled { self.render(); }
        handled
    }

    fn shelf_key(&mut self, vk: u16, ctrl: bool) -> bool {
        if !ctrl && self.panel_preview_key(vk) { return true; }
        if self.preview.is_some() { return true; }
        match (ctrl, vk) {
            (true, 0x5A) => self.undo_shelf(),
            (false, key) if key == VK_F5.0 => self.refresh_shelf(),
            (true, 0x41) => {
                self.shelf_selection = self.shelf_indices().collect();
                self.shelf_anchor = self.shelf_selection.first().copied();
            }
            (true, 0x43) => {
                crate::shelf::copy_files(&self.selected_paths());
            }
            (true, 0x56) => {
                self.shelf_add(crate::shelf::clipboard_files());
            }
            (false, key) if key == VK_DELETE.0 => {
                if !self.shelf_selection.is_empty() {
                    self.shelf_remove(&self.shelf_selection.clone());
                }
            }
            (false, key) if key == VK_RETURN.0 => self.shelf_open(self.shelf_selection.clone()),
            (false, key) if key == VK_BACK.0 && !self.shelf_folders.is_empty() =>
                self.show_shelf_level(self.shelf_folders.len() - 1),
            _ => return false,
        }
        true
    }

    fn shelf_open(&mut self, indices: impl IntoIterator<Item = usize>) {
        let (mut files, mut missing) = (Vec::new(), Vec::new());
        for i in indices {
            if let Some(p) = self.shelf_entries().get(i) {
                if Path::new(p).exists() {
                    files.push(p.clone());
                } else {
                    missing.push(i);
                }
            }
        }
        if !missing.is_empty() && self.shelf_folders.is_empty() {
            self.load_shelf_icons();
            self.render();
        }
        if self.cfg.shelf_browse_folders && files.len() == 1 && Path::new(&files[0]).is_dir() {
            self.shelf_folders.push(PathBuf::from(&files[0]));
            self.show_shelf_level(self.shelf_folders.len());
            return;
        }
        if !files.is_empty() {
            self.pinned = false;
            self.set_expanded(false);
            for path in files {
                sys::open(&path, "");
            }
        }
    }

    /// Drag the selected shelf files out into another program.
    fn shelf_drag_out(&mut self, i: usize) {
        let paths = if self.shelf_selection.contains(&i) {
            self.selected_paths()
        } else {
            self.shelf_entries().get(i).cloned().into_iter().collect()
        };
        if paths.is_empty() { return; }
        self.shelf_out = true;
        crate::shelf::drag_out(self.hwnd, &paths);
        self.shelf_out = false;
        self.mouse_down = false;
        // The directory watcher handles moves without resetting the current search.
        if self.shelf_folders.is_empty() && paths.iter().any(|path| !Path::new(path).exists()) {
            self.load_shelf_icons();
        }
        unsafe {
            let (mut pt, mut r) = (POINT::default(), RECT::default());
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut r);
            if !(pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom) {
                self.on_mouse_leave();
            }
        }
        self.render();
    }

    /// The installed apps matching the search text.
    pub fn app_view(&self) -> Vec<&(String, String)> {
        let matches = crate::shelf::name_matcher(&self.app_filter);
        self.app_list
            .as_ref()
            .map(|l| l.iter().filter(|(n, _)| matches(n)).collect())
            .unwrap_or_default()
    }

    /// Load the icons of the rows the picker is showing (a few at a time, not all 150).
    /// The Start-menu list arrived.
    pub fn on_app_list(&mut self) {
        self.app_loading = false;
        self.app_load_t0 = None;
        self.app_list = Some(sys::START_APPS.lock().unwrap().clone());
        self.app_scroll = 0;
        self.picker_icons.clear();
        self.load_app_icons();
        self.ensure_picker_icons();
        self.sync_timers();
        self.render();
    }

    pub fn reload_apps(&mut self) {
        let (apps, tags) = store::load_apps_with_tags();
        self.dismiss_player_picker(true);
        self.cancel_player_drag();
        self.apps = apps;
        self.resolve_players();
        self.app_tags = tags;
        if self.app_tag.is_some_and(|i| i >= self.app_tags.len()) {
            self.app_tag = None;
        }
        if self.app_all_scroll > crate::ui::app_all_scroll_max(self) {
            self.app_all_scroll = crate::ui::app_all_scroll_max(self);
        }
        if let Some(error) = store::apps_error() { self.buddy_say(&error,5000); }
        self.app_grid_row = self.app_grid_row.min(self.max_app_grid_row());
        self.load_app_icons();
        self.render();
    }

    fn receive_clip_text(&mut self, text: String) {
        if self.ignore_clip.as_deref() == Some(text.as_str()) {
            self.ignore_clip = None;
            return;
        }
        if text.starts_with("http://") || text.starts_with("https://") {
            self.beat_start = Some(Instant::now());
            self.retarget();
        }
        if let Some(h) = self.cfg.smart.then(|| clip_hint(&text)).flatten() {
            let mut notice=self.message_notice(h.msg,4);
            notice.action=h.act;
            notice.swatch=h.swatch.map(|c|[c.0,c.1,c.2]);
            self.push_notice(notice);
        }
        self.remember_clip(text);
    }

    pub fn on_brightness(&mut self, supported: bool, percent: u32) {
        self.brightness = supported.then_some(percent.min(100));
        if self.expanded && self.page == Page::Controls {
            self.render();
        }
        self.render_bar();
        self.on_pop_data();
    }

    /// Ask for the brightness once so the top bar knows whether to show the icon.
    pub fn load_brightness_once(&mut self) {
        if !self.bri_asked {
            self.bri_asked = true;
            sys::brightness_load(self.hwnd.0 as isize);
        }
    }

    fn edge_zone(&self) -> (i32, i32, i32) {
        let cx = (self.mon.left + self.mon.right) / 2;
        let half = (170.0 * self.scale) as i32;
        (cx - half, cx + half, self.mon.top + 1)
    }

    fn cursor_in_edge_zone(&self) -> bool {
        let (l, r, y) = self.edge_zone();
        unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p).is_ok() && p.y <= y && p.x >= l && p.x < r
        }
    }

    /// The pointer touched the top edge while a full-screen app is running.
    pub fn on_edge(&mut self) {
        // dragging a window up to the top edge must not peek the notch back;
        // our own file drag from the search card is meant to reach the notch
        let own_drag = self.launcher.as_ref().is_some_and(|l| l.dragging());
        if self.smart_hit && !own_drag && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0 {
            return;
        }
        if self.fs_peekable && !self.peek {
            // short dwell so a stray flick does nothing; shorter when the notch is
            // meant to live behind the edge
            self.set_timer(T_EDGE, if self.cfg.auto_hide { 80 } else { 250 });
        }
    }

    fn on_peek_tick(&mut self) {
        if !self.peek {
            self.kill_timer(T_PEEK);
            return;
        }
        let busy = self.expanded || self.pop_kind().is_some() || self.entering.is_some();
        let low = unsafe {
            let mut p = POINT::default();
            GetCursorPos(&mut p).is_ok()
                && p.y > self.mon.top + ((crate::bar::BAR_H + 10.0) * self.scale) as i32
        };
        if low && !busy {
            self.peek = false;
            self.kill_timer(T_PEEK);
            self.on_foreground();
        }
    }

    /// The foreground window moved/resized: re-check full screen shortly (debounced).
    pub fn on_fullscreen_check(&mut self) {
        // smart-hide reacts at once (a cheap rectangle test), not after the 150 ms debounce
        if self.cfg.smart_hide {
            let hit = self.overlaps_notch(unsafe { GetForegroundWindow() });
            if hit != self.smart_hit {
                self.on_foreground();
                return;
            }
        }
        self.set_timer(T_FSCHK, 150);
    }

    pub fn on_foreground(&mut self) {
        // A row's popup menu belongs to the search card: foreground events it
        // causes must not re-check full-screen hiding or auto-hide visibility
        // (which would flash the top bar while the menu is open).
        if self.launcher.as_ref().is_some_and(|l| l.menu_open()) {
            return;
        }
        self.preview_focus_changed();
        if self.modal_open || text_input::menu_open() || crate::tray_menu_open() { return; }
        // Safety net for a missed WM_KILLFOCUS (e.g. focus handed to a popup
        // menu or a no-activate window): the card closes once it is no longer
        // the foreground window.
        let fg = unsafe { GetForegroundWindow() };
        self.remember_control_window(fg);
        if self.launcher_foreground_lost(fg) {
            self.close_launcher();
        }
        self.update_call();
        self.update_foreground_visibility(fg);
        self.refresh_notices();
    }

    fn update_foreground_visibility(&mut self, fgw: HWND) {
        let own_restore = self.take_launcher_restore(fgw);
        let notch_ours = fgw == self.hwnd || self.pop.as_ref().map(|p| p.hwnd) == Some(fgw);
        let launcher_ours = self.launcher.as_ref().map(|l| l.hwnd) == Some(fgw);
        let ours = notch_ours || launcher_ours;
        self.smart_hit = self.overlaps_notch(fgw);
        let editing = self.entering.is_some() || self.pw.is_some();
        // Keep an auto-hide reveal above the existing work area even when the
        // shelf or a text field temporarily takes focus to handle keyboard input.
        let auto_hide_reveal = self.cfg.auto_hide && self.peek;
        let kind = if self.tucked || ((notch_ours || editing) && !auto_hide_reveal) {
            0
        } else if self.cfg.auto_hide || self.smart_hit {
            1 // hidden, but the top edge peeks it back (same as a full-screen app)
        } else if launcher_ours || !self.cfg.fs_hide {
            0
        } else {
            sys::fullscreen_kind(&[self.hwnd, self.bar.as_ref().map(|b| b.hwnd).unwrap_or_default(), self.pop.as_ref().map(|p| p.hwnd).unwrap_or_default()], &self.mon)
        };
        let fs_all = self.tucked || kind != 0;
        self.fs_peekable = !self.tucked && kind == 1;
        // A slider temporarily takes the foreground for mouse capture. Keep the
        // edge reveal alive so returning focus after the drag leaves the panel open.
        let keep_peek = self.fs_peekable || (ours && self.expanded);
        if self.peek && !keep_peek {
            self.peek = false;
            self.kill_timer(T_PEEK);
        }
        let fs = fs_all && !(self.peek && self.fs_peekable) && (self.alarm.started.is_none() || self.tucked || kind==2);
        if fs {
            self.cancel_panel_tip();
            if matches!(self.hot, Some(Act::AutoHide | Act::Notes)) {
                self.hot = None;
            }
        }
        if fs && !self.hidden && !self.fade_out_done {
            // fade out first; this runs again once the fade has finished
            self.fade_to = 0.0;
            self.retarget();
            return;
        }
        let fs_changed = fs_all != self.fs_hidden;
        self.fs_hidden = fs_all;
        sys::edge_watch(self.fs_peekable, self.hwnd, self.edge_zone());
        // Clicking into any other window closes an open dropdown / unpinned panel.
        if !ours && !editing && !own_restore {
            self.close_pop();
            let tray_handoff = self.tray_opened_at.is_some_and(|t| t.elapsed().as_millis() < 350);
            if !tray_handoff && self.can_auto_close() && !self.cursor_inside() {
                // the "it closed by itself" case: say which window caused it
                sys::log_visibility(&format!("panel closed: another window came to the front (class '{}')", sys::class_of(fgw)));
                self.set_expanded(false);
            }
        }
        if fs != self.hidden {
            self.hidden = fs;
            unsafe {
                let _ = ShowWindow(self.hwnd, if fs { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
            if !fs {
                self.fade = 0.0; // fades in from nothing
                self.apply_fade();
                self.render();
            }
            self.sync_timers();
            self.sync_bar();
        }
        if !fs && self.fade_to < 1.0 {
            self.fade_to = 1.0;
            self.retarget();
        }
        if fs_changed {
            self.update_reserve();
        }
        if !fs {
            // some apps grab TOPMOST; take it back (no activation, no repaint)
            self.raise_windows();
            self.on_bar_foreground();
        }
    }

    pub fn on_display_change(&mut self, new_scale: f32) {
        self.update_monitor();
        if (new_scale - self.scale).abs() > 0.01 {
            self.rebuild_gfx(new_scale);
        }
        self.rebuild_bar();
        self.rebuild_pop();
        self.rebuild_buddy();
        self.rebuild_stage();
        // The search unit and the standalone preview own their displays; only
        // reflow them if their display disappeared or changed DPI.
        self.reflow_launcher();
        self.reflow_preview();
        self.update_reserve();
        self.render();
        self.render_bar();
        // Refresh fullscreen/edge-watch state for the new notch display.
        self.on_foreground();
    }

    // ------------------------------------------------------------ controls --

    fn set_media_volume(&mut self, player: bool, fraction: f32) {
        if player {
            if let Some(volume) = self.native_volume {
                self.native_volume = Some(volume.with_fraction(fraction));
                self.player_volume.set_volume(fraction);
            }
        } else if let Some(audio) = &self.media_audio {
            audio.set_volume(fraction);
            self.media_volume = audio.state();
        }
    }

    fn read_media_volume(&mut self) {
        self.media_audio = sys::AppAudio::for_source(&self.mstate.source_app_id);
        self.media_volume = self.media_audio.as_ref().and_then(sys::AppAudio::state);
        if self.expanded && !self.hidden && self.page == Page::Media && self.mstate.has_track() {
            self.media.detect_audiobook(&self.mstate.source_app_id);
        }
    }

    pub(crate) fn native_media_volume(&self) -> Option<player_volume::Volume> {
        if matches!(self.drag, Some(Drag::MediaVolume { player: false, .. })) {
            None
        } else {
            self.native_volume
        }
    }

    pub(crate) fn on_player_volume(&mut self) {
        if !matches!(self.drag, Some(Drag::MediaVolume { player: true, .. })) {
            self.native_volume = self.player_volume.volume();
            if self.expanded && !self.hidden && self.page == Page::Media {
                self.render();
            }
        }
    }

    pub(crate) fn read_volume(&mut self) {
        match sys::get_volume() {
            Some((v, m)) => {
                self.volume = v;
                self.muted = m;
                self.has_volume = true;
            }
            None => self.has_volume = false,
        }
    }

    pub fn on_radio(&mut self) {
        self.radios = *self.radio.state.lock().unwrap();
        self.render_bar();
        self.on_pop_data();
        if self.expanded && self.page == Page::Controls && self.anim_ms == 0 {
            self.render();
        }
    }

    fn refresh_controls(&mut self) {
        self.remember_control_window(unsafe { GetForegroundWindow() });
        self.refresh_control_audio();
        if ControlCard::Recycle.visible(self.cfg.hidden_control_cards) {
            self.refresh_recycle();
        }
        let _ = self.radio.tx.send(Req::Refresh);
        self.read_volume();
        if !self.bri_asked {
            self.bri_asked = true;
            sys::brightness_load(self.hwnd.0 as isize);
        }
    }
}

// Hit rectangles include the page offset. Prefer the adjacent edge of the control,
// keeping footer tips inside the panel and wide list-row tips near the pointer.
fn panel_tip_anchor(hit: Rect, bounds: RECT, scale: f32, cursor_x: i32) -> POINT {
    let top = bounds.top + (hit.y * scale).round() as i32;
    let bottom = bounds.top + ((hit.y + hit.h) * scale).round() as i32;
    let gap = (4.0 * scale).round() as i32;
    let height = (crate::pop::PANEL_TIP_HEIGHT * scale).round() as i32;
    let above = top - gap - height;
    let below = bottom + gap;
    POINT {
        x: if hit.w > 180.0 { cursor_x } else { bounds.left + (hit.cx() * scale).round() as i32 },
        y: if below + height > bounds.bottom && above >= bounds.top { above } else { below },
    }
}

/// Make the album colour usable as an accent on black (never too dark/dull).
struct Hint {
    msg: &'static str,
    act: Option<AlertAct>,
    swatch: Option<Color>,
}

/// What the pill says about something just copied: a link, a colour, a file path or
/// a short numeric (one-time) code. Links and paths can be opened by clicking the pill.
fn shelf_modifiers() -> (bool, bool) {
    unsafe { (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_SHIFT.0 as i32) < 0) }
}

fn clip_hint(t: &str) -> Option<Hint> {
    let t = t.trim();
    let hint = |msg, act, swatch| Some(Hint { msg, act, swatch });
    if t.starts_with("http://") || t.starts_with("https://") {
        return hint("Link copied", Some(AlertAct::Open(t.to_string())), None);
    }
    if (4..=8).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()) {
        return hint("Code copied", None, None);
    }
    if let Some(c) = hex_colour(t) {
        return hint("Colour copied", None, Some(c));
    }
    let b = t.as_bytes();
    if t.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\" && !t.contains('\n') && !t.contains('"') {
        return hint("Path copied", Some(AlertAct::Reveal(t.to_string())), None);
    }
    None
}

/// `#rgb` or `#rrggbb`.
fn hex_colour(t: &str) -> Option<Color> {
    let h = t.strip_prefix('#')?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    let (r, g, b) = match h.len() {
        3 => (((v >> 8) & 15) * 17, ((v >> 4) & 15) * 17, (v & 15) * 17),
        6 => ((v >> 16) & 255, (v >> 8) & 255, v & 255),
        _ => return None,
    };
    Some(Color(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0))
}

fn boost(c: Color) -> Color {
    let m = c.0.max(c.1).max(c.2);
    if m < 0.02 {
        return DEFAULT_ACCENT;
    }
    let k = 0.92 / m;
    let (r, g, b) = (c.0 * k, c.1 * k, c.2 * k);
    // Saturated blues and reds can have a bright peak but still disappear
    // as small labels on charcoal. Lift only as much as the tint needs.
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let lift = ((0.58 - luma) / (1.0 - luma)).max(0.12);
    Color(
        r + (1.0 - r) * lift,
        g + (1.0 - g) * lift,
        b + (1.0 - b) * lift,
        1.0,
    )
}

/// Three clear tones, independent of the Windows sound scheme (which is often
/// muted). Runs on its own thread because Beep() blocks for its duration.
/// Short game sounds, played one batch at a time so they never pile up.
fn play_sfx(list: Vec<(u32, u32)>) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static BUSY: AtomicBool = AtomicBool::new(false);
    if list.is_empty() || BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        for (hz, ms) in list.into_iter().take(3) {
            unsafe {
                let _ = Beep(hz.clamp(37, 32_000), ms.clamp(10, 400));
            }
        }
        BUSY.store(false, Ordering::Release);
    });
}

fn alarm_sound() {
    std::thread::spawn(|| unsafe {
        for _ in 0..3 {
            let _ = Beep(1175, 170);
            std::thread::sleep(std::time::Duration::from_millis(90));
        }
        let _ = MessageBeep(MB_ICONEXCLAMATION);
    });
}

/// Renders the open panel's pages to raw files for eyeballing (run with --ignored and
/// PREVIEW_DIR set). Test-only: it builds the real app state without a window.
/// Ctrl+Backspace in a text box: drop trailing spaces, then the word before them.
#[cfg(test)]
mod smart_tests {
    use super::*;

    #[test]
    fn cover_accent_is_legible_on_dark_panels() {
        assert_eq!(boost(Color::rgb(0, 0, 0)), DEFAULT_ACCENT);
        for sample in [Color::rgb(0, 0, 255), Color::rgb(125, 0, 0), Color::rgb(12, 100, 35)] {
            let Color(r, g, b, _) = boost(sample);
            assert!(0.2126 * r + 0.7152 * g + 0.0722 * b >= 0.579);
            assert!((0.0..=1.0).contains(&r) && (0.0..=1.0).contains(&g) && (0.0..=1.0).contains(&b));
        }
    }

    #[test]
    fn panel_tips_follow_their_controls_at_both_heights() {
        let gear = Rect::new(EXP_W - 68.0, 8.0, 26.0, 28.0);
        for height in [EXP_H, TALL_EXP_H] {
            let bounds = RECT { left: -900, top: 100, right: 0, bottom: 100 + (height * 1.5) as i32 };
            let tip = panel_tip_anchor(gear, bounds, 1.5, -80);
            assert_eq!((tip.x, tip.y), (-82, 160));
            let refresh = Rect::new(280.0, crate::ui::CONTENT_Y + 50.0, 52.0, 26.0);
            let tip = panel_tip_anchor(refresh, bounds, 1.5, -450);
            assert_eq!((tip.x, tip.y), (-441, 280));
            let footer = Rect::new(19.0, height - 44.0, 562.0, 28.0);
            let tip = panel_tip_anchor(footer, bounds, 1.5, -700);
            assert_eq!(tip.x, -700);
            assert_eq!(tip.y + 39, bounds.bottom - 72);
        }
    }

    #[test]
    fn ctrl_backspace_deletes_a_word() {
        let run = |s: &str| {
            let mut b: Vec<u16> = s.encode_utf16().collect();
            let at = b.len();
            text_input::delete_word_before(&mut b, at);
            String::from_utf16_lossy(&b)
        };
        assert_eq!(run("Terminal"), "");
        assert_eq!(run("open the Terminal"), "open the ");
        assert_eq!(run("open the  "), "open ");
        assert_eq!(run(""), "");
    }

    fn msg(t: &str) -> Option<&'static str> {
        clip_hint(t).map(|h| h.msg)
    }

    #[test]
    fn unicode_clipboard_hints_do_not_split_utf8() {
        for text in ["a中文", "C📁", "A：文档", "eécole", "Aé\\x", "文档"] {
            assert_eq!(msg(text), None);
        }
        assert_eq!(msg(r"C:\用户\文档📁"), Some("Path copied"));
    }

    #[test]
    fn clip_hints() {
        assert_eq!(msg("https://example.com"), Some("Link copied"));
        assert_eq!(msg(" 482913 "), Some("Code copied"));
        assert_eq!(msg("#1e90ff"), Some("Colour copied"));
        assert_eq!(msg("#fff"), Some("Colour copied"));
        assert_eq!(msg("C:\\Users\\me\\a.txt"), Some("Path copied"));
        assert_eq!(msg("#12"), None);
        assert_eq!(msg("123"), None);
        assert_eq!(msg("123456789"), None);
        assert_eq!(msg("hello"), None);
    }
}

#[cfg(test)]
mod preview {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn app_grid_keeps_both_add_buttons_visible_after_twelve_apps() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        let entries = (0..36).map(|i| AppEntry { icon: String::new(),
            name: format!("应用 {i}"), target: format!("test-app-{i}.exe"), args: String::new(), tags: Vec::new(),
        });
        assert!(a.pin_apps(entries));
        assert_eq!(store::load_apps().len(), a.apps.len());
        assert!(!a.cfg.app_small_icons);
        assert!(a.apps.len() > 24);
        let last = a.apps.len() - 1;
        a.page = Page::Apps;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(a.page.expanded_height());
        a.render();
        assert!(a.rect_of(Act::Launch(last)).is_some());
        let add = a.rect_of(Act::AppAdd).unwrap();
        let hotkey = a.rect_of(Act::AddHotkey).unwrap();
        assert!(add.y + add.h < TALL_EXP_H && hotkey.y + hotkey.h < TALL_EXP_H);
        for _ in 0..a.max_app_grid_row() {
            a.on_wheel(120, 0, 170);
        }
        assert!(a.rect_of(Act::Launch(0)).is_some());
        assert!(a.rect_of(Act::Launch(last)).is_none());
        assert_eq!(a.rect_of(Act::AppAdd), Some(add));
        assert_eq!(a.rect_of(Act::AddHotkey), Some(hotkey));

        let track = a.rect_of(Act::AppGridScroll).unwrap();
        a.on_lbutton_down(track.cx().round() as i32, (track.y + 2.0).round() as i32);
        a.on_mouse_move(track.cx().round() as i32, (track.y + track.h).round() as i32);
        a.on_lbutton_up(track.cx().round() as i32, (track.y + track.h).round() as i32);
        assert_eq!(a.app_grid_row, a.max_app_grid_row());
        assert!(a.rect_of(Act::Launch(last)).is_some());
        assert_eq!(a.rect_of(Act::AppAdd), Some(add));
        assert_eq!(a.rect_of(Act::AddHotkey), Some(hotkey));

        let first = a.app_grid_start();
        let large_tile = a.rect_of(Act::Launch(first)).unwrap();
        let small = a.rect_of(Act::AppSmallIcons(true)).unwrap();
        a.on_lbutton_down(small.cx() as i32, small.cy() as i32);
        a.on_lbutton_up(small.cx() as i32, small.cy() as i32);
        assert!(store::load_config().app_small_icons);
        let small_tile = a.rect_of(Act::Launch(first)).unwrap();
        assert!(small_tile.w < large_tile.w && small_tile.h < large_tile.h);
        assert_eq!(a.rect_of(Act::AppAdd), Some(add));
        assert_eq!(a.rect_of(Act::AddHotkey), Some(hotkey));
        assert!(a.rect_of(Act::AppGridScroll).is_some());

        a.on_wheel(120 * a.max_app_grid_row() as i32, 0, 170);
        assert!(a.rect_of(Act::Launch(31)).is_some_and(|tile| tile.y + tile.h < add.y));
        assert!(a.rect_of(Act::Launch(32)).is_none());
        let large = a.rect_of(Act::AppSmallIcons(false)).unwrap();
        a.on_lbutton_down(large.cx() as i32, large.cy() as i32);
        a.on_lbutton_up(large.cx() as i32, large.cy() as i32);
        assert!(!store::load_config().app_small_icons);
        assert!(a.rect_of(Act::Launch(17)).is_some_and(|tile| tile.y + tile.h < add.y));
        assert!(a.rect_of(Act::Launch(18)).is_none());

        let slots = (0..4).map(|i| a.rect_of(Act::Launch(i)).unwrap()).collect::<Vec<_>>();
        a.on_lbutton_down(slots[0].cx() as i32, slots[0].cy() as i32);
        for to in [3, 1, 2] {
            a.on_mouse_move(slots[to].cx() as i32, slots[to].cy() as i32);
            a.render();
            for (i, &rect) in slots.iter().enumerate() {
                assert_eq!(a.rect_of(Act::Launch(i)), Some(rect));
            }
        }
        a.cancel_pointer_drag();

        a.picking = true;
        a.app_list = Some((0..21).map(|i| (format!("示例应用 {i}"), format!("sample.{i}"))).collect());
        a.entering = Some(Vec::new());
        a.entry_search = true;
        a.render();
        let track = a.rect_of(Act::AppPickerScroll).unwrap();
        let top = (track.y + 2.0).round() as i32;
        let bottom = (track.y + track.h - 1.0).round() as i32;
        let x = track.cx().round() as i32;
        a.on_lbutton_down(x, top);
        a.on_mouse_move(x, bottom);
        a.on_lbutton_up(x, bottom);
        assert_eq!(a.app_scroll, 21 - PICK_ROWS);
        assert!(a.rect_of(Act::AppPick(20)).is_some());
        assert!(a.entry_search && a.gfx.caret_rect().is_some());
        a.on_wheel(120, 0, 170);
        assert_eq!(a.app_scroll, 20 - PICK_ROWS);
    }

    #[test]
    #[ignore = "requires an isolated Windows drawing profile"]
    fn panel_editors_report_their_current_field_caret() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.5).unwrap();
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.entering = Some("中文".encode_utf16().collect());
        a.page = Page::Todo;
        a.sh = Spring::new(a.page.expanded_height());
        a.render();
        let first = a.gfx.caret_rect().unwrap();
        a.entering = Some("中文输入".encode_utf16().collect());
        a.render();
        assert!(a.gfx.caret_rect().unwrap().x > first.x);
        assert!(first.y > crate::ui::CONTENT_Y);

        a.page = Page::Today;
        a.sh = Spring::new(a.page.expanded_height());
        a.entry_timer = true;
        a.entering = Some("25".encode_utf16().collect());
        a.render();
        assert!(a.gfx.caret_rect().unwrap().x > 32.0);
        a.entry_timer = false;
        a.entry_search = true;
        a.page = Page::Clipboard;
        a.sh = Spring::new(a.page.expanded_height());
        a.clip_filter = "中文".into();
        a.entering = Some(a.clip_filter.encode_utf16().collect());
        a.render();
        let clip = a.gfx.caret_rect().unwrap();
        a.clip_filter = "输入框".repeat(30);
        a.entering = Some(a.clip_filter.encode_utf16().collect());
        a.render();
        let clipped = a.gfx.caret_rect().unwrap();
        assert!(clipped.x > clip.x && clipped.x < EXP_W - 120.0);

        a.page = Page::Apps;
        a.picking = true;
        a.app_filter = "中文".into();
        a.render();
        assert!(a.gfx.caret_rect().unwrap().x > 210.0);
        a.picking = false;
        a.entry_search = false;
        a.hotkey_editor = Some(HotkeyEditor::default());
        a.render();
        let chord = a.gfx.caret_rect().unwrap();
        a.hotkey_editor.as_mut().unwrap().active = 1;
        a.render();
        let name = a.gfx.caret_rect().unwrap();
        assert!(name.x > chord.x + 200.0);
        a.finish_entry(false, false);
        a.render();
        assert!(a.gfx.caret_rect().is_none());
    }

    #[test]
    #[ignore = "uses a test Windows global shortcut and isolated NOCK_TEST_APPDATA"]
    fn saving_a_hotkey_does_not_send_it_but_clicking_does() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let id = 0x561;
        unsafe { RegisterHotKey(None, id, MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT, VK_F24.0 as u32).unwrap() };
        struct Registered(i32);
        impl Drop for Registered {
            fn drop(&mut self) {
                unsafe { let _ = UnregisterHotKey(None, self.0); }
            }
        }
        let _registered = Registered(id);
        let mut msg = MSG::default();
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        a.page = Page::Apps;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(a.page.expanded_height());
        a.render();
        let add = a.rect_of(Act::AddHotkey).unwrap();
        a.on_lbutton_down(add.cx().round() as i32, add.cy().round() as i32);
        a.on_char(13);
        assert!(a.hotkey_editor.as_ref().unwrap().error.is_some());
        for c in "Ctrl+Shift+F24".encode_utf16() { a.on_char(c); }
        a.on_char(9);
        for c in "测试快捷键".encode_utf16() { a.on_char(c); }
        a.on_char(13);
        assert!(a.hotkey_editor.is_none());
        assert!(a.pending_hotkey.is_none());
        assert!(!unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool());
        let target = "hotkey:Ctrl+Shift+F24";
        let loaded = store::load_apps();
        let index = loaded.iter().position(|e| e.target == target).unwrap();
        assert_eq!(loaded[index].name, "测试快捷键");
        a.reload_apps();
        a.render();
        let tile = a.rect_of(Act::Launch(index)).unwrap();
        a.on_lbutton_down(tile.cx().round() as i32, tile.cy().round() as i32);
        assert!(a.pending_hotkey.is_none());
        a.on_lbutton_up(tile.cx().round() as i32, tile.cy().round() as i32);
        assert_eq!(a.pending_hotkey.as_ref().unwrap().target(), target);
        a.on_timer(T_LAUNCH_HOTKEY);
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while Instant::now() < deadline {
            if unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }.as_bool()
                && msg.wParam.0 == id as usize
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("Windows did not deliver the test global hotkey");
    }

    struct TestWindow(HWND);
    impl TestWindow {
        fn new() -> Self {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"), w!(""), WS_POPUP, 40, 50, 640, 400,
                    None, None, None, None,
                ).unwrap()
            };
            Self(hwnd)
        }
    }
    impl Drop for TestWindow {
        fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.0); } }
    }

    #[test]
    #[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
    fn notes_icon_opens_a_window_without_changing_tabs() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.).unwrap();
        a.cfg.notes_icon = true;
        a.cfg.hover_expand = true;
        a.cfg.buddy = 0;
        let page = a.page;
        let (width, _) = a.target_size();
        let space = a.notes_space();
        a.sw = Spring::new(width);
        a.render();
        let icon = a.rect_of(Act::Notes).unwrap();
        assert!(icon.x + icon.w <= a.rect_of(Act::AutoHide).unwrap().x);
        let (x, y) = (icon.cx() as i32, icon.cy() as i32);
        a.on_mouse_move(x,y);
        assert_eq!(a.panel_tip_text(),Some("打开笔记"));
        a.on_lbutton_down(x,y);
        a.on_lbutton_up(x,y);
        assert!(!a.expanded && a.page == page);
        let mut msg = MSG::default();
        let id = crate::notes::WM_OPEN;
        assert!(unsafe { PeekMessageW(&mut msg,Some(window.0),id,id,PM_REMOVE) }.as_bool());
        assert_eq!(msg.wParam.0,0);
        a.toggle_notes_icon();
        assert!(a.rect_of(Act::Notes).is_none() && !store::load_config().notes_icon);
        assert_eq!(a.target_size().0, width - space);
        crate::shortcuts::Command::Notes.run(&mut a);
        assert!(unsafe { PeekMessageW(&mut msg,Some(window.0),id,id,PM_REMOVE) }.as_bool());
        assert_eq!(msg.wParam.0,1);
        a.toggle_notes_icon();
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.render();
        let icon = a.rect_of(Act::Notes).unwrap();
        assert!(icon.x + icon.w <= a.rect_of(Act::Options).unwrap().x);
        assert!(store::load_config().notes_icon);
    }

    #[test]
    #[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
    fn adaptive_media_width_follows_metadata_timers_and_mute() {
        use std::time::Duration;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        for scale in [1., 1.5, 2.] {
            let window = TestWindow::new();
            let mut a = App::new(window.0, scale).unwrap();
            a.cfg.top_bar = true;
            a.cfg.buddy = 0;
            a.cfg.notices = Default::default();
            a.cfg.eq_animation = false;
            a.has_volume = true;
            a.muted = true;
            let mut track = MediaState::default();
            track.has_session = true;
            track.playing = true;
            track.title = "突然的自我".into();
            track.artist = "孙露".into();
            a.apply_media_state(track.clone());
            let (w, h) = a.target_size();
            let label = "突然的自我  ·  孙露";
            let text = a.gfx.text_width(label, &a.gfx.fonts.small);
            assert_eq!(a.media_caption().0, label);
            let gap = w - a.notes_space() - AUTO_HIDE_SPACE - 20. - 34. - 38. - text;
            assert!((9.0..=11.).contains(&gap), "caption to icon slot: {gap}");
            assert!(w - a.notes_space() < COL_MEDIA_W - 60.);
            a.sw = Spring::new(w);
            a.sh = Spring::new(h);
            a.render();
            if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
                let (stride, _, pixels) = a.gfx.snapshot();
                let (pw, ph) = ((w * scale).round() as usize, (h * scale).round() as usize);
                let mut raw = Vec::new();
                raw.extend((pw as u32).to_le_bytes());
                raw.extend((ph as u32).to_le_bytes());
                for y in 0..ph {
                    raw.extend_from_slice(&pixels[y * stride as usize * 4..][..pw * 4]);
                }
                std::fs::write(std::path::Path::new(&dir).join(
                    format!("media_compact_{}.raw", (scale * 100.) as u32)), raw).unwrap();
            }
            a.muted = false;
            assert_eq!(a.target_size().0, w - 20.);
            let caption = a.media_caption().0.as_ptr();
            track.art_gen += 1;
            a.apply_media_state(track.clone());
            assert!(a.media_caption.get().is_some());
            assert_eq!(a.media_caption().0.as_ptr(), caption);
            track.artist.clear();
            a.apply_media_state(track.clone());
            assert_eq!(a.media_caption().0, "突然的自我");
            let short = a.target_size().0;
            assert!(short < w - 20.);
            a.clock.left = Duration::from_secs(3600);
            let hour = a.target_size().0;
            a.clock.left = Duration::from_secs(3599);
            let minutes = a.target_size().0;
            assert!(hour > minutes && minutes > short);
            a.clock.left = Duration::from_secs(10);
            assert_eq!(a.target_size().0, minutes);
            a.clock.left = Duration::ZERO;
            a.timer_start = Some(Instant::now());
            a.timer_left_ms = 620_000;
            let focus = a.target_size().0;
            a.timer_left_ms = 590_000;
            assert!(a.target_size().0 < focus && focus < minutes);
            track.title = "长歌名".repeat(30);
            a.apply_media_state(track);
            assert_eq!(a.target_size().0, COL_MEDIA_W + a.notes_space());
        }
    }

    #[test]
    #[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
    fn timer_and_music_share_a_compact_notch_with_status_icons() {
        use std::time::Duration;
        assert_eq!(std::env::var_os("APPDATA"), std::env::var_os("NOCK_TEST_APPDATA"));
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let foreground = unsafe { GetForegroundWindow() };
        for scale in [1., 1.5, 2.] {
            let window = TestWindow::new();
            let mut a = App::new(window.0, scale).unwrap();
            a.cfg.top_bar = false;
            a.cfg.eq_animation = false;
            a.cfg.buddy = 0;
            a.call_since = None;
            a.mstate.has_session = true;
            a.mstate.playing = true;
            a.mstate.title = "很长的歌曲名称用于检查音乐与计时器同时显示".into();
            a.mstate.artist = "测试歌手".into();
            assert!(a.has_media());
            for (name, seconds, running) in [
                ("running", 1500, true), ("paused", 1500, false),
                ("hour", 3723, true), ("long_paused", 359999, false),
            ] {
                a.clock.left = Duration::from_secs(seconds);
                a.clock.since = running.then(Instant::now);
                let label = a.clock.label();
                let status_width = a.gfx.text_width(&label, &a.gfx.fonts.small).ceil() + 26.;
                assert!(status_width + 38. + 10. + 4. + 64. <= 296. - 38.);
                let standalone = a.gfx.text_width(&label, &a.gfx.fonts.body).ceil() + 26.;
                assert!(standalone <= COL_TIMER_W + 18. - AUTO_HIDE_SPACE);
                for auto_hide in [false, true] {
                    a.cfg.auto_hide = auto_hide;
                    let (w,h) = a.target_size();
                    assert_eq!(w, COL_MEDIA_W + a.notes_space(), "timer must not widen the music notch");
                    a.sw = Spring::new(w);
                    a.sh = Spring::new(h);
                    a.render();
                    assert_eq!(a.t_expand(), 0.);
                    if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
                        let (stride,_,pixels) = a.gfx.snapshot();
                        let (pw,ph) = ((w*scale).round() as usize,(h*scale).round() as usize);
                        let mut raw = Vec::new();
                        raw.extend((pw as u32).to_le_bytes());
                        raw.extend((ph as u32).to_le_bytes());
                        for y in 0..ph {
                            raw.extend_from_slice(&pixels[y*stride as usize*4..][..pw*4]);
                        }
                        std::fs::write(std::path::Path::new(&dir).join(
                            format!("media_timer_{name}_{}_{auto_hide}.raw", (scale*100.) as u32)),raw).unwrap();
                    }
                }
            }
            a.mstate = MediaState::default();
            assert_eq!(a.target_size().0, COL_TIMER_W + 18. + a.notes_space());
        }
        assert_eq!(unsafe { GetForegroundWindow() },foreground);
    }

    #[test]
    #[ignore = "requires Windows and isolated NOCK_TEST_APPDATA"]
    fn tools_panel_interactions() {
        use std::time::Duration;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.0).unwrap();
        a.cfg.countdown_sound = false;
        a.cfg.countdown_hold_secs = 30;
        a.cfg.auto_close = false; // synthetic clicks do not move the system cursor
        a.cfg.buddy = 0;
        a.expanded = true;
        a.page_t = 1.;
        a.sw = Spring::new(EXP_W);
        let render = |a: &mut App, page: Page, name: &str| {
            a.page = page;
            a.prev_page = page;
            a.snap_tab();
            a.sh = Spring::new(page.expanded_height());
            a.render();
            if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
                let (stride, _, buf) = a.gfx.snapshot();
                let mut out = Vec::new();
                for y in 0..a.sh.x as usize {
                    let row = y * stride as usize * 4;
                    out.extend_from_slice(&buf[row..row + (EXP_W as usize * 4)]);
                }
                std::fs::write(std::path::PathBuf::from(dir).join(format!("{name}.raw")), out).unwrap();
            }
        };
        let click = |a: &mut App, act| {
            let r = a.rect_of(act).unwrap_or_else(||panic!("missing {act:?}"));
            a.on_lbutton_down(r.cx() as i32, r.cy() as i32);
            a.on_lbutton_up(r.cx() as i32, r.cy() as i32);
            a.render();
        };
        render(&mut a, Page::Controls, "control");
        assert!(a.rect_of(Act::Capture(true)).is_some());
        assert!(a.rect_of(Act::Capture(false)).is_some());
        render(&mut a, Page::Todo, "todo");
        click(&mut a, Act::TodoSchedule);
        for c in "整理周报".encode_utf16() { a.on_char(c); }
        click(&mut a, Act::Agenda(Agenda::Repeat(2)));
        render(&mut a, Page::Todo, "schedule");
        click(&mut a, Act::Agenda(Agenda::Save));
        assert_eq!(store::load_todos()[0].schedule.repeat, 2);
        click(&mut a, Act::Agenda(Agenda::Start(300)));
        assert!(a.rect_of(Act::Agenda(Agenda::Custom)).is_none());
        click(&mut a, Act::Agenda(Agenda::Pause));
        assert!(a.clock.since.is_none() && a.clock.active());
        click(&mut a, Act::Agenda(Agenda::Pause));
        assert!(a.clock.since.is_some());
        render(&mut a, Page::Todo, "running");
        a.expanded = false;
        assert_eq!(a.target_size().0, COL_TIMER_W + 18. + a.notes_space());
        assert!(a.clock.active());
        a.expanded = true;
        click(&mut a, Act::Agenda(Agenda::Reset));
        click(&mut a, Act::Agenda(Agenda::Custom));
        a.on_char(48); // clear the default five minutes
        click(&mut a, Act::Agenda(Agenda::Field(2)));
        a.on_char(49);
        click(&mut a, Act::Agenda(Agenda::Confirm));
        assert_eq!(a.clock.left, Duration::from_secs(1));
        a.clock.since = Some(Instant::now()-Duration::from_secs(2));
        a.on_timer(agenda::CLOCK);
        assert!(a.alarm.started.is_some() && a.alarm.registered);
        assert_eq!(a.alarm.min_seconds(), 30);
        a.cfg.countdown_hold_secs = 5;
        assert_eq!(a.alarm.min_seconds(), 30);
        render(&mut a, Page::Todo, "alarm");
        assert!(a.rect_of(Act::Agenda(Agenda::Start(60))).is_none());
        assert!(a.rect_of(Act::Agenda(Agenda::Stop)).is_none());
        a.agenda(Agenda::Stop);
        assert!(a.alarm.started.is_some());
        click(&mut a, Act::Tab(Page::Media));
        assert_eq!(a.page, Page::Media);
        assert!(a.alarm.started.is_some());
        click(&mut a, Act::Tab(Page::Todo));
        a.expanded = false;
        let (w,h)=a.target_size();
        a.sw=Spring::new(w);
        a.sh=Spring::new(h);
        a.render();
        assert_eq!(a.t_expand(),0.);
        assert_eq!(h,64.);
        if let Some(dir)=std::env::var_os("PREVIEW_DIR") {
            let (stride,_,pixels)=a.gfx.snapshot();
            let mut out=Vec::new();
            out.extend((w as u32).to_le_bytes());
            out.extend((h as u32).to_le_bytes());
            for y in 0..h as usize {let at=y*stride as usize*4;out.extend_from_slice(&pixels[at..at+w as usize*4]);}
            std::fs::write(std::path::Path::new(&dir).join("alarm_notch.raw"),out).unwrap();
        }
        a.expanded = true;
        a.alarm.started = Some(Instant::now()-Duration::from_secs(31));
        render(&mut a, Page::Todo, "alarm_ready");
        click(&mut a, Act::Agenda(Agenda::Stop));
        assert!(!a.clock.active() && !a.alarm.registered);
        a.agenda(Agenda::Start(1));
        a.clock.since = Some(Instant::now()-Duration::from_secs(2));
        a.on_timer(agenda::CLOCK);
        assert_eq!(a.alarm.min_seconds(), 5);
        a.alarm.started = Some(Instant::now()-Duration::from_secs(6));
        a.agenda(Agenda::Stop);
        assert!(a.alarm.started.is_none());
        a.alarm.started = Some(Instant::now()-Duration::from_secs(61));
        a.on_timer(alarms::TICK);
        assert!(a.alarm.started.is_none());
        a.usage.rows = vec![("文件资源管理器".into(), 3780, 30), ("Edge".into(), 1820, 423)];
        a.usage.total = 5600;
        render(&mut a, Page::Usage, "usage");
        click(&mut a, Act::UsageRange(3));
        assert_eq!(a.usage.period, 3);
    }

    #[test]
    #[ignore = "requires Windows and isolated NOCK_TEST_APPDATA"]
    fn unsaved_todo_editor_stays_open_when_focus_is_lost() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.0).unwrap();
        a.cfg.auto_close = true;
        a.cfg.auto_hide = false;
        a.cfg.smart_hide = false;
        a.cfg.fs_hide = false;
        a.cfg.top_bar = false;
        a.cfg.buddy = 0;
        a.expanded = true;
        a.page = Page::Todo;
        a.begin_todo(None, false);
        for c in "待办草稿".encode_utf16() {
            a.on_char(c);
        }
        assert!(a.is_entering() && a.todo_editing());
        a.on_kill_focus();
        assert!(a.is_entering(), "unsaved todo editor must stay open");
        assert!(a.expanded && !a.can_auto_close());
        assert_eq!(String::from_utf16_lossy(a.entering.as_deref().unwrap()), "待办草稿");
        // Another window taking the foreground must not collapse the panel either.
        a.update_foreground_visibility(HWND::default());
        assert!(a.expanded && !a.hidden);
        // Explicit cancel still drops the draft and lets the panel auto-close again.
        a.finish_entry(false, false);
        assert!(!a.is_entering() && a.can_auto_close());
    }

    #[test]
    #[ignore = "requires a Windows message queue and isolated NOCK_TEST_APPDATA"]
    fn media_pause_clock_tracks_pause_and_resumes_immediately() {
        use std::time::Duration;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.0).unwrap();
        a.cfg.buddy = 0;
        a.cfg.show_seconds = true;
        a.page = Page::Media;
        let mut st = MediaState::default();
        st.has_session = true;
        st.title = "测试曲目".into();
        st.track_gen = 1;
        st.playing = true;
        a.apply_media_state(st.clone());
        let playing_width = a.target_size().0;
        assert!(playing_width < COL_MEDIA_W);
        st.playing = false;
        a.apply_media_state(st.clone());
        assert_eq!(a.target_size().0, playing_width);
        let paused = a.media_paused_at.unwrap();
        assert!(a.has_media());
        std::thread::sleep(Duration::from_millis(100));
        a.apply_media_state(st.clone());
        assert_eq!(a.media_paused_at, Some(paused));

        let mut msg = MSG::default();
        loop {
            assert!(paused.elapsed() < Duration::from_secs(7), "missing pause timer");
            if unsafe { PeekMessageW(&mut msg, Some(window.0), WM_TIMER, WM_TIMER, PM_REMOVE) }.as_bool()
                && msg.wParam.0 == T_MEDIA_PAUSE {
                a.on_timer(T_MEDIA_PAUSE);
                if !a.has_media() { break; }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(paused.elapsed() >= Duration::from_secs(5));
        assert!(a.idle_pill() && a.needs_second_ui_tick());
        assert!(a.mstate.has_track(), "expanded controls must still have a track");
        a.set_media_pause_seconds(10);
        assert!(a.has_media());
        a.set_media_pause_seconds(5);
        assert!(!a.has_media());
        a.set_media_pause_seconds(0);
        assert!(a.has_media());
        a.set_media_pause_seconds(5);
        a.apply_media_state(st.clone());
        assert!(!a.has_media());
        st.track_gen += 1;
        a.apply_media_state(st.clone());
        assert!(a.has_media() && a.media_paused_at != Some(paused));
        st.playing = true;
        a.apply_media_state(st);
        a.on_timer(T_MEDIA_PAUSE);
        assert!(a.has_media() && a.media_paused_at.is_none());
        a.apply_media_state(MediaState::default());
        assert!(a.idle_pill() && a.media_paused_at.is_none());
    }

    #[test]
    #[ignore = "requires a Windows message queue and isolated NOCK_TEST_APPDATA"]
    fn tray_click_obeys_auto_close_without_pinning() {
        use std::time::Duration;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.0).unwrap();
        a.cfg.auto_close = true;
        a.cfg.auto_hide = true;
        a.cfg.top_bar = false;
        a.cfg.reserve_space = false;
        a.cfg.fs_hide = false;
        a.cfg.smart_hide = false;
        a.page = Page::Todo;
        // Route the shell callback to this test window only during the call.
        let click = |a: &mut App| {
            use std::sync::atomic::Ordering;
            assert!(crate::APP.load(Ordering::SeqCst).is_null());
            crate::APP.store(a, Ordering::SeqCst);
            crate::on_tray(window.0, LPARAM(WM_LBUTTONUP as isize));
            crate::APP.store(std::ptr::null_mut(), Ordering::SeqCst);
            unsafe {
                SetWindowPos(window.0, None, -32000, -32000, 0, 0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
            }
        };
        let wait_leave = |a: &mut App, max_ms| {
            let start = Instant::now();
            let mut msg = MSG::default();
            while start.elapsed() < Duration::from_millis(max_ms) {
                if unsafe { PeekMessageW(&mut msg, Some(window.0), WM_TIMER, WM_TIMER, PM_REMOVE) }.as_bool()
                    && msg.wParam.0 == T_LEAVE {
                    a.on_timer(T_LEAVE);
                    return start.elapsed();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("missing auto-close timer");
        };
        click(&mut a);
        assert!(a.expanded && !a.pinned && a.peek && a.can_auto_close());
        a.update_foreground_visibility(HWND::default());
        assert!(a.expanded, "tray focus change closed the panel immediately");
        assert!(wait_leave(&mut a, 3500) >= Duration::from_millis(1500));
        assert!(!a.expanded);

        click(&mut a);
        a.on_mouse_move(20, 12);
        a.on_mouse_leave();
        wait_leave(&mut a, 1300);
        assert!(!a.expanded);

        click(&mut a);
        a.on_mouse_move(20, 12);
        a.do_act(Act::Pin, 0.0);
        a.on_mouse_leave();
        a.on_timer(T_LEAVE);
        assert!(a.expanded && a.pinned);
        click(&mut a);
        assert!(!a.expanded && !a.pinned);

        a.cfg.auto_hide = false;
        click(&mut a);
        assert!(a.expanded && !a.pinned && !a.peek);
        a.tray_opened_at = Some(Instant::now() - Duration::from_millis(500));
        a.update_foreground_visibility(HWND::default());
        assert!(!a.expanded, "another foreground window should close an unattended panel");

        click(&mut a);
        a.on_mouse_move(20, 12);
        assert!(a.tray_opened_at.is_none());
        a.on_mouse_leave();
        wait_leave(&mut a, 1300);
        assert!(!a.expanded);

        a.cfg.auto_close = false;
        click(&mut a);
        a.on_mouse_leave();
        a.on_timer(T_LEAVE);
        assert!(a.expanded && !a.pinned);
        click(&mut a);
        a.cfg.auto_close = true;
        crate::shortcuts::Command::Panel.run(&mut a);
        assert!(a.expanded && a.pinned);
        crate::shortcuts::Command::Panel.run(&mut a);
        assert!(!a.expanded && !a.pinned);
    }

    #[test]
    #[ignore = "requires Windows network counters and isolated NOCK_TEST_APPDATA"]
    fn network_sampling_follows_card_not_panel() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let window = TestWindow::new();
        let mut a = App::new(window.0, 1.0).unwrap();
        a.cfg.show_seconds = false;
        a.expanded = false;
        a.sync_timers();
        assert!(a.sec_on && !a.needs_second_ui_tick());
        let wait_for_sample = |a: &mut App| {
            let deadline = Instant::now() + std::time::Duration::from_secs(4);
            let mut msg = MSG::default();
            while Instant::now() < deadline {
                if unsafe { PeekMessageW(&mut msg, Some(window.0), WM_TIMER, WM_TIMER, PM_REMOVE) }.as_bool()
                    && msg.wParam.0 == T_SEC
                {
                    a.on_timer(T_SEC);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("no network timer tick");
        };
        wait_for_sample(&mut a);
        let rate = a.traffic.rate.expect("sampled while collapsed");
        assert!(a.stat_hist.is_empty());
        a.expanded = true;
        a.select_page(Page::Stats);
        assert_eq!(a.traffic.rate, Some(rate));
        a.select_page(Page::Todo);
        a.expanded = false;
        a.hidden = true;
        a.sync_timers();
        assert_eq!(a.traffic.rate, Some(rate));
        a.traffic.rate = None;
        wait_for_sample(&mut a);
        let latest = a.traffic.rate.expect("refreshed while hidden");
        a.hidden = false;
        a.expanded = true;
        a.select_page(Page::Stats);
        assert_eq!(a.traffic.rate, Some(latest));
        a.do_act(Act::StatusCard(30), 0.0);
        a.on_timer(T_SEC);
        assert!(a.traffic.rate.is_none());
        assert_eq!(a.stat_hist.len(), 1);
        a.expanded = false;
        a.sync_timers();
        assert!(!a.sec_on);
        a.do_act(Act::StatusCard(30), 0.0);
        assert!(a.sec_on && a.traffic.rate.is_none());
        wait_for_sample(&mut a);
        assert!(a.traffic.rate.is_some());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn paste_and_context_targets_cover_all_windows_editors() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };

        let window = TestWindow::new();
        let popup = TestWindow::new();
        let mut app = App::new(window.0, 1.0).unwrap();
        let show_page = |app: &mut App, page: Page| {
            app.finish_entry(false, false);
            app.page = page;
            app.prev_page = page;
            app.page_t = 1.0;
            app.expanded = true;
            app.sw = Spring::new(EXP_W);
            app.sh = Spring::new(page.expanded_height());
            app.render();
        };
        let right_click = |app: &mut App, act: Act| {
            let rect = app.rect_of(act).unwrap();
            let mut mouse = POINT {
                x: (rect.cx() * app.scale).round() as i32,
                y: (rect.cy() * app.scale).round() as i32,
            };
            assert!(unsafe { ClientToScreen(window.0, &mut mouse).as_bool() });
            assert!(app.editor_menu_point(window.0, Some(mouse)).is_some());
        };

        show_page(&mut app, Page::Todo);
        assert!(app.editor_menu_point(window.0, None).is_none());
        app.do_act(Act::TodoAdd, 0.0);
        app.render();
        right_click(&mut app, Act::TextEntry);
        assert!(app.editor_menu_point(window.0, None).is_some());
        app.paste_editor_text(window.0, "新增😀待办\r\n第二行");
        assert!(store::load_todos().is_empty());
        app.on_char(0x0d);
        assert_eq!(store::load_todos()[0].text, "新增😀待办");

        app.set_expanded(false);
        app.quick_capture();
        app.paste_editor_text(window.0, "快捷键新建");
        app.on_char(0x0d);
        assert_eq!(store::load_todos()[0].text, "快捷键新建");
        assert_eq!(store::load_todos()[1].text, "新增😀待办");

        for (page, search) in [(Page::Clipboard, Act::ClipSearch), (Page::Shelf, Act::ShelfSearch), (Page::Apps, Act::AppSearch)] {
            app.picking = page == Page::Apps;
            show_page(&mut app, page);
            // A right click on an inactive search box can also select Paste.
            right_click(&mut app, search);
            assert!(app.is_entering());
            right_click(&mut app, Act::TextEntry);
            app.paste_editor_text(window.0, "项目😀");
            let filter = match page {
                Page::Clipboard => &app.clip_filter,
                Page::Shelf => &app.shelf_filter,
                _ => &app.app_filter,
            };
            assert_eq!(filter, "项目😀", "{page:?}");
        }

        show_page(&mut app, Page::Today);
        app.do_act(Act::TimerCustom, 0.0);
        app.render();
        right_click(&mut app, Act::TextEntry);
        app.paste_editor_text(window.0, " 25 ");
        app.paste_editor_text(window.0, "abc");
        app.on_char(0x0d);
        assert_eq!(app.timer_total_s, 25 * 60);
        app.do_act(Act::TimerReset, 0.0);

        show_page(&mut app, Page::Apps);
        app.picking = false;
        app.do_act(Act::AddHotkey, 0.0);
        app.render();
        right_click(&mut app, Act::HotkeyField(1));
        app.paste_editor_text(window.0, "图标名称");
        right_click(&mut app, Act::HotkeyField(0));
        app.paste_editor_text(window.0, "Ctrl+Alt+K");
        let form = app.hotkey_editor.as_ref().unwrap();
        assert_eq!(String::from_utf16(&form.fields[0]).unwrap(), "Ctrl+Alt+K");
        assert_eq!(String::from_utf16(&form.fields[1]).unwrap(), "图标名称");
        app.finish_entry(false, false);

        app.pop = crate::pop::Pop::new(popup.0, app.scale);
        app.pop.as_mut().unwrap().kind = Some(crate::bar::BarAct::Wifi);
        app.radios.wifi = Some(true);
        app.pw = Some(crate::pop::PwEntry {
            ssid: "测试网络".into(), auth: String::new(), buf: Vec::new(), show: false, cursor: None,
        });
        app.render_pop();
        let anchor = app.editor_menu_point(popup.0, None).unwrap();
        let click = POINT { x: anchor.x, y: anchor.y - 10 };
        assert!(app.editor_menu_point(popup.0, Some(click)).is_some());
        app.paste_editor_text(popup.0, " test Wi-Fi password ");
        let password = app.pw.as_ref().unwrap();
        assert_eq!(String::from_utf16(&password.buf).unwrap(), " test Wi-Fi password ");
        assert!(!password.show);
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn todo_tab_preserves_tasks_quick_capture_and_focus() {
        let test_profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&test_profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        store::save_todos(&[Todo { schedule: Default::default(), done: false, text: "已有任务".into() }]);
        let mut app = App::new(HWND::default(), 1.0).unwrap();

        // The old visibility settings still refer to the same tabs.
        app.cfg.hidden_tabs = (1 << 2) | (1 << 6);
        assert!(!Page::Today.visible(app.cfg.hidden_tabs));
        assert!(!Page::Apps.visible(app.cfg.hidden_tabs));
        assert!(Page::Todo.visible(app.cfg.hidden_tabs));
        app.toggle_tab(Page::Today);

        app.quick_capture();
        assert_eq!(app.page, Page::Todo);
        assert!(app.is_entering());
        for c in "新增任务".encode_utf16() {
            app.on_char(c);
        }
        app.on_char(0x0d);
        assert!(!app.expanded);
        let tasks = store::load_todos();
        assert_eq!(tasks.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["新增任务", "已有任务"]);

        app.set_expanded(true);
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(app.page.expanded_height());
        app.render();
        let focus = app.rect_of(Act::TodoFocus(1)).unwrap();
        assert!(app.rect_of(Act::TimerToggle).is_none());
        app.on_lbutton_down(focus.cx().round() as i32, focus.cy().round() as i32);
        assert_eq!(app.page, Page::Today);
        assert!(app.timer_running());
        assert_eq!(app.timer_task(), Some("已有任务"));
        app.render();
        assert!(app.rect_of(Act::TimerToggle).is_some());
        assert!(app.rect_of(Act::TodoAdd).is_none());
        app.do_act(Act::TodoDel(1), 0.0);
        assert_eq!(app.timer_task(), None);
        assert!(app.timer_running());
        app.do_act(Act::TimerReset, 0.0);
        assert_eq!(app.timer_task(), None);
        assert!(!app.timer_running());
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn shelf_clipboard_row_actions() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(TALL_EXP_H);
        a.page = Page::Shelf;
        a.snap_tab();
        let click = |a: &mut App, act: Act| {
            a.render();
            let r = a.rect_of(act).expect("visible action");
            assert_eq!(a.hit_at(r.cx(), r.cy()), Some(act));
            let (x, y) = (r.cx() as i32, r.cy() as i32);
            a.on_lbutton_down(x, y);
            a.on_lbutton_up(x, y);
            assert!(a.expanded);
            (x, y)
        };

        let paths: Vec<_> = (0..3).map(|i| {
            let p = Path::new(&profile).join(format!("文件{i}.txt"));
            std::fs::write(&p, "test").unwrap();
            p.to_string_lossy().into_owned()
        }).collect();
        assert!(a.shelf_add(paths.clone()));
        for list in [false, true] {
            a.cfg.shelf_list_view = list;
            a.load_shelf_icons();
            a.render();
            if !list {
                let pin = a.rect_of(Act::ShelfPin(2)).unwrap();
                let tile = a.rect_of(Act::ShelfItem(2)).unwrap();
                let remove = a.rect_of(Act::ShelfDel(2)).unwrap();
                assert!(pin.cx() > tile.cx() && pin.cy() > tile.cy());
                assert!(remove.cy() < tile.cy() && remove.cx() > tile.cx());
            }
            click(&mut a, Act::ShelfPin(2));
            assert_eq!(a.shelf_indices().next(), Some(2));
            assert!(a.shelf_pins.contains(&paths[2]));
            a.shelf_selection = vec![0, 2];
            let (x, y) = click(&mut a, Act::ShelfDel(2));
            a.render();
            a.on_lbutton_double_click(x, y);
            assert_eq!(a.shelf, &paths[..2]);
            assert!(Path::new(&paths[2]).is_file());
            a.do_act(Act::ShelfUndo, 0.0);
            assert_eq!(a.shelf, paths);
            assert!(a.shelf_pins.contains(&paths[2]));
            click(&mut a, Act::ShelfPin(2));
            assert!(a.shelf_pins.is_empty());
        }

        a.page = Page::Clipboard;
        a.snap_tab();
        a.pins = vec!["保留".into(), "项目资料".into()];
        a.clips = vec!["其他".into(), "项目计划".into(), "项目任务".into()];
        a.clip_filter = "项目".into();
        let (x, y) = click(&mut a, Act::ClipDel(0));
        a.render();
        a.on_lbutton_double_click(x, y);
        assert_eq!(store::load_pins(), ["保留"]);
        assert_eq!(a.clips, ["其他", "项目计划", "项目任务"]);
        click(&mut a, Act::ClipDel(1));
        assert_eq!(a.clips, ["其他", "项目计划"]);
        click(&mut a, Act::ClipPin(0));
        assert_eq!(store::load_pins(), ["项目计划", "保留"]);
        click(&mut a, Act::ClipPin(0));
        assert_eq!(store::load_pins(), ["保留"]);
        a.clip_filter.clear();
        a.clips = (0..CLIP_ROWS).map(|i| i.to_string()).collect();
        a.clip_scroll = 1;
        click(&mut a, Act::ClipDel(CLIP_ROWS));
        assert_eq!(a.clip_scroll, 0);
        assert_eq!(a.clips.len(), CLIP_ROWS - 1);
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn shelf_selection_shortcuts_and_open_mode() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let paths: Vec<String> = (0..3).map(|i| {
            let path = std::path::Path::new(&profile).join(format!("待暂存{i}.txt"));
            std::fs::write(&path, "file").unwrap();
            path.to_string_lossy().into_owned()
        }).collect();
        assert!(app.shelf_add(paths.clone()));
        assert!(!app.shelf_add(paths.clone()));
        assert_eq!(store::load_shelf(), paths);

        app.select_shelf_item(0, false, false);
        app.select_shelf_item(2, true, false);
        assert_eq!(app.selected_paths(), [paths[0].clone(), paths[2].clone()]);
        app.select_shelf_item(1, false, true);
        assert_eq!(app.selected_paths(), [paths[1].clone(), paths[2].clone()]);

        app.page = Page::Shelf;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(TALL_EXP_H);
        app.cfg.auto_hide = true;
        app.cfg.top_bar = true;
        app.cfg.auto_close = false;
        app.peek = true;
        app.update_foreground_visibility(unsafe { GetDesktopWindow() });
        app.do_act(Act::Tab(Page::Shelf), 0.0);
        app.update_foreground_visibility(app.hwnd);
        assert!(app.peek && app.fs_hidden && !app.hidden);
        assert!(app.panel_prev_fg.is_some());
        app.render();
        let first = app.rect_of(Act::ShelfItem(0)).unwrap();
        let second = app.rect_of(Act::ShelfItem(1)).unwrap();
        let third = app.rect_of(Act::ShelfItem(2)).unwrap();
        let blank = ((first.x - 5.0).round() as i32, (first.y - 2.0).round() as i32);
        let end = (second.cx().round() as i32, second.cy().round() as i32);
        app.on_lbutton_down(blank.0, blank.1);
        app.on_mouse_move(end.0, end.1);
        assert!(app.shelf_selection_box().is_some());
        assert_eq!(app.selected_paths(), [paths[0].clone(), paths[1].clone()]);
        app.on_lbutton_up(end.0, end.1);
        assert!(app.shelf_selection_box().is_none());
        assert_eq!(app.shelf_anchor, Some(0));

        app.begin_shelf_box(third.x + third.w + 5.0, third.y - 2.0, true);
        app.on_mouse_move(third.cx().round() as i32, third.cy().round() as i32);
        assert_eq!(app.selected_paths(), paths);
        assert!(app.on_shelf_key(VK_ESCAPE.0));
        assert!(app.shelf_selection_box().is_none());
        assert_eq!(app.selected_paths(), [paths[0].clone(), paths[1].clone()]);
        app.on_lbutton_down(blank.0, blank.1);
        app.on_lbutton_up(blank.0, blank.1);
        assert!(app.shelf_selection.is_empty());

        assert!(app.shelf_key(0x41, true));
        assert_eq!(app.selected_paths(), paths);
        assert!(app.shelf_key(VK_DELETE.0, false));
        assert!(store::load_shelf().is_empty());
        assert!(paths.iter().all(|p| std::path::Path::new(p).is_file()));

        app.render();
        let mode = app.rect_of(Act::ShelfOpenMode).unwrap();
        assert!(mode.x < EXP_W / 4.0 && mode.y > TALL_EXP_H * 0.85);
        assert!(mode.y + mode.h < TALL_EXP_H);
        app.do_act(Act::ShelfOpenMode, mode.cx());
        assert!(store::load_config().shelf_double_click);

        let add = app.rect_of(Act::ShelfAdd).unwrap();
        let paths: Vec<_> = (0..21).map(|i| {
            let path = std::path::Path::new(&profile).join(format!("滚动测试{i}.txt"));
            std::fs::write(&path, "file").unwrap();
            path.to_string_lossy().into_owned()
        }).collect();
        let last = paths.len() - 1;
        assert!(app.shelf_add(paths.clone()));
        app.render();
        assert_eq!(store::load_shelf(), paths);
        assert_eq!(app.shelf_row, 2);
        assert!(app.rect_of(Act::ShelfItem(last)).is_some());
        assert!(app.rect_of(Act::ShelfItem(0)).is_none());
        assert_eq!(app.rect_of(Act::ShelfAdd), Some(add));
        assert_eq!(app.rect_of(Act::ShelfOpenMode), Some(mode));

        app.on_wheel(240, 0, 170);
        assert_eq!(app.shelf_row, 0);
        assert!(app.rect_of(Act::ShelfItem(0)).is_some());
        assert!(app.rect_of(Act::ShelfItem(last)).is_none());

        let track = app.rect_of(Act::ShelfScroll).unwrap();
        let x = track.cx().round() as i32;
        let bottom = (track.y + track.h).round() as i32;
        app.on_lbutton_down(x, (track.y + 2.0).round() as i32);
        app.on_mouse_move(x, bottom);
        app.on_lbutton_up(x, bottom);
        assert_eq!(app.shelf_row, 2);
        assert!(app.rect_of(Act::ShelfItem(last)).is_some());
        assert_eq!(app.rect_of(Act::ShelfAdd), Some(add));
        assert_eq!(app.rect_of(Act::ShelfOpenMode), Some(mode));

        assert!(app.shelf_key(0x41, true));
        assert_eq!(app.selected_paths(), paths);
        let first = app.shelf_start();
        let tile = app.rect_of(Act::ShelfItem(first)).unwrap();
        let list = app.rect_of(Act::ShelfListView(true)).unwrap();
        app.on_lbutton_down(list.cx() as i32, list.cy() as i32);
        app.on_lbutton_up(list.cx() as i32, list.cy() as i32);
        assert!(store::load_config().shelf_list_view);
        assert_eq!(app.shelf_start(), first);
        assert_eq!(app.selected_paths(), paths);
        let row = app.rect_of(Act::ShelfItem(first)).unwrap();
        let next = app.rect_of(Act::ShelfItem(first + 1)).unwrap();
        assert!(row.w > tile.w && row.h < tile.h);
        assert_eq!(row.x, next.x);
        assert_eq!(row.h, 28.0);
        assert_eq!(next.y - row.y, 31.0);
        assert_eq!(app.rect_of(Act::ShelfAdd), Some(add));
        assert_eq!(app.rect_of(Act::ShelfOpenMode), Some(mode));

        app.on_wheel(-120 * app.max_shelf_row() as i32, 0, 170);
        assert!(app.rect_of(Act::ShelfItem(last)).is_some());
        let first = app.shelf_start();
        let row = app.rect_of(Act::ShelfItem(first)).unwrap();
        let next = app.rect_of(Act::ShelfItem(first + 1)).unwrap();
        let start = ((row.x - 5.0) as i32, (row.y - 2.0) as i32);
        let end = (next.cx() as i32, next.cy() as i32);
        app.on_lbutton_down(start.0, start.1);
        app.on_mouse_move(end.0, end.1);
        app.on_lbutton_up(end.0, end.1);
        assert_eq!(app.selected_paths(), paths[first..first + 2]);
        let icons = app.rect_of(Act::ShelfListView(false)).unwrap();
        app.on_lbutton_down(icons.cx() as i32, icons.cy() as i32);
        app.on_lbutton_up(icons.cx() as i32, icons.cy() as i32);
        assert!(!store::load_config().shelf_list_view);
        assert_eq!(app.selected_paths(), paths[first..first + 2]);

        app.do_act(Act::ShelfClear, 0.0);
        app.render();
        assert_eq!(app.shelf_row, 0);
        assert!(app.rect_of(Act::ShelfScroll).is_none());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn shelf_folder_navigation_search_and_clear_preserve_disk_files() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let document = Path::new(&profile).join("项目资料").join("需求清单.txt");
        let folder = document.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(&document, "test").unwrap();
        let pinned = folder.to_string_lossy().into_owned();

        let mut a = App::new(HWND::default(), 1.0).unwrap();
        assert!(a.shelf_add(vec![pinned.clone()]));
        a.page = Page::Shelf;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(TALL_EXP_H);
        a.render();
        a.do_act(Act::ShelfSearch, 0.0);
        for ch in "XMZL\r".encode_utf16() { a.on_char(ch); }
        assert_eq!(a.shelf_visible_count(), 1);
        let item = a.rect_of(Act::ShelfItem(0)).unwrap();
        a.on_lbutton_down(item.cx() as i32, item.cy() as i32);
        a.on_lbutton_up(item.cx() as i32, item.cy() as i32);
        assert_eq!(a.shelf_folders.last().map(PathBuf::as_path), Some(folder));
        for _ in 0..100 {
            a.on_shelf_folder_ready();
            if !a.shelf_folder_loading() { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(a.shelf_visible_count(), 1);
        assert_eq!(a.shelf_filter, "");
        a.set_shelf_filter("xqqd".into());
        assert_eq!(a.shelf_visible_count(), 1);
        a.render();
        assert!(a.rect_of(Act::ShelfClear).is_none());
        assert!(a.rect_of(Act::ShelfItem(0)).is_some());
        assert!(a.rect_of(Act::ShelfPin(0)).is_none());
        assert!(a.rect_of(Act::ShelfDel(0)).is_none());
        a.select_shelf_item(0, false, false);
        let wait_for = |app: &mut App, target: &Path, present: bool| {
            let deadline = Instant::now() + std::time::Duration::from_secs(3);
            loop {
                app.on_shelf_folder_ready();
                if app.shelf_entries().iter().any(|p| Path::new(p) == target) == present { break; }
                assert!(Instant::now() < deadline, "directory update timed out: {target:?}");
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        };
        let added = folder.join("001-xqqd.txt");
        std::fs::write(&added, "new file").unwrap();
        wait_for(&mut a, &added, true);
        assert_eq!(a.shelf_filter, "xqqd");
        assert_eq!(a.shelf_visible_count(), 2);
        assert_eq!(a.shelf_anchor, Some(1));
        assert_eq!(a.selected_paths(), [document.to_string_lossy()]);
        a.cfg.shelf_order = 3;
        a.update_shelf_matches();
        assert_eq!(a.shelf_matches.as_deref(), Some(&[0, 1][..]));
        std::fs::write(&document, "updated and larger").unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while a.shelf_matches.as_deref() != Some(&[1, 0][..]) {
            a.on_shelf_folder_ready();
            assert!(Instant::now() < deadline, "size sorting did not update");
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(a.selected_paths(), [document.to_string_lossy()]);
        let renamed = folder.join("renamed.txt");
        std::fs::rename(&added, &renamed).unwrap();
        wait_for(&mut a, &renamed, true);
        assert_eq!(a.shelf_visible_count(), 1);
        std::fs::remove_file(&renamed).unwrap();
        wait_for(&mut a, &renamed, false);
        assert_eq!(a.shelf_selection, [0]);
        assert_eq!(a.shelf_anchor, Some(0));
        assert!(a.shelf_key(0x41, true));
        assert!(a.shelf_key(VK_DELETE.0, false));
        assert!(document.is_file());
        assert_eq!(store::load_shelf(), [pinned]);
        a.do_act(Act::ShelfBack, 0.0);
        assert!(a.shelf_folders.is_empty());
        a.do_act(Act::ShelfClear, 0.0);
        assert!(store::load_shelf().is_empty());
        assert!(document.is_file());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated APPDATA"]
    fn shelf_tab_switch_keeps_focus_with_auto_hide_enabled() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        a.cfg.auto_hide = true;
        a.page = Page::Shelf;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(TALL_EXP_H);
        a.panel_prev_fg = Some(HWND::default());
        assert_eq!(a.target_size(), (EXP_W, TALL_EXP_H));

        for next in [Page::Controls, Page::Apps, Page::Stats, Page::Clipboard, Page::Todo, Page::Shelf] {
            a.do_act(Act::Tab(next), 0.0);
            assert!(a.expanded);
            assert!(!a.hidden);
            assert_eq!(a.page, next);
            assert!(a.panel_prev_fg.is_some());
            assert_eq!(a.target_size(), (EXP_W, TALL_EXP_H));
        }
        a.do_act(Act::Tab(Page::Media), 0.0);
        assert_eq!(a.target_size(), (EXP_W, EXP_H));
        assert!(a.expanded && !a.hidden);
        a.set_expanded(false);
        assert!(a.panel_prev_fg.is_none());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn grouped_controls_preserve_visibility_and_group_reordering() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        app.page = Page::Controls;
        app.prev_page = Page::Controls;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(Page::Controls.expanded_height());
        app.cfg.control_order = CONTROL_CARDS.to_vec();
        app.cfg.hidden_tabs = (1 << Page::Today as u8) | (1 << Page::Game as u8) | (1 << Page::Power as u8);
        app.controls.loaded = true;
        app.controls.mic = controls::MicState::Live;
        if let Some(window) = &mut app.controls.window { window.title = "ChatGPT".into(); }
        app.controls.outputs = vec![controls::Device { id: "output".into(), name: "扬声器 (Realtek High Definition Audio)".into(), selected: true }];
        app.controls.inputs = vec![controls::Device { id: "input".into(), name: "麦克风 (Realtek High Definition Audio)".into(), selected: true }];
        app.recycle_available = Some(true);
        app.snap_tab();
        app.render();
        panel_layout_tests::snapshot(&app, "controls-default");
        assert_eq!(app.target_size().1, Page::Todo.expanded_height());
        let output = app.rect_of(Act::ControlCard(ControlCard::AudioOutput)).unwrap();
        let mic = app.rect_of(Act::ControlCard(ControlCard::Microphone)).unwrap();
        let mute = app.rect_of(Act::MicrophoneMute).unwrap();
        assert!(output.x < mic.x && output.y == mic.y);
        assert!(mic.x + mic.w <= mute.x);
        assert!(app.rect_of(Act::ExtractText).is_none());
        use crate::shortcuts::{Command as KeyCommand, Keys};
        app.cfg.shortcuts.load("shortcut_region", "Alt+A");
        assert!(app.control_shortcut(Act::Capture(false)).is_none());
        app.cfg.shortcuts = Keys::preview(&[
            (KeyCommand::Region, "Alt+A"), (KeyCommand::Screen, "Ctrl+Alt+S"),
            (KeyCommand::Ocr, "Ctrl+Alt+Q"), (KeyCommand::Tab(Page::Controls), "Alt+C"),
            (KeyCommand::Options, "Alt+O"),
            (KeyCommand::Topmost, "Ctrl+Shift+F20"), (KeyCommand::ArrangeDesktop, "Ctrl+Shift+F21"),
        ]);
        assert!(app.control_shortcut(Act::ExtractText).is_none());
        app.cfg.ocr_ready = true;
        app.render();
        panel_layout_tests::snapshot(&app, "controls-shortcuts");
        for (act, label) in [
            (Act::Capture(false), "Alt+A"), (Act::Capture(true), "Ctrl+Alt+S"),
            (Act::ExtractText, "Ctrl+Alt+Q"), (Act::Options, "Alt+O"),
            (Act::Tab(Page::Controls), "Alt+C"),
            (Act::ControlCard(ControlCard::Topmost), "Ctrl+Shift+F20"),
            (Act::ControlCard(ControlCard::Desktop), "Ctrl+Shift+F21"),
        ] {
            assert_eq!(app.control_shortcut(act).as_deref(), Some(label));
            if act == Act::ControlCard(ControlCard::Topmost) {
                assert!(app.panel_tip_shortcut(act).is_none());
            } else {
                assert_eq!(app.panel_tip_shortcut(act).as_deref(), Some(label));
            }
        }
        for (card, tip) in [
            (ControlCard::ShowDesktop, Some("Win+M")), (ControlCard::Settings, Some("Win+I")),
            (ControlCard::Display, None), (ControlCard::Network, None),
            (ControlCard::Power, None), (ControlCard::Installed, None),
        ] {
            let act = Act::ControlCard(card);
            app.hot = Some(act);
            assert_eq!(app.panel_tip_text(), tip);
            assert!(app.control_shortcut(act).is_none());
        }
        app.hot = None;
        let region = app.rect_of(Act::Capture(false)).unwrap();
        let full = app.rect_of(Act::Capture(true)).unwrap();
        let desktop = app.rect_of(Act::ControlCard(ControlCard::ShowDesktop)).unwrap();
        let extract = app.rect_of(Act::ExtractText).unwrap();
        assert!(region.x + region.w <= full.x && full.x + full.w <= extract.x);
        assert!(extract.x + extract.w <= desktop.x && extract.y == desktop.y);
        assert!(region.w > 100. && full.w == region.w && extract.w == full.w);
        assert_eq!(app.hit_at(extract.cx(), extract.cy()), Some(Act::ExtractText));
        assert!(app.rect_of(Act::ControlCard(ControlCard::Sound)).is_none());
        let links_y = app.rect_of(Act::ControlCard(ControlCard::Display)).unwrap().y;
        for card in [ControlCard::Display, ControlCard::Network, ControlCard::Power, ControlCard::Installed, ControlCard::Settings] {
            let r = app.rect_of(Act::ControlCard(card)).unwrap();
            assert!(r.y == links_y && r.y > desktop.y && r.y + r.h < TALL_EXP_H);
            assert_eq!(app.hit_at(r.cx(), r.cy()), Some(Act::ControlCard(card)));
        }
        // Move the capture group through each slot. Both rows must remain usable.
        for offset in 1..5 {
            app.cfg.control_order[2..7].rotate_right(1);
            app.render();
            if offset == 2 { panel_layout_tests::snapshot(&app, "controls-reordered"); }
            if offset == 3 { panel_layout_tests::snapshot(&app, "controls-narrow"); }
            for hit in app.hits.iter().filter(|h| matches!(h.act,
                Act::Capture(_) | Act::ExtractText | Act::ControlCard(_) | Act::RecycleOpen)) {
                assert_eq!(app.hit_at(hit.r.cx(), hit.r.cy()), Some(hit.act));
                assert!(hit.r.x >= 19.9 && hit.r.x + hit.r.w <= EXP_W - 19.9);
            }
        }
        app.cfg.control_order = CONTROL_CARDS.to_vec();
        app.cfg.shortcuts = Keys::default();
        app.render();
        assert!(app.control_shortcut(Act::ExtractText).is_none());
        assert_eq!(app.rect_of(Act::ExtractText).unwrap().cx(), extract.cx());
        panel_layout_tests::snapshot(&app, "controls-ocr");
        app.recycle_available = Some(false);
        app.render();
        assert!(app.rect_of(Act::ControlCard(ControlCard::Recycle)).is_none());
        let open = app.rect_of(Act::RecycleOpen).expect("corner icon opens the Recycle Bin");
        assert_eq!(app.hit_at(open.cx(), open.cy()), Some(Act::RecycleOpen));
        let click = |app: &mut App, act| {
            let r = app.rect_of(act).unwrap();
            app.on_lbutton_down(r.cx() as i32, r.cy() as i32);
            app.on_lbutton_up(r.cx() as i32, r.cy() as i32);
            app.render();
        };
        click(&mut app, Act::ControlSettings);
        panel_layout_tests::snapshot(&app, "controls-edit");
        app.hot = Some(Act::ControlCard(ControlCard::Settings));
        assert!(app.panel_tip_text().is_none());
        app.hot = None;
        assert!(app.rect_of(Act::ControlCard(ControlCard::Recycle)).is_some());
        assert!(app.rect_of(Act::MicrophoneMute).is_none());
        let outside: Vec<_> = app.cfg.control_order.iter().copied().filter(|c| c.group() != Some(controls::Group::Window)).collect();
        let from = app.rect_of(Act::ControlGrip(ControlCard::Screenshot)).unwrap();
        let to = app.rect_of(Act::ControlCard(ControlCard::Topmost)).unwrap();
        assert!(from.x < to.x);
        app.on_lbutton_down(from.cx() as i32, from.cy() as i32);
        app.on_mouse_move(to.cx() as i32, to.cy() as i32);
        app.on_lbutton_up(to.cx() as i32, to.cy() as i32);
        let saved = store::load_config();
        assert_eq!(saved.control_order.iter().copied().filter(|c| c.group() == Some(controls::Group::Window)).collect::<Vec<_>>(),
            [ControlCard::ShowDesktop, ControlCard::Topmost, ControlCard::Screenshot, ControlCard::Desktop, ControlCard::Recycle]);
        assert_eq!(app.cfg.control_order.iter().copied().filter(|c| c.group() != Some(controls::Group::Window)).collect::<Vec<_>>(), outside);
        let before = app.cfg.control_order.clone();
        assert!(!app.reorder_control_group(ControlCard::AudioOutput, ControlCard::Display));
        assert_eq!(app.cfg.control_order, before);
        app.render();
        click(&mut app, Act::ControlCard(ControlCard::Power));
        click(&mut app, Act::ControlSettings);
        assert!(app.rect_of(Act::ControlCard(ControlCard::Power)).is_none());
        assert!(!ControlCard::Power.visible(store::load_config().hidden_control_cards));
        click(&mut app, Act::ControlSettings);
        click(&mut app, Act::ControlReset);
        assert_eq!(store::load_config().control_order, CONTROL_CARDS);
        assert_eq!(app.cfg.hidden_control_cards, 0);
        click(&mut app, Act::ControlSettings);
        app.cfg.hidden_control_cards = u64::MAX;
        app.render();
        assert!(app.rect_of(Act::ControlSettings).is_some());
        assert!(app.rect_of(Act::Capture(false)).is_none());
        assert!(app.rect_of(Act::ExtractText).is_none());
        assert!(!app.hits.iter().any(|h| matches!(h.act, Act::ControlCard(_))));
        click(&mut app, Act::ControlSettings);
        assert_eq!(app.hits.iter().filter(|h| matches!(h.act, Act::ControlGrip(_))).count(), 12);
        drop(app);
        unsafe { windows::Win32::System::Com::CoUninitialize(); }
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn status_cards_persist_independent_visibility_and_scroll() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        a.status_disks = (2..12).map(|drive| sys::DiskSpace { drive, total: 1024, available: 512 }).collect();
        a.page = Page::Stats;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(a.page.expanded_height());
        a.render();
        assert!(a.rect_of(Act::StatusScroll).is_some());
        for id in [0, 1] {
            let act = Act::StatusOpenTaskManager(id);
            let rect = a.rect_of(act).unwrap();
            assert_eq!(a.hit_at(rect.cx(), rect.cy()), Some(act));
        }
        let first = a.rect_of(Act::StatusOpenDisk(2)).unwrap();
        assert_eq!(a.hit_at(first.cx(), first.cy()), Some(Act::StatusOpenDisk(2)));
        let memory = sys::memory_usage().unwrap();
        assert!(memory.total > 0 && memory.used <= memory.total && memory.percent <= 100);
        a.stat_mem = Some(memory);
        let default_cards = a.cfg.hidden_status_cards;
        let scroll = crate::ui::status_max_scroll(&a);
        a.cfg.hidden_status_cards = 0;
        a.render();
        let second_row = a.rect_of(Act::StatusOpenDisk(2)).unwrap();
        assert!(second_row.y > first.y && crate::ui::status_max_scroll(&a) > scroll);
        let mem = a.rect_of(Act::StatusOpenTaskManager(1)).unwrap();
        for (x, y) in [(mem.cx(), mem.cy()), (mem.x + mem.w - 19.0, mem.y + 15.0)] {
            assert_eq!(a.hit_at(x, y), Some(Act::StatusOpenTaskManager(1)));
        }
        a.scroll_status_to(usize::MAX);
        a.render();
        assert!(a.rect_of(Act::StatusOpenDisk(11)).is_some());
        a.scroll_status_to(0);
        a.cfg.hidden_status_cards = (1 << 30) | 15;
        a.render();
        assert!(a.rect_of(Act::StatusOpenDisk(2)).unwrap().y < first.y);
        assert!(a.rect_of(Act::StatusOpenTaskManager(1)).is_none());
        a.cfg.hidden_status_cards = default_cards;
        a.render();
        assert!(a.rect_of(Act::StatusOpenDisk(10)).is_none());
        a.on_wheel(-120, 0, 160);
        assert!(a.status_scroll > 0);
        let settings = a.rect_of(Act::StatusSettings).unwrap();
        assert!(settings.y > TALL_EXP_H * 0.85 && settings.y + settings.h < TALL_EXP_H);
        a.on_lbutton_down(settings.cx() as i32, settings.cy() as i32);
        a.on_lbutton_up(settings.cx() as i32, settings.cy() as i32);
        assert!(a.rect_of(Act::StatusOpenDisk(2)).is_none());
        assert!(a.rect_of(Act::StatusOpenTaskManager(0)).is_none());
        assert!(!a.status_card_visible(2));
        for id in [0, 2, 6] {
            let button = a.rect_of(Act::StatusCard(id)).unwrap();
            a.on_lbutton_down(button.cx() as i32, button.cy() as i32);
            a.on_lbutton_up(button.cx() as i32, button.cy() as i32);
        }
        assert!(a.status_card_visible(2));
        assert!(!a.status_card_visible(0));
        assert!(!a.status_card_visible(6));
        assert!(a.status_card_visible(7));
        assert_eq!(store::load_config().hidden_status_cards, (1 << 0) | (1 << 6));
        a.do_act(Act::StatusSettings, 0.0);
        a.render();
        assert!(a.rect_of(Act::StatusScroll).is_some());
        assert!(a.rect_of(Act::StatusOpenDisk(2)).is_none());
        assert!(a.rect_of(Act::StatusOpenDisk(3)).is_some());
        assert!(sys::fixed_disks().iter().all(|disk| disk.available <= disk.total));
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated APPDATA"]
    fn media_source_clicks_only_select_and_controls_use_displayed_source() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        app.media.tx = tx;
        app.page = Page::Media;
        app.prev_page = app.page;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(EXP_H);
        app.mstate.has_session = true;
        app.mstate.title = "同名曲目".into();
        app.mstate.app = "测试播放器".into();
        app.mstate.source_app_id = "nock-test-player.exe".into();
        app.mstate.source_count = 3;
        app.mstate.source_gen = 7;
        app.render();
        for act in [Act::OpenCover(7), Act::OpenSource(7)] {
            let r = app.rect_of(act).unwrap();
            assert_eq!(app.hit_at(r.cx(), r.cy()), Some(act));
            app.hot = Some(act);
            assert_eq!(app.panel_tip_text(), Some("打开当前播放器"));
            app.render();
        }
        for (act, direction) in [(Act::NextSource, true), (Act::PrevSource, false)] {
            let request = Arc::downgrade(app.pending_media_tab.insert(Arc::default()));
            let r = app.rect_of(act).unwrap();
            app.on_lbutton_down(r.cx() as i32, r.cy() as i32);
            app.on_lbutton_up(r.cx() as i32, r.cy() as i32);
            assert!(request.upgrade().is_none());
            assert!(matches!(rx.try_recv(), Ok(Cmd::SwitchSource { forward }) if forward == direction));
            assert!(app.skip.is_none() && rx.try_recv().is_err());
        }
        app.do_act(Act::Next, 0.);
        assert!(matches!(rx.try_recv(), Ok(Cmd::Next(7))));
        let mut next = app.mstate.clone();
        next.source_gen += 1;
        next.track_gen += 1;
        next.source_count = 1;
        app.pending_media_tab = Some(Arc::default());
        app.apply_media_state(next);
        assert!(app.pending_media_tab.is_none());
        assert!(app.skip.is_none());
        app.render();
        assert!(app.rect_of(Act::OpenCover(7)).is_none());
        assert!(app.rect_of(Act::OpenSource(8)).is_some());
        app.do_act(Act::OpenCover(7), 0.);
        assert!(app.expanded && rx.try_recv().is_err());
        app.do_act(Act::PrevSource, 0.);
        app.do_act(Act::PlayPause, 0.);
        assert!(matches!(rx.try_recv(), Ok(Cmd::SetPlaying { source_gen: 8, play: true, .. })));
        assert!(rx.try_recv().is_err());
        app.pending_media_tab = Some(Arc::default());
        app.on_media_tab(); // A stale notification cannot consume an unfinished request.
        assert!(app.pending_media_tab.is_some());
        app.set_expanded(false);
        assert!(app.pending_media_tab.is_none());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated APPDATA"]
    fn media_seek_uses_the_displayed_track_and_release_point() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        app.media.tx = tx;
        app.mstate.has_session = true;
        app.mstate.title = "媒体拖动测试".into();
        app.mstate.track_gen = 4;
        app.mstate.can_seek = true;
        app.mstate.dur_ticks = 1_000_000_000;
        app.media_volume = Some((0.65, false));
        app.page = Page::Media;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(EXP_H);
        app.render();
        let seek = app.rect_of(Act::Seek).unwrap();
        let y = seek.cy() as i32;
        let volume = app.rect_of(Act::MediaVolume).unwrap();
        let mute = app.rect_of(Act::MediaMute).unwrap();
        let play = app.rect_of(Act::PlayPause).unwrap();
        let prev = app.rect_of(Act::Prev).unwrap();
        let next = app.rect_of(Act::Next).unwrap();
        assert_eq!(play.cx() - prev.cx(), next.cx() - play.cx());
        assert!(next.x + next.w < mute.x);
        assert_eq!(play.cy(), mute.cy());
        assert_eq!(play.cy(), volume.cy());
        app.hot = Some(Act::MediaMute);
        assert_eq!(app.panel_tip_text(), Some("静音"));
        app.on_lbutton_down((seek.x + seek.w * 0.25).round() as i32, y);
        app.on_mouse_move((seek.x + seek.w * 0.5).round() as i32, y);
        assert!((app.seek_frac.unwrap() - 0.5).abs() < 0.005);
        app.on_lbutton_up((seek.x + seek.w * 0.75).round() as i32, y);
        let Cmd::Seek { fraction, track_gen } = rx.try_recv().unwrap() else {
            panic!("expected a seek request");
        };
        assert!((fraction - 0.75).abs() < 0.005);
        assert_eq!(track_gen, 4);
        assert!((app.mstate.progress(sys::filetime_now()).0 - 75.0).abs() < 0.5);
        assert!(app.rect_of(Act::JumpBackward).is_none());
        assert!(app.rect_of(Act::JumpForward).is_none());
        app.mstate.audiobook = Some(media::AudiobookControls { previous: true, next: true });
        app.mstate.can_prev = true;
        app.mstate.can_next = true;
        app.render();
        assert_eq!(app.rect_of(Act::Prev), Some(prev));
        assert_eq!(app.rect_of(Act::PlayPause), Some(play));
        assert_eq!(app.rect_of(Act::Next), Some(next));
        let forward = app.rect_of(Act::JumpForward).unwrap();
        assert!(prev.x + prev.w <= app.rect_of(Act::JumpBackward).unwrap().x);
        assert!(forward.x + forward.w <= next.x);
        for (act, expected, label) in [
            (Act::JumpBackward, false, "向后跳转"), (Act::JumpForward, true, "向前跳转"),
        ] {
            let button = app.rect_of(act).unwrap();
            assert!(button.x + button.w <= play.x || button.x >= play.x + play.w);
            app.hot = Some(act);
            assert_eq!(app.panel_tip_text(), Some(label));
            let x = button.cx().round() as i32;
            let y = button.cy().round() as i32;
            app.on_lbutton_down(x, y);
            app.on_lbutton_up(x, y);
            let Cmd::Jump { forward, track_gen } = rx.try_recv().unwrap() else {
                panic!("expected an audiobook jump request");
            };
            assert_eq!((forward, track_gen), (expected, 4));
            assert!(app.skip_loading().is_none());
        }
        app.do_act(Act::Next, 0.0);
        assert!(matches!(rx.try_recv().unwrap(), Cmd::Chapter { forward: true, track_gen: 4 }));
        app.mstate.audiobook = None;
        app.begin_skip(true);
        assert!(app.skip_loading().is_some());
        {
            let mut reported = app.media.state.lock().unwrap();
            *reported = app.mstate.clone();
            reported.pos_ticks += 100_000_000;
        }
        app.on_media();
        assert!(app.skip_loading().is_none());
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated APPDATA"]
    fn media_drag_keeps_edge_open_panel_visible_after_returning_focus() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let previous_window = unsafe { GetDesktopWindow() };
        app.cfg.auto_hide = true;
        app.cfg.auto_close = false;
        app.page = Page::Media;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(EXP_H);
        let rect = Rect::new(200.0, 153.0, 200.0, 20.0);

        for drag in [
            Drag::Seek { rect, track_gen: 0 },
            Drag::MediaVolume { rect, player: false },
        ] {
            // The edge has revealed the panel while another app is foreground.
            app.peek = true;
            app.update_foreground_visibility(previous_window);
            assert_eq!(app.fade_to, 1.0);
            app.start_drag(drag, rect.cx());
            assert!(app.drag_temporary_focus);
            app.update_foreground_visibility(app.hwnd);
            app.on_lbutton_up(rect.cx() as i32, rect.cy() as i32);
            assert!(app.drag.is_none() && app.panel_prev_fg.is_none());
            app.update_foreground_visibility(previous_window);
            assert!(app.expanded && !app.hidden);
            assert_eq!(app.fade_to, 1.0, "releasing the slider must not start hiding the panel");
        }

        app.set_expanded(false);
        app.peek = false;
        app.update_foreground_visibility(previous_window);
        assert_eq!(app.fade_to, 0.0);
    }

    #[test]
    #[ignore = "requires an output device and an isolated APPDATA"]
    fn media_volume_changes_its_mixer_session_only() {
        use windows::Win32::Media::Audio::*;
        use windows::Win32::System::Com::{CoCreateInstance, CoCreateGuid, CoTaskMemFree, CLSCTX_ALL};

        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let system = sys::get_volume().expect("system volume");
        let (client, mixer) = unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap();
            let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia).unwrap();
            let client: IAudioClient = dev.Activate(CLSCTX_ALL, None).unwrap();
            let format = client.GetMixFormat().unwrap();
            let id = CoCreateGuid().unwrap();
            let init = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_NOPERSIST,
                10_000_000, 0, format, Some(&id));
            CoTaskMemFree(Some(format.cast()));
            init.unwrap();
            let render: IAudioRenderClient = client.GetService().unwrap();
            let frames = client.GetBufferSize().unwrap();
            render.GetBuffer(frames).unwrap();
            render.ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32).unwrap();
            client.Start().unwrap();
            let mixer: ISimpleAudioVolume = client.GetService().unwrap();
            (client, mixer)
        };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let source = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        app.mstate.source_app_id = source.clone();
        app.mstate.has_session = true;
        app.mstate.title = "应用音量测试".into();
        app.page = Page::Media;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(EXP_H);
        for _ in 0..20 {
            app.read_media_volume();
            if app.media_volume.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        app.render();
        let mute = app.rect_of(Act::MediaMute).expect("mixer mute");
        let slider = app.rect_of(Act::MediaVolume).expect("mixer slider");
        let y = slider.cy() as i32;
        let x = (slider.x + slider.w * 0.35).round() as i32;
        app.on_lbutton_down(x, y);
        app.on_lbutton_up(x, y);
        let (level, muted) = unsafe { (mixer.GetMasterVolume().unwrap(), mixer.GetMute().unwrap().as_bool()) };
        assert!((level - 0.35).abs() < 0.02 && !muted);
        let actual_level = || unsafe { mixer.GetMasterVolume().unwrap() };
        let step = WHEEL_DELTA as i32;
        app.on_wheel(step, x, y);
        app.on_wheel(step, x, y);
        assert!((actual_level() - level - 0.10).abs() < 0.002);
        app.on_wheel(-step, mute.cx() as i32, mute.cy() as i32);
        assert!((actual_level() - level - 0.10).abs() < 0.002);
        app.on_wheel(-2 * step, x, y);
        assert!((actual_level() - level).abs() < 0.002);
        app.on_lbutton_down(mute.cx() as i32, mute.cy() as i32);
        app.on_lbutton_up(mute.cx() as i32, mute.cy() as i32);
        assert!(unsafe { mixer.GetMute() }.unwrap().as_bool());
        assert_eq!(sys::get_volume(), Some(system));

        // A source change during the drag must also prevent mouse-up from changing the next app.
        app.on_lbutton_down(x, y);
        {
            let mut state = app.media.state.lock().unwrap();
            *state = app.mstate.clone();
            state.source_app_id = "nock-test-no-such-player.exe".into();
        }
        app.on_media();
        assert!(app.drag.is_none());
        assert!(app.media_volume.is_none());
        app.on_lbutton_up(slider.x as i32, y);
        assert!((unsafe { mixer.GetMasterVolume() }.unwrap() - level).abs() < 0.02);
        assert_eq!(sys::get_volume(), Some(system));
        unsafe { client.Stop().unwrap() };
    }

    #[test]
    #[ignore = "requires an isolated Windows drawing profile"]
    fn enhanced_panels() {
        let profile=std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(),Some(&profile));
        unsafe {CoInitializeEx(None,COINIT_APARTMENTTHREADED).ok().unwrap()};
        let mut a=App::new(HWND::default(),1.).unwrap();
        a.expanded=true;
        a.sw=Spring::new(EXP_W);
        a.sh=Spring::new(TALL_EXP_H);
        let drag=|a:&mut App,from:Act,to:Act|{
            a.render();
            let start=a.rect_of(from).unwrap();
            let end=a.rect_of(to).unwrap();
            a.on_lbutton_down(start.cx() as i32,start.cy() as i32);
            a.on_mouse_move(end.cx() as i32,end.cy() as i32);
            a.on_lbutton_up(end.cx() as i32,end.cy() as i32);
        };
        a.page=Page::Apps;
        let image=std::env::current_dir().unwrap().join("assets/icon256.png").to_string_lossy().to_string();
        let entry=AppEntry{name:"在线监控".into(),target:"browser.exe".into(),args:"http://192.0.2.1:8080/".into(),icon:image.clone(),tags:Vec::new()};
        let key=AppEntry{name:"快捷键".into(),target:"hotkey:Ctrl+Alt+K".into(),args:String::new(),icon:String::new(),tags:Vec::new()};
        assert!(a.update_apps(vec![key,entry]));
        drag(&mut a,Act::Launch(0),Act::Launch(1));
        assert!(a.pending_hotkey.is_none()&&a.expanded);
        assert_eq!(store::load_apps()[0].icon,image);
        a.wait_for_icons();
        assert!(a.app_icons[0].is_some());
        a.grid_filter="zxjk".into();
        assert_eq!(a.grid_items().next().unwrap().0,0);
        a.grid_filter="zaixianjiankong".into();
        assert_eq!(a.grid_items().count(),1);
        a.app_list=Some(vec![("在线监控".into(),"id".into())]);
        a.app_filter="zxjk".into();
        assert_eq!(a.app_view().len(),1);
        a.page=Page::Todo;
        for i in 0..10 {
            a.do_act(Act::TodoAdd,0.);
            a.paste_editor_text(a.hwnd,&format!("事项 {i}"));
            a.finish_entry(true,false);
        }
        assert_eq!(store::load_todos().len(),10);
        assert_eq!(a.todo_row,0);
        assert_eq!(a.todos[0].text,"事项 9");
        assert!(a.todo_undo.is_none());
        a.todo_row=5;
        a.timer_todo=Some(6);
        a.todos[6].schedule=crate::extras::Schedule{due:1900000020,repeat:2,notified:false};
        drag(&mut a,Act::TodoEdit(6),Act::TodoEdit(8));
        assert_eq!(a.timer_task(),Some("事项 3"));
        assert_eq!(store::load_todos()[8].schedule.repeat,2);
        a.do_act(Act::TodoDel(5),0.);
        a.do_act(Act::TodoUndo,0.);
        assert_eq!(a.timer_task(),Some("事项 3"));
        a.do_act(Act::TodoToggle(7),0.);
        assert_eq!(a.todo_items().count(),9);
        a.do_act(Act::TodoExpand,0.);
        assert!(a.todo_items().last().unwrap().1.done);
        a.page=Page::Shelf;
        let paths:Vec<_>=["a.txt","b.txt","c.txt"].iter().map(|name|{
            let p=PathBuf::from(&profile).join(name);
            std::fs::write(&p,"测试文本").unwrap();
            p.to_string_lossy().into_owned()
        }).collect();
        a.shelf_add(paths.clone());
        drag(&mut a,Act::ShelfItem(0),Act::ShelfItem(2));
        assert_eq!(store::load_shelf()[2],paths[0]);
        a.shelf_pins.insert(paths[2].clone());
        a.shelf_changed();
        a.cfg.shelf_order=1;
        a.refresh_shelf();
        assert_eq!(a.shelf_indices().collect::<Vec<_>>(),[1,2,0]);
        a.select_shelf_item(1,false,false);
        a.select_shelf_item(2,false,true);
        assert_eq!(a.shelf_selection,[1,2]);
        a.do_act(Act::ShelfClear,0.);
        assert_eq!(store::load_shelf(),[paths[2].clone()]);
        a.shelf_key(0x5a,true);
        assert_eq!(a.shelf.len(),3);
        a.shelf_selection=vec![1];
        a.shelf_key(VK_SPACE.0, false);
        a.wait_for_preview();
        assert_eq!(a.preview.as_ref().unwrap().lines[0], "测试文本");
        a.preview_release(a.preview_hold.unwrap().wrapping_add(120));
        assert!(a.preview.is_some());
        a.shelf_key(VK_RIGHT.0,false);
        assert_eq!(a.shelf_selection,[2]);
        a.shelf_key(VK_LEFT.0,false);
        assert_eq!(a.shelf_selection,[1]);
        a.shelf_key(VK_SPACE.0, false);
        assert!(a.preview.is_none());
        a.shelf_key(VK_SPACE.0, false);
        a.preview_release(a.preview_hold.unwrap().wrapping_add(760));
        assert!(a.preview.is_none());
        a.shelf_key(VK_SPACE.0, false);
        assert!(a.context_menu(120, 130));
        assert!(a.preview.is_none() && a.preview_hold.is_none());
        a.shelf_key(VK_SPACE.0, false);
        a.on_kill_focus();
        assert!(a.preview.is_none() && a.preview_hold.is_none());
        a.shelf_add(vec![image.clone(),PathBuf::from(&profile).join("missing.txt").to_string_lossy().into_owned()]);
        a.shelf_selection=vec![3];
        a.shelf_key(VK_SPACE.0, false);
        assert!(a.preview.as_ref().unwrap().full);
        assert!(!a.can_auto_close());
        a.preview_release(a.preview_hold.unwrap().wrapping_add(850));
        assert!(a.preview.is_none());
        a.shelf_key(VK_SPACE.0, false);
        a.shelf_key(VK_F11.0, false);
        assert!(!a.preview.as_ref().unwrap().full);
        a.shelf_key(VK_ESCAPE.0, false);
        assert!(a.preview.is_none() && a.preview_hold.is_none());
        a.shelf_key(VK_F5.0,false);
        a.wait_for_icons();
        assert!(a.shelf_tiles.iter().any(|t|t.kind=="失效"));
        let b=App::new(HWND::default(),1.).unwrap();
        assert!(b.shelf_pins.contains(&paths[2]));
        assert_eq!(b.shelf.len(),5);
        a.cfg.use_date_pattern=true;
        a.cfg.date_pattern="yyyy年M月d日 dddd 农历".into();
        a.cfg.sync_date=true;
        a.cfg.show_seconds=true;
        a.refresh_clock();
        let cfg=store::load_config();
        assert!(cfg.use_date_pattern && cfg.sync_date && cfg.show_seconds);
        assert_eq!(cfg.date_pattern,a.cfg.date_pattern);
        assert!(a.date_width()>=a.gfx.text_width(&crate::datetime::date(&a.cfg,false),&a.gfx.fonts.small));
        a.page = Page::Stats;
        a.sync_timers();
        a.on_timer(T_SEC);
        std::thread::sleep(std::time::Duration::from_millis(130));
        a.on_timer(T_SEC);
        assert!(a.traffic.rate.is_some());
        a.do_act(Act::StatusCard(30), 0.);
        assert!(!a.status_card_visible(30));
        assert_ne!(store::load_config().hidden_status_cards & (1<<30),0);
    }

    #[test]
    #[ignore = "native rendering timing probe; requires isolated NOCK_TEST_APPDATA and does not present windows"]
    fn size_profile_render_latency() {
        use windows::Win32::System::Com::CoUninitialize;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.cfg.countdown_sound = false;
        app.cfg.eq_animation = true;
        app.mstate.has_session = true;
        app.mstate.title = "Render timing".into();
        app.mstate.artist = "Local fixture".into();
        app.mstate.playing = true;
        app.media_volume = Some((0.46, false));
        app.stats = Some((23, 61));
        app.todos = (0..24).map(|i| Todo { text: format!("测试待办 {i}"), done: i % 3 == 0, schedule: Default::default() }).collect();
        app.clips = (0..24).map(|i| format!("测试剪贴板内容 {i}")).collect();
        app.apps = (0..24).map(|i| AppEntry { name: format!("工具 {i}"), target: "hotkey:Ctrl+K".into(), args: String::new(), icon: String::new(), tags: Vec::new() }).collect();
        fn measure(app: &mut App, name: &str, w: f32, h: f32) {
            let mut times = Vec::with_capacity(128);
            for frame in 0..144 {
                app.spin_t = frame as f32 * 0.15;
                let started = Instant::now();
                app.gfx.begin(w.ceil() as i32, h.ceil() as i32).unwrap();
                let mut hits = Vec::new();
                crate::ui::draw(app, w, h, &mut hits);
                app.gfx.end().unwrap();
                std::hint::black_box(hits.len());
                if frame >= 16 { times.push(started.elapsed().as_secs_f64() * 1_000_000.); }
            }
            times.sort_by(f64::total_cmp);
            println!("BENCH {{\"case\":\"{name}\",\"p50_us\":{:.3},\"p95_us\":{:.3}}}", times[64], times[121]);
        }
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        for page in PAGES {
            app.page = page;
            app.prev_page = page;
            app.sh = Spring::new(page.expanded_height());
            app.snap_tab();
            measure(&mut app, &format!("panel-{page:?}"), EXP_W, page.expanded_height());
        }
        app.expanded = false;
        for playing in [false, true] {
            app.mstate.playing = playing;
            let (w, h) = app.target_size();
            app.sw = Spring::new(w);
            app.sh = Spring::new(h);
            measure(&mut app, if playing { "notch-playing" } else { "notch-paused" }, w, h);
        }
        drop(app);
        unsafe { CoUninitialize(); }
    }
    #[test]
    #[ignore]
    fn render_pages() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.todos = vec![
            Todo { schedule: Default::default(), done: false, text: "整理项目资料".into() },
            Todo { schedule: Default::default(), done: true, text: "发送会议纪要".into() },
            Todo { schedule: Default::default(), done: false, text: "复核本周计划".into() },
            Todo { schedule: Default::default(), done: false, text: "备份工作文件".into() },
        ];
        a.clips = vec!["https://example.com/docs".into(), "上午 11 点在 4 号会议室开会".into(), "cargo build --release".into()];
        a.pins = vec!["hello@example.com".into()];
        a.mstate.has_session = true;
        a.mstate.title = "lofi beats to study and relax".into();
        a.mstate.artist = "lofi radio".into();
        a.mstate.app = "Chrome".into();
        a.media_volume = Some((0.46, false));
        a.status_disks = sys::fixed_disks();
        a.mstate.playing = true;
        a.mstate.dur_ticks = 62 * 60 * 10_000_000 / 60;
        a.mstate.can_seek = true;
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(false);
        a.stats = Some((23, 61));
        let render = |a: &App, name: &str| {
            let height = a.page.expanded_height();
            let (pw, ph) = ((EXP_W * scale) as i32, (height * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, EXP_W, height, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            let mut out = Vec::new();
            out.extend_from_slice(&(pw as u32).to_le_bytes());
            out.extend_from_slice(&(ph as u32).to_le_bytes());
            for y in 0..ph {
                let row = (y * bw * 4) as usize;
                out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
            }
            std::fs::write(format!("{dir}/panel_{name}.raw"), out).unwrap();
        };
        let pages: Vec<(String, Page)> = PAGES.iter().map(|p| (format!("{p:?}").to_lowercase(), *p)).collect();
        for (name, page) in pages {
            a.page = page;
            a.sh = Spring::new(page.expanded_height());
            a.snap_tab();
            (a.stat_cpu, a.bar_cpu, a.bar_mem) = (23, 0.23, 0.63);
            a.stat_mem = Some(sys::MemoryUsage { percent: 63, used: 21_690_000_000, total: 34_250_000_000 });
            a.traffic.rate = Some((86 * 1024, 6 * 1024));
            render(&a, &name);
        }
        let hidden = a.cfg.hidden_status_cards;
        a.cfg.hidden_status_cards = 0;
        a.page = Page::Stats;
        a.sh = Spring::new(TALL_EXP_H);
        a.snap_tab();
        render(&a, "stats_all");
        a.cfg.hidden_status_cards = hidden;
        // Next pressed: the old track stays up with a spinner while the player loads
        a.page = Page::Media;
        a.sh = Spring::new(EXP_H);
        a.snap_tab();
        a.skip = Some(Skip { t0: Instant::now(), next: true, snap: a.mstate.clone(), art: None });
        a.spin_t = 0.3;
        render(&a, "media_loading");
        a.skip = None;
        // the shelf with files on it, and while a file is dragged over
        a.page = Page::Shelf;
        a.sh = Spring::new(TALL_EXP_H);
        a.snap_tab();
        a.shelf = ["Cargo.toml", "README.md", "docs", "src\\main.rs", "LICENSE", "src\\ui.rs", "src\\app.rs"]
            .iter()
            .map(|f| std::env::current_dir().unwrap().join(f).to_string_lossy().into_owned())
            .collect();
        a.shelf_pins.insert(a.shelf[0].clone());
        a.update_shelf_matches();
        a.cfg.shelf_list_view = false;
        a.load_shelf_icons();
        render(&a, "shelf_full");
        a.hot = Some(Act::ShelfItem(2));
        a.hover.push((Act::ShelfItem(2), 1.0));
        render(&a, "shelf_hovered");
        a.hot = None;
        a.hover.clear();
        a.cfg.shelf_list_view = true;
        a.load_shelf_icons();
        a.hover.push((Act::ShelfDel(1), 1.0));
        render(&a, "shelf_list");
        a.hover.clear();
        a.cfg.shelf_list_view = false;
        a.shelf_hover = true;
        render(&a, "shelf_drop");
        a.shelf_hover = false;
        a.shelf.clear();
        // each game while it is running
        a.page = Page::Game;
        a.sh = Spring::new(EXP_H);
        for k in 0..4 {
            a.hub.pick(k);
            a.hub.click();
            for i in 0..100 {
                let inp = crate::games::Input { x: 150.0 + (i as f32 * 3.0), y: 80.0 + (i as f32 * 0.5).sin() * 40.0, down: i % 50 < 10 };
                a.hub.step(0.016, &inp);
            }
            render(&a, &format!("play{k}"));
        }
        // the app picker: loading, then the real list from Windows with icons
        a.page = Page::Apps;
        a.sh = Spring::new(a.page.expanded_height());
        a.snap_tab();
        a.picking = true;
        a.spin_t = 1.0;
        render(&a, "apps_loading");
        sys::list_start_apps(0);
        for _ in 0..200 {
            if !sys::START_APPS.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        a.app_list = Some(sys::START_APPS.lock().unwrap().clone());
        a.ensure_picker_icons();
        render(&a, "apps_picker");
        a.app_filter = "micro".into();
        a.app_scroll = 0;
        a.ensure_picker_icons();
        render(&a, "apps_search");
        a.app_filter.clear();
        a.app_loading = true;
        a.spin_t = 0.7;
        render(&a, "apps_refreshing");
        a.app_filter = "brawl".into();
        a.picker_icons.clear();
        a.ensure_picker_icons();
        render(&a, "apps_brawl");
        a.app_loading = false;
        a.app_filter = "micro".into();
        a.picking = false;
        a.app_filter.clear();
        render(&a, "apps_grid");
        a.cfg.app_small_icons = true;
        a.load_app_icons();
        render(&a, "apps_small_icons");
        // the collapsed pill, idle and with media (cropped to the pill)
        a.expanded = false;
        a.mstate.has_session = false;
        a.sh = Spring::new(a.col_h());
        a.sw = Spring::new(COL_IDLE_W);
        a.gfx.begin((EXP_W * scale) as i32, (EXP_H * scale) as i32).unwrap();
        let mut hits = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut hits);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        let (pw, ph) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
        let mut out = Vec::new();
        out.extend_from_slice(&(pw as u32).to_le_bytes());
        out.extend_from_slice(&(ph as u32).to_le_bytes());
        for y in 0..ph {
            let row = (y * bw * 4) as usize;
            out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
        }
        std::fs::write(format!("{dir}/panel_idle.raw"), out).unwrap();
    }

    /// Draws the frames of the README demo GIF from the real UI code (no screen capture).
    /// PREVIEW_DIR=... cargo test --release preview::render_gif -- --ignored
    #[test]
    #[ignore]
    fn render_gif() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 2.0f32;
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.expanded = true;
        a.todos = vec![
            Todo { schedule: Default::default(), done: false, text: "Review the pull request".into() },
            Todo { schedule: Default::default(), done: false, text: "Reply to Sam".into() },
            Todo { schedule: Default::default(), done: true, text: "Buy groceries".into() },
        ];
        a.clips = vec![
            "https://github.com/Akhilesh-Varute/Nock".into(),
            "Standup at 10:30, room 4".into(),
            "cargo build --release".into(),
            "hello@example.com".into(),
        ];
        a.pins = vec!["C:\\Projects\\notes.txt".into()];
        a.stat_cpu = 23;
        a.stat_mem = sys::memory_usage();
        a.bar_mem = a.stat_mem.map_or(0.0, |m| m.percent as f32 / 100.0);
        a.bar_cpu = 0.23;
        a.stat_hist = (0..40).map(|i| 0.15 + 0.12 * ((i as f32) * 0.5).sin().abs() + (i as f32 % 7.0) * 0.02).collect();
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(false);
        a.stats = Some((23, 61));
        let mut list: Vec<String> = Vec::new();
        let mut n = 0;
        let mut shot = |a: &App, w: f32, h: f32, ms: u32, caption: &str| {
            let (pw, ph) = ((w * scale) as i32, (h * scale) as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, w, h, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            let mut out = Vec::new();
            out.extend_from_slice(&(pw as u32).to_le_bytes());
            out.extend_from_slice(&(ph as u32).to_le_bytes());
            for y in 0..ph {
                let row = (y * bw * 4) as usize;
                out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
            }
            std::fs::write(format!("{dir}/gif_{n:03}.raw"), out).unwrap();
            list.push(format!("{n:03}|{ms}|{caption}"));
            n += 1;
        };
        let ch = a.col_h();
        let full = |a: &mut App, page: Page| {
            a.page = page;
            a.snap_tab();
            a.expanded = true;
            a.sh = Spring::new(EXP_H);
            a.sw = Spring::new(EXP_W);
        };

        // 1. the idle pill, then it opens
        a.expanded = false;
        a.sh = Spring::new(ch);
        shot(&a, COL_IDLE_W, ch, 1400, "A quiet little clock at the top of your screen...");
        a.expanded = true;
        a.page = Page::Todo;
        for e in [0.35f32, 0.7, 0.93] {
            let (w, h) = (COL_IDLE_W + (EXP_W - COL_IDLE_W) * e, ch + (EXP_H - ch) * e);
            a.sh = Spring::new(h);
            shot(&a, w, h, 70, "A quiet little clock at the top of your screen...");
        }
        full(&mut a, Page::Todo);
        shot(&a, EXP_W, EXP_H, 1100, "...that is also your task list");

        // 2. quick add: type a task
        let text = "Ship the demo";
        for k in [0usize, 4, 8, 13] {
            a.entering = Some(text.chars().take(k).collect::<String>().encode_utf16().collect());
            shot(&a, EXP_W, EXP_H, if k == 13 { 700 } else { 380 }, "Press Ctrl+Alt+T from any app and type: a task in two seconds");
        }
        a.entering = None;
        a.todos.insert(0, Todo { schedule: Default::default(), done: false, text: text.into() });
        shot(&a, EXP_W, EXP_H, 1000, "Press Ctrl+Alt+T from any app and type: a task in two seconds");
        a.todos[1].done = true;
        shot(&a, EXP_W, EXP_H, 1000, "Tick it off when it is done");

        // 3. focus timer on that task
        full(&mut a, Page::Today);
        a.timer_todo = Some(0);
        a.timer_left_ms = 25 * 60 * 1000;
        a.timer_start = Some(Instant::now());
        shot(&a, EXP_W, EXP_H, 700, "One click starts a focus timer on a task");
        a.timer_start = None;
        a.timer_left_ms = (24 * 60 + 41) * 1000;
        a.timer_start = Some(Instant::now());
        shot(&a, EXP_W, EXP_H, 700, "One click starts a focus timer on a task");
        a.expanded = false;
        a.sh = Spring::new(ch);
        shot(&a, COL_TIMER_W, ch, 1600, "Close the panel: the countdown rides in the notch");
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        a.timer_todo = None;

        // 4. the other tabs
        full(&mut a, Page::Stats);
        shot(&a, EXP_W, EXP_H, 1000, "Live CPU, memory and battery");
        full(&mut a, Page::Clipboard);
        shot(&a, EXP_W, EXP_H, 1300, "Clipboard history with pins and search");
        full(&mut a, Page::Apps);
        a.picking = false;
        shot(&a, EXP_W, EXP_H, 900, "Pin your apps");
        full(&mut a, Page::Game);
        shot(&a, EXP_W, EXP_H, 1100, "...and a quick game for your break");
        std::fs::write(format!("{dir}/frames.txt"), list.join("\n")).unwrap();
    }

    /// Scene frames for the README demo GIF: PREVIEW_DIR=... cargo test --release preview::render_scenes -- --ignored
    #[test]
    #[ignore]
    fn render_scenes() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 3.0f32;
        let g = crate::gfx::Gfx::new((400.0 * scale) as i32, (34.0 * scale) as i32, scale).expect("gfx");
        for id in [12usize, 13, 14, 6] {
            let steps = (crate::scene::demo_len(id) * 10.0) as usize + 4;
            for k in 0..steps {
                let t = k as f32 * 0.1;
                let (pw, ph) = ((380.0 * scale) as i32, (32.0 * scale) as i32);
                g.begin(pw, ph).unwrap();
                crate::scene::demo_frame(&g, id, t, 380.0, false);
                let _ = g.end();
                let (bw, _bh, buf) = g.snapshot();
                let mut out = Vec::new();
                out.extend_from_slice(&(pw as u32).to_le_bytes());
                out.extend_from_slice(&(ph as u32).to_le_bytes());
                for y in 0..ph {
                    let row = (y * bw * 4) as usize;
                    out.extend_from_slice(&buf[row..row + (pw * 4) as usize]);
                }
                std::fs::write(format!("{dir}/s{id}_{k:03}.raw"), out).unwrap();
            }
        }
    }


    /// Real-UI pieces for the demo video: the full bar, dropdowns, every page, buddies.
    /// PREVIEW_DIR=... cargo test --release preview::render_demo_assets -- --ignored
    #[test]
    #[ignore]
    fn render_demo_assets() {
        use crate::bar::{Bar, BarAct};
        use crate::pop::Pop;
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
        let scale = 3.0f32;
        let save = |name: &str, w: i32, h: i32, stride: i32, buf: &[u8]| {
            let mut out = Vec::new();
            out.extend_from_slice(&(w as u32).to_le_bytes());
            out.extend_from_slice(&(h as u32).to_le_bytes());
            for y in 0..h {
                let row = (y * stride * 4) as usize;
                out.extend_from_slice(&buf[row..row + (w * 4) as usize]);
            }
            std::fs::write(format!("{dir}/{name}.raw"), out).unwrap();
        };
        let mut a = App::new(HWND::default(), scale).expect("app");
        a.mon = RECT { left: 0, top: 0, right: (1920.0 * scale) as i32, bottom: (1080.0 * scale) as i32 };
        a.cfg.top_bar = true;
        a.hidden = false;
        a.has_volume = true;
        a.volume = 0.62;
        a.brightness = Some(70);
        a.radios.wifi = Some(true);
        a.radios.bluetooth = Some(true);
        a.todos = vec![
            Todo { schedule: Default::default(), done: false, text: "Review the pull request".into() },
            Todo { schedule: Default::default(), done: false, text: "Reply to Sam".into() },
            Todo { schedule: Default::default(), done: true, text: "Buy groceries".into() },
        ];
        a.clips = vec![
            "https://github.com/Akhilesh-Varute/Nock".into(),
            "Standup at 10:30, room 4".into(),
            "cargo build --release".into(),
            "hello@example.com".into(),
        ];
        a.pins = vec!["C:\\Projects\\notes.txt".into()];
        a.mstate.has_session = true;
        a.mstate.title = "Midnight City".into();
        a.mstate.artist = "M83".into();
        a.mstate.app = "Spotify".into();
        a.mstate.playing = true;
        a.mstate.dur_ticks = 243 * 10_000_000;
        a.mstate.pos_ticks = 102 * 10_000_000;
        a.mstate.can_seek = true;
        a.mstate.can_prev = true;
        a.mstate.can_next = true;
        a.stat_cpu = 23;
        a.stat_mem = sys::memory_usage();
        a.bar_mem = a.stat_mem.map_or(0.0, |m| m.percent as f32 / 100.0);
        a.bar_cpu = 0.23;
        a.stat_hist = (0..40).map(|i| 0.15 + 0.12 * ((i as f32) * 0.5).sin().abs() + (i as f32 % 7.0) * 0.02).collect();
        a.stats = None;

        // ---- the bar, plain and with each icon hovered / its dropdown open
        a.bar = Bar::new(HWND::default(), a.mon.right, scale);
        {
            let b = a.bar.as_mut().unwrap();
            b.app_name = "Visual Studio Code".into();
            b.battery = Some((82, false));
        }
        for (name, hot) in [("bar_idle", None), ("bar_wifi", Some(BarAct::Wifi)), ("bar_bt", Some(BarAct::Bluetooth)), ("bar_vol", Some(BarAct::Volume)), ("bar_clock", Some(BarAct::Clock))] {
            a.bar.as_mut().unwrap().hot = hot;
            a.render_bar();
            let (bw, _bh, buf) = a.bar.as_ref().unwrap().snapshot();
            save(name, a.mon.right, (crate::bar::BAR_H * scale).round() as i32, bw, &buf);
        }
        // icon centres (logical px) so the video can aim the cursor
        let hits: Vec<String> = a
            .bar
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .map(|(r, k)| {
                let n = match k {
                    BarAct::Wifi => "wifi",
                    BarAct::Bluetooth => "bluetooth",
                    BarAct::Volume => "volume",
                    BarAct::Brightness => "brightness",
                    BarAct::Battery => "battery",
                    BarAct::Clock => "clock",
                };
                format!("\"{n}\": [{:.1}, {:.1}]", r.cx(), r.cy())
            })
            .collect();

        // ---- dropdowns
        {
            let mut w = sys::WIFI.lock().unwrap();
            w.connected = Some("Home-5G".into());
            w.nets = vec![
                sys::WifiNet { ssid: "Home-5G".into(), signal: 92, secure: true, saved: true, auth: "WPA2-Personal".into() },
                sys::WifiNet { ssid: "Office-Net".into(), signal: 78, secure: true, saved: true, auth: "WPA2-Personal".into() },
                sys::WifiNet { ssid: "Cafe Guest".into(), signal: 64, secure: false, saved: false, auth: "Open".into() },
                sys::WifiNet { ssid: "Neighbour_2.4".into(), signal: 41, secure: true, saved: false, auth: "WPA2-Personal".into() },
            ];
        }
        {
            let mut d = a.radio.devices.lock().unwrap();
            *d = vec![
                crate::radio::BtDevice { name: "Sony WH-1000XM5".into(), connected: true, address: 1 },
                crate::radio::BtDevice { name: "Keychron K3".into(), connected: false, address: 2 },
                crate::radio::BtDevice { name: "Galaxy Buds".into(), connected: false, address: 3 },
                crate::radio::BtDevice { name: "Pixel 8".into(), connected: false, address: 4 },
            ];
        }
        a.pop = Pop::new(HWND::default(), scale);
        for (name, kind) in [("pop_wifi", BarAct::Wifi), ("pop_bt", BarAct::Bluetooth), ("pop_vol", BarAct::Volume), ("pop_bri", BarAct::Brightness), ("pop_battery", BarAct::Battery), ("pop_clock", BarAct::Clock)] {
            a.pop.as_mut().unwrap().kind = Some(kind);
            a.render_pop();
            let (w, h, stride, buf) = a.pop.as_ref().unwrap().demo_snapshot(scale);
            save(name, w, h, stride, &buf);
        }
        a.pop.as_mut().unwrap().kind = Some(BarAct::Wifi);
        a.pw = Some(crate::pop::PwEntry {
            ssid: "Home-5G".into(), auth: "WPA2-Personal".into(),
            buf: Vec::new(), show: false, cursor: None,
        });
        a.render_pop();
        let empty_caret = a.pop.as_ref().unwrap().demo_caret_rect().unwrap();
        a.pw.as_mut().unwrap().buf = "密码输入".encode_utf16().collect();
        a.render_pop();
        let filled_caret = a.pop.as_ref().unwrap().demo_caret_rect().unwrap();
        assert!(filled_caret.x > empty_caret.x);
        assert_eq!(filled_caret.y, empty_caret.y);
        a.end_pw(false);
        a.render_pop();
        assert!(a.pop.as_ref().unwrap().demo_caret_rect().is_none());

        // ---- the pill and every page (600 x 250 logical)
        let (pw, ph) = ((EXP_W * scale) as i32, (EXP_H * scale) as i32);
        let page_shot = |a: &App, name: &str| {
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, EXP_W, EXP_H, &mut hits);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw, ph, bw, &buf);
            hits
        };
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        let mut tabs: Vec<String> = Vec::new();
        for p in PAGES.iter() {
            a.page = *p;
            a.snap_tab();
            let hits = page_shot(&a, &format!("page_{}", format!("{p:?}").to_lowercase()));
            if tabs.is_empty() {
                for h in &hits {
                    if let Act::Tab(t) = h.act {
                        tabs.push(format!("\"{}\": [{:.1}, {:.1}]", format!("{t:?}").to_lowercase(), h.r.cx(), h.r.cy()));
                    }
                    if matches!(h.act, Act::Collapse) {
                        tabs.push(format!("\"collapse\": [{:.1}, {:.1}]", h.r.cx(), h.r.cy()));
                    }
                }
            }
        }
        a.page = Page::Apps;
        a.snap_tab();
        a.hotkey_editor = Some(HotkeyEditor::default());
        page_shot(&a, "app_add_hotkey");
        a.hotkey_editor = None;
        a.apps.push(AppEntry { icon: String::new(),
            name: "Win+V".into(),
            target: "hotkey:Win+V".into(),
            args: String::new(),
        tags: Vec::new(), });
        page_shot(&a, "apps_with_hotkey");
        a.apps.pop();
        // Todo: typing and completing a task
        a.page = Page::Todo;
        a.snap_tab();
        let text = "Ship the demo";
        for (i, k) in [0usize, 4, 8, 13].iter().enumerate() {
            a.entering = Some(text.chars().take(*k).collect::<String>().encode_utf16().collect());
            page_shot(&a, &format!("today_type{i}"));
        }
        a.entering = None;
        a.todos.insert(0, Todo { schedule: Default::default(), done: false, text: text.into() });
        page_shot(&a, "today_added");
        a.todos[1].done = true;
        page_shot(&a, "today_ticked");
        a.page = Page::Today;
        a.snap_tab();
        a.timer_todo = Some(0);
        a.timer_left_ms = 24 * 60 * 1000 + 41_000;
        a.timer_start = Some(Instant::now());
        page_shot(&a, "today_timer");
        // the collapsed pills (idle ones show the clock, so no music session yet)
        a.mstate.has_session = false;
        a.expanded = false;
        a.sh = Spring::new(a.col_h());
        let (cw, chh) = ((COL_TIMER_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(cw, chh).unwrap();
        let mut h2 = Vec::new();
        crate::ui::draw(&a, COL_TIMER_W, a.col_h(), &mut h2);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_timer", cw, chh, bw, &buf);
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        let (iw, ih) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(iw, ih).unwrap();
        let mut h3 = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut h3);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_idle", iw, ih, bw, &buf);
        // idle glance variants and the focus progress line
        for (kind, name) in [(1u8, "pill_glance_tasks"), (2, "pill_glance_focus")] {
            a.cfg.idle_glance = kind;
            a.focus_today = 42;
            let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
            a.gfx.begin(gw, ih).unwrap();
            let mut hg = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, gw, ih, bw, &buf);
        }
        a.cfg.idle_glance = 3;
        a.stats = Some((12, 63));
        let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
        a.gfx.begin(gw, ih).unwrap();
        let mut hg = Vec::new();
        crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_glance_cpu", gw, ih, bw, &buf);
        // next meeting, date page with dots, and the workday line
        {
            let (now, _) = crate::cal::now();
            *crate::cal::EVENTS.lock().unwrap() = vec![crate::cal::Event { start: now + 90 * 60, title: "Quarterly planning review".into(), link: None }];
        }
        a.cfg.idle_glance = 4;
        let shots: [(&str, u8, bool, bool); 4] = [("pill_glance_meeting", 4, false, false), ("pill_cycle_date_dots", 0, true, false), ("pill_day_line", 0, false, true), ("pill_glance_meeting_day", 4, false, true)];
        for (name, kind, cyc, day) in shots {
            a.cfg.idle_glance = kind;
            a.cfg.idle_cycle = cyc;
            a.cycle = 1;
            a.cycle_until = if cyc { Some(Instant::now() + std::time::Duration::from_secs(30)) } else { None };
            a.cfg.day_line = day;
            a.cfg.day_start = 0;
            a.cfg.day_end = 24;
            let gw = ((COL_IDLE_W + a.glance_extra_w()) * scale) as i32;
            a.gfx.begin(gw, ih).unwrap();
            let mut hg = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W + a.glance_extra_w(), a.col_h(), &mut hg);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, gw, ih, bw, &buf);
        }
        a.cfg.idle_glance = 0;
        a.cfg.idle_cycle = false;
        a.cfg.day_line = false;
        a.cycle_until = None;
        crate::cal::EVENTS.lock().unwrap().clear();
        // state glyph variants (idle clock, battery, running focus, mic + focus, muted) and the buddy peek
        a.cfg.state_dot = true;
        let states: [(&str, bool, bool, bool, bool); 5] = [
            ("pill_dot_idle", false, false, false, false),
            ("pill_dot_battery", false, true, false, false),
            ("pill_dot_focus", true, false, false, false),
            ("pill_dot_mic", true, false, true, false),
            ("pill_dot_muted", true, false, true, true),
        ];
        for (name, focus, batt, mic, muted) in states {
            a.batt_warned = batt;
            a.call_since = if mic { Some(Instant::now()) } else { None };
            a.mic_muted = muted;
            if focus {
                a.timer_start = Some(Instant::now() - std::time::Duration::from_secs(10 * 60));
                a.timer_total_s = 25 * 60;
            } else {
                a.timer_start = None;
            }
            let ww = if focus { COL_TIMER_W } else { COL_IDLE_W };
            let (pw2, ph2) = ((ww * scale) as i32, (a.col_h() * scale) as i32);
            a.gfx.begin(pw2, ph2).unwrap();
            let mut hd = Vec::new();
            crate::ui::draw(&a, ww, a.col_h(), &mut hd);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw2, ph2, bw, &buf);
        }
        a.batt_warned = false;
        a.call_since = None;
        a.mic_muted = false;
        a.timer_start = None;
        a.cfg.state_dot = false;
        for (name, buddy) in [("pill_peek_robot", 5u8), ("pill_peek_cat", 2u8)] {
            a.cfg.buddy = buddy;
            a.bpeek = Some(Instant::now() - std::time::Duration::from_millis(700));
            let (pw2, ph2) = ((COL_IDLE_W * scale) as i32, (a.col_h() * scale) as i32);
            a.gfx.begin(pw2, ph2).unwrap();
            let mut hd = Vec::new();
            crate::ui::draw(&a, COL_IDLE_W, a.col_h(), &mut hd);
            let _ = a.gfx.end();
            let (bw, _bh, buf) = a.gfx.snapshot();
            save(name, pw2, ph2, bw, &buf);
        }
        a.bpeek = None;
        a.cfg.buddy = 5;
        a.cfg.idle_glance = 0;
        a.stats = None;
        a.timer_start = Some(Instant::now() - std::time::Duration::from_secs(10 * 60));
        a.timer_total_s = 25 * 60;
        a.timer_left_ms = 25 * 60 * 1000;
        a.gfx.begin(cw, chh).unwrap();
        let mut hf = Vec::new();
        crate::ui::draw(&a, COL_TIMER_W, a.col_h(), &mut hf);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_focus_line", cw, chh, bw, &buf);
        a.timer_start = None;
        a.timer_left_ms = 25 * 60 * 1000;
        a.mstate.has_session = true;
        let (mw, mh) = ((COL_MEDIA_W * scale) as i32, (a.col_h() * scale) as i32);
        a.gfx.begin(mw, mh).unwrap();
        let mut h4 = Vec::new();
        crate::ui::draw(&a, COL_MEDIA_W, a.col_h(), &mut h4);
        let _ = a.gfx.end();
        let (bw, _bh, buf) = a.gfx.snapshot();
        save("pill_media", mw, mh, bw, &buf);

        // ---- buddies on a 380 x bar strip
        let g = crate::gfx::Gfx::new((384.0 * scale) as i32, (34.0 * scale) as i32, scale).expect("gfx");
        let (sw, sh) = ((380.0 * scale) as i32, (crate::bar::BAR_H * scale) as i32);
        let buddy_shot = |name: &str, id: u8, mode: u8, tick: u32, dir: f32, bubble: Option<&str>| {
            g.begin(sw, sh).unwrap();
            crate::buddy::demo_frame(&g, id, mode, tick, dir, bubble);
            let _ = g.end();
            let (bw, _bh, buf) = g.snapshot();
            save(name, sw, sh, bw, &buf);
        };
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_cat_walk{k}"), 2, 2, k * 3, 1.0, None);
        }
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_robot_walk{k}"), 5, 2, k * 3, 1.0, None);
        }
        buddy_shot("buddy_robot_sleep", 5, 0, 5, 1.0, None);
        buddy_shot("buddy_robot_dance", 5, 3, 6, 1.0, None);
        buddy_shot("buddy_robot_cheer", 5, 4, 6, 1.0, Some("Nice one."));
        buddy_shot("buddy_cat_sleep", 2, 0, 5, 1.0, None);
        buddy_shot("buddy_cat_cheer", 2, 4, 6, 1.0, Some("\u{2665}"));
        for k in 0..8u32 {
            buddy_shot(&format!("buddy_ronin_walk{k}"), 6, 2, k * 3, 1.0, None);
        }
        buddy_shot("buddy_ronin_say", 6, 1, 4, 1.0, Some("Patience."));
        buddy_shot("buddy_courier_say", 7, 1, 4, 1.0, Some("Delivery's late. Again."));
        buddy_shot("buddy_necro_say", 8, 1, 4, 1.0, Some("Death is a pause."));
        std::fs::write(format!("{dir}/coords.json"), format!("{{\n  \"bar\": {{ {} }},\n  \"tabs\": {{ {} }}\n}}", hits.join(", "), tabs.join(", "))).unwrap();
    }
}

/// The state glyph: shape as well as colour tells the states apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DotState {
    /// steady dot
    Idle,
    /// ring: the microphone is in use
    Mic,
    /// red ring: the microphone is muted
    MicMuted,
    /// amber square with a tick: battery low
    Battery,
    /// arc: a focus session runs
    Focus,
}

/// Mic beats battery beats focus beats idle.
pub fn dot_state(mic: bool, muted: bool, battery_low: bool, focus: bool) -> DotState {
    if mic {
        if muted { DotState::MicMuted } else { DotState::Mic }
    } else if battery_low {
        DotState::Battery
    } else if focus {
        DotState::Focus
    } else {
        DotState::Idle
    }
}

/// How far the peeking buddy has risen after `t` seconds: up in 0.25 s, held, down in 0.25 s.
pub fn peek_height(t: f32) -> Option<f32> {
    let ease = |x: f32| x * x * (3.0 - 2.0 * x);
    if t < 0.0 || t >= PEEK_SECS {
        None
    } else if t < 0.25 {
        Some(ease(t / 0.25))
    } else if t < PEEK_SECS - 0.25 {
        Some(1.0)
    } else {
        Some(1.0 - ease((t - (PEEK_SECS - 0.25)) / 0.25))
    }
}

/// Milliseconds until the next peek: 3 to 8 minutes, spread by `seed`.
pub fn peek_delay_ms(seed: u32) -> u32 {
    180_000 + seed.wrapping_mul(2_654_435_761) % 300_000
}

/// Everything the idle glance slot may need to format.
pub struct GlanceIn {
    pub kind: u8,
    pub has_todos: bool,
    pub left: usize,
    pub focus_min: u32,
    pub stats: Option<(u32, u32)>,
    pub meeting: Option<String>,
}

/// What the idle glance slot shows and the fixed width it reserves (so numbers never jitter).
/// Kinds: 1 tasks left, 2 focus today, 3 CPU and RAM, 4 next meeting.
pub fn glance_text(g: &GlanceIn) -> Option<(String, f32)> {
    match g.kind {
        1 if g.has_todos => Some((format!("剩 {} 项", g.left), 78.0)),
        2 => Some((format!("{} 分钟", g.focus_min), 72.0)),
        3 => g.stats.map(|(c, m)| (format!("CPU {c}% 内存 {m}%"), 112.0)),
        4 => g.meeting.clone().map(|m| (m, 180.0)),
        _ => None,
    }
}

/// Cut `s` to at most `max` characters, ending with an ellipsis when it was longer.
pub fn ellipsize(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max.saturating_sub(1)).collect();
        format!("{}\u{2026}", head.trim_end())
    }
}

/// Format a meeting title and start time. `start` is a local epoch in seconds.
pub fn meeting_text(title: &str, start: i64, clock24: bool) -> String {
    let secs = start.rem_euclid(86400) as u32;
    let time = crate::cal::clock_text(secs / 3600, secs % 3600 / 60, clock24);
    format!("{} {time}", ellipsize(title, 11))
}

/// The next meeting that starts within `hours` hours from `now` (not one that has begun).
pub fn next_meeting(events: &[crate::cal::Event], now: i64, hours: i64) -> Option<&crate::cal::Event> {
    events.iter().filter(|e| e.start > now && e.start - now <= hours * 3600).min_by_key(|e| e.start)
}

/// How much of the workday [start, end) hours has passed at hh:mm; None outside the workday.
pub fn day_fraction(hh: u32, mm: u32, start: u8, end: u8) -> Option<f32> {
    if end <= start {
        return None;
    }
    let now = hh as u32 * 60 + mm as u32;
    let (s, e) = (start as u32 * 60, end as u32 * 60);
    if now < s || now >= e {
        return None;
    }
    Some((now - s) as f32 / (e - s) as f32)
}

#[cfg(test)]
mod glance_tests {
    use super::*;

    fn g(kind: u8) -> GlanceIn {
        GlanceIn { kind, has_todos: true, left: 3, focus_min: 42, stats: Some((12, 63)), meeting: Some("Standup 10:30".into()) }
    }

    #[test]
    fn formats_each_glance() {
        assert_eq!(glance_text(&g(1)).map(|x| x.0), Some("剩 3 项".to_string()));
        assert_eq!(glance_text(&GlanceIn { has_todos: false, ..g(1) }), None);
        assert_eq!(glance_text(&g(2)).map(|x| x.0), Some("42 分钟".to_string()));
        assert_eq!(glance_text(&g(3)).map(|x| x.0), Some("CPU 12% 内存 63%".to_string()));
        assert_eq!(glance_text(&GlanceIn { stats: None, ..g(3) }), None);
        assert_eq!(glance_text(&g(4)).map(|x| x.0), Some("Standup 10:30".to_string()));
        assert_eq!(glance_text(&GlanceIn { meeting: None, ..g(4) }), None);
        assert_eq!(glance_text(&g(5)), None);
        assert_eq!(glance_text(&g(0)), None);
    }

    #[test]
    fn long_meeting_names_are_truncated() {
        assert_eq!(ellipsize("Quarterly planning review", 11), "Quarterly\u{2026}");
        assert_eq!(ellipsize("Standup", 11), "Standup");
        assert_eq!(meeting_text("Quarterly planning review", 10 * 3600 + 30 * 60, true), "Quarterly\u{2026} 10:30");
        assert_eq!(meeting_text("Standup", 15 * 3600 + 5 * 60, false), "Standup 下午 3:05");
        assert_eq!(meeting_text("Sync", 0, false), "Sync 上午 12:00");
    }

    #[test]
    fn picks_the_next_meeting_within_the_window() {
        let ev = |t: i64, s: &str| crate::cal::Event { start: t, title: s.into(), link: None };
        let events = vec![ev(100, "past"), ev(3 * 3600 + 500, "far"), ev(2 * 3600, "soon"), ev(3600, "first")];
        assert_eq!(next_meeting(&events, 200, 3).map(|e| e.title.as_str()), Some("first"));
        assert_eq!(next_meeting(&events, 200, 3).map(|e| e.start), Some(3600));
        assert!(next_meeting(&events[1..2], 200, 1).is_none());
        assert!(next_meeting(&[], 0, 3).is_none());
    }

    #[test]
    fn state_dot_priority_and_peek_timing() {
        assert_eq!(dot_state(false, false, false, false), DotState::Idle);
        assert_eq!(dot_state(false, false, false, true), DotState::Focus);
        assert_eq!(dot_state(false, false, true, true), DotState::Battery);
        assert_eq!(dot_state(true, false, true, true), DotState::Mic);
        assert_eq!(dot_state(true, true, false, false), DotState::MicMuted);
        assert_eq!(peek_height(0.0), Some(0.0));
        assert_eq!(peek_height(0.7), Some(1.0));
        assert!(peek_height(1.4).is_some_and(|k| k < 0.5));
        assert_eq!(peek_height(1.5), None);
        for s in [0u32, 1, 86_399_999, 12_345_678] {
            assert!((180_000..480_000).contains(&peek_delay_ms(s)));
        }
    }

    #[test]
    fn date_and_day_progress() {
        assert_eq!(crate::cal::date_text(11, 1, 0), "11月1日 周日");
        use crate::cal::NotchDateFormat::*;
        assert_eq!(Full.format(2026, 12, 6, 0), "12月6日 星期日");
        assert_eq!(Full.format(2026, 12, 31, 4), "12月31日 星期四");
        assert_eq!(Short.format(2026, 12, 6, 0), "12月6日 周日");
        assert_eq!(MonthDay.format(2026, 12, 6, 0), "12月6日");
        assert_eq!(Iso.format(2026, 1, 6, 2), "2026-01-06");
        assert_eq!(DayAndWeekday.format(2026, 12, 6, 0), "周日 6日");
        assert_eq!(crate::cal::NotchDateFormat::from_id(99), Full);
        assert_eq!(day_fraction(9, 0, 9, 18), Some(0.0));
        assert_eq!(day_fraction(13, 30, 9, 18), Some(0.5));
        assert_eq!(day_fraction(8, 59, 9, 18), None);
        assert_eq!(day_fraction(18, 0, 9, 18), None);
        assert_eq!(day_fraction(10, 0, 18, 9), None);
    }
}
