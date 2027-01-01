//! The modeless Windows options window. Controls apply changes through the same
//! App methods as the main panel, then redraw from the resulting configuration.

use std::path::Path;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{App, Page};
use crate::notice::indicators::Icon as StatusIcon;
#[cfg(test)]
use crate::app::PAGES;
use crate::gfx::{Align, Color, Gfx, Rect};
use crate::{store, sys, ui};
use crate::shortcuts::Command as Shortcut;
mod keys;
mod about;
mod lyrics;
mod ocr;
pub(crate) use ocr::{open_ocr, ocr_checked, resume_ocr};
pub(crate) use ocr::download::verify_local as verify_local_ocr;
#[cfg(test)]
pub(crate) use ocr::download::READY as WM_OCR_DOWNLOAD;
pub(crate) use keys::capture_registered;

pub(crate) const WM_OPEN: u32 = WM_APP + 16;
const WM_REPOSITION: u32 = WM_APP + 17;
const WIDTH: f32 = 682.0;
const HEIGHT: f32 = 472.0;
const HEADER: f32 = 53.0;
const FOOTER: f32 = 50.0;
use crate::ui::{
    BLACK as BG, PANEL_FIELD, PANEL_HOVER as HOVER, PANEL_ROW as SIDE,
    PANEL_SURFACE as GROUP, SECONDARY as MUTED, T1 as TEXT,
};
const LINE: Color = Color::rgb(49, 53, 61);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category { Display, Tabs, Media, Clock, Keys, Preview, Focus, Buddy, System, About }

const CATEGORIES: [(Category, &str, char); 10] = [
    (Category::Display, "显示", '\u{E7F4}'),
    (Category::Tabs, "标签页", '\u{E8A9}'),
    (Category::Media, "媒体", '\u{E8D6}'),
    (Category::Clock, "顶部栏与时钟", '\u{E916}'),
    (Category::Keys, "快捷键", '\u{E765}'),
    (Category::Preview, "文件预览", '\u{E7B3}'),
    (Category::Focus, "提醒与专注", '\u{EA8F}'),
    (Category::Buddy, "桌面伙伴", '\u{E716}'),
    (Category::System, "应用与系统", '\u{E713}'),
    (Category::About, "关于", '\u{E946}'),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Switch {
    AutoUpdateCheck, AutoDownload,
    CaptureEdit,
    Ocr,
    Lyrics,
    AutoHide, Fullscreen, Covered, AutoClose, TopBar, Stats, Reserve, Clock24,
    FocusProgress, WorkProgress, IdleCycle, NotesIcon, StateDot, SmartHints, HintSound, CountdownSound,
    PanelPreview, ShellPreview, HoldPreview, PreviewFullscreen, RevealTc,
    NoticeVolume, NoticeBrightness, NoticeMicrophone, NoticeCaps, NoticeNum, NoticeScroll,
    Pinned(StatusIcon),
    AutoBreak, Peek, Scenes, Autostart, StartMenu,
}

impl Switch {
    fn value(self, config: &store::Config, autostart: bool) -> bool {
        match self {
            Self::Ocr => config.ocr_enabled,
            Self::AutoUpdateCheck => config.auto_update_check,
            Self::AutoDownload => config.auto_download,
            Self::CaptureEdit => config.capture_edit,
            Self::Lyrics => config.top_bar && config.lyrics_enabled,
            Self::NoticeVolume => config.notices.volume,
            Self::NoticeBrightness => config.notices.brightness,
            Self::NoticeMicrophone => config.notices.microphone,
            Self::NoticeCaps => config.notices.caps_lock,
            Self::NoticeNum => config.notices.num_lock,
            Self::NoticeScroll => config.notices.scroll_lock,
            Self::Pinned(icon) => config.notices.pinned.enabled(icon),
            Self::PanelPreview => config.panel_preview,
            Self::ShellPreview => config.shell_preview,
            Self::HoldPreview => config.hold_preview,
            Self::PreviewFullscreen => config.preview_fullscreen,
            Self::RevealTc => config.reveal_tc,
            Self::AutoHide => config.auto_hide,
            Self::Fullscreen => config.fs_hide,
            Self::Covered => config.smart_hide,
            Self::AutoClose => config.auto_close,
            Self::TopBar => config.top_bar,
            Self::Stats => config.stats,
            Self::Reserve => config.reserve_space,
            Self::Clock24 => config.clock_24h,
            Self::FocusProgress => config.idle_focus_bar,
            Self::WorkProgress => config.day_line,
            Self::IdleCycle => config.idle_cycle,
            Self::NotesIcon => config.notes_icon,
            Self::StateDot => config.state_dot,
            Self::SmartHints => config.smart,
            Self::CountdownSound => config.countdown_sound,
            Self::HintSound => config.smart_sound,
            Self::AutoBreak => config.auto_break,
            Self::Peek => config.peek,
            Self::Scenes => config.scenes,
            Self::Autostart => autostart,
            Self::StartMenu => config.start_menu,
        }
    }

    fn toggle(self, app: &mut App) {
        match self {
            Self::Ocr => ocr::toggle(app),
            Self::AutoUpdateCheck | Self::AutoDownload => {
                if self == Self::AutoUpdateCheck {
                    app.cfg.auto_update_check = !app.cfg.auto_update_check;
                } else {
                    app.cfg.auto_download = !app.cfg.auto_download;
                }
                store::save_config(&app.cfg);
                app.updates.settings(app.hwnd, &app.cfg);
            }
            Self::CaptureEdit => {
                app.cfg.capture_edit = !app.cfg.capture_edit;
                store::save_config(&app.cfg);
            }
            Self::Lyrics => app.toggle_lyrics(),
            Self::NoticeVolume | Self::NoticeBrightness | Self::NoticeMicrophone | Self::NoticeCaps
            | Self::NoticeNum | Self::NoticeScroll | Self::Pinned(_) => {
                let value=match self {
                    Self::NoticeVolume=>&mut app.cfg.notices.volume,
                    Self::NoticeBrightness=>&mut app.cfg.notices.brightness,
                    Self::NoticeMicrophone=>&mut app.cfg.notices.microphone,
                    Self::NoticeCaps=>&mut app.cfg.notices.caps_lock,
                    Self::NoticeNum=>&mut app.cfg.notices.num_lock,
                    Self::NoticeScroll=>&mut app.cfg.notices.scroll_lock,
                    Self::Pinned(icon)=>app.cfg.notices.pinned.setting(icon),
                    _=>unreachable!(),
                };
                *value = !*value;
                app.sync_notice_sources();
                store::save_config(&app.cfg);
            }
            Self::PanelPreview => { app.cfg.panel_preview = !app.cfg.panel_preview; store::save_config(&app.cfg); },
            Self::ShellPreview => { app.cfg.shell_preview = !app.cfg.shell_preview; app.sync_preview_hook(); store::save_config(&app.cfg); },
            Self::HoldPreview => { app.cfg.hold_preview = !app.cfg.hold_preview; store::save_config(&app.cfg); },
            Self::PreviewFullscreen => { app.cfg.preview_fullscreen = !app.cfg.preview_fullscreen; store::save_config(&app.cfg); },
            Self::RevealTc => {
                app.cfg.reveal_tc = !app.cfg.reveal_tc;
                let mut found = false;
                if app.cfg.reveal_tc {
                    if let Some(tc) = sys::resolve_tc(&app.cfg.tc_path) {
                        app.cfg.tc_path = tc.to_string_lossy().into_owned();
                        found = true;
                    }
                }
                store::save_config(&app.cfg);
                if let Some(options) = &mut app.options {
                    options.status = if !app.cfg.reveal_tc {
                        "已改用资源管理器显示文件"
                    } else if found {
                        "已启用 Total Commander 定位"
                    } else {
                        "未找到 Total Commander，请选择程序"
                    };
                }
            }
            Self::AutoHide => app.toggle_auto_hide(),
            Self::Fullscreen => app.toggle_fs_hide(),
            Self::Covered => app.toggle_smart_hide(),
            Self::AutoClose => app.toggle_auto_close(),
            Self::TopBar => app.toggle_top_bar(),
            Self::Stats => app.toggle_stats(),
            Self::Reserve => app.toggle_reserve(),
            Self::Clock24 => app.toggle_clock24(),
            Self::FocusProgress => app.toggle_idle_focus_bar(),
            Self::WorkProgress => app.toggle_day_line(),
            Self::IdleCycle => app.toggle_idle_cycle(),
            Self::NotesIcon => app.toggle_notes_icon(),
            Self::StateDot => app.toggle_state_dot(),
            Self::SmartHints => app.toggle_smart(),
            Self::CountdownSound => { app.cfg.countdown_sound = !app.cfg.countdown_sound; store::save_config(&app.cfg); },
            Self::HintSound => app.toggle_smart_sound(),
            Self::AutoBreak => app.toggle_auto_break(),
            Self::Peek => app.toggle_peek(),
            Self::Scenes => app.toggle_scenes(),
            Self::Autostart => {
                sys::set_autostart(!sys::autostart_enabled());
                if let Some(options) = &mut app.options {
                    options.autostart = sys::autostart_enabled();
                }
            }
            Self::StartMenu => {
                app.cfg.start_menu = !app.cfg.start_menu;
                store::save_config(&app.cfg);
                sys::sync_start_menu(app.cfg.start_menu);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice { Monitor, MediaPause, ClockStyle, Glance, Water, Eyes, Buddy, Scene, NoticeDuration, CountdownHold, AiDpi, ActivatePage, LyricsScript, OcrLayout, OcrModel }

const MEDIA_PAUSE: &[(u16, &str)] = &[
    (0, "关闭"), (5, "5 秒"), (10, "10 秒"), (30, "30 秒"), (60, "60 秒"),
];
const CLOCKS: &[(u16, &str)] = &[(0, "数字"), (1, "指针"), (2, "二进制"), (3, "周五倒计时")];
const GLANCES: &[(u16, &str)] = &[
    (0, "关闭"), (1, "剩余任务"), (2, "今日专注时长"), (3, "CPU 和内存"), (4, "下一场会议"),
];
const WATER: &[(u16, &str)] = &[(0, "关闭"), (30, "每 30 分钟"), (45, "每 45 分钟"), (60, "每小时"), (90, "每 90 分钟")];
const EYES: &[(u16, &str)] = &[(0, "关闭"), (20, "每 20 分钟"), (30, "每 30 分钟"), (45, "每 45 分钟")];
const BUDDIES: &[(u16, &str)] = &[
    (0, "关闭"), (5, "机器人（默认）"), (2, "小猫"), (6, "浪人"), (7, "快递员"), (8, "死灵法师"),
];
const SCENES: &[(u16, &str)] = &[
    (0, "对决"), (1, "夺宝"), (2, "联手"), (3, "黄昏决斗"), (4, "复活"), (5, "巷战"),
    (7, "哈利对战伏地魔"), (8, "猫头鹰送信"), (9, "哈利和朋友对战伏地魔"), (10, "魁地奇"),
    (11, "摄魂怪"), (12, "周五部署"), (13, "你静音了"), (14, "电量告急"), (6, "板球六分球"),
];

impl Choice {
    fn entries(self) -> &'static [(u16, &'static str)] {
        match self {
            Self::OcrLayout => &[(0, "保留换行"), (1, "合并段落"), (2, "单行文本")],
            Self::OcrModel => &[(0, "Tiny · 6.0 MiB"), (1, "Small · 29.7 MiB"), (2, "Medium · 132.2 MiB")],
            Self::LyricsScript=>&[(0,"原文"),(1,"简体优先"),(2,"繁体")],
            Self::AiDpi => &[(72,"72 DPI"),(96,"96 DPI"),(150,"150 DPI（默认）"),(200,"200 DPI"),(300,"300 DPI"),(600,"600 DPI")],
            Self::CountdownHold => &[(5,"5 秒"),(10,"10 秒"),(15,"15 秒（默认）"),(30,"30 秒"),(60,"60 秒")],
            Self::NoticeDuration => &[(1000,"1 秒"),(1800,"1.8 秒（默认）"),(2500,"2.5 秒"),(4000,"4 秒")],
            Self::Monitor | Self::ActivatePage => &[],
            Self::MediaPause => MEDIA_PAUSE,
            Self::ClockStyle => CLOCKS,
            Self::Glance => GLANCES,
            Self::Water => WATER,
            Self::Eyes => EYES,
            Self::Buddy => BUDDIES,
            Self::Scene => SCENES,
        }
    }

    fn value(self, cfg: &store::Config, options: &Options) -> u16 {
        match self {
            Self::OcrLayout => cfg.ocr_layout,
            Self::OcrModel => cfg.ocr_model,
            Self::LyricsScript=>cfg.lyrics_script as u16,
            Self::AiDpi => cfg.ai_copy_dpi,
            Self::CountdownHold => cfg.countdown_hold_secs,
            Self::NoticeDuration => cfg.notices.duration_ms,
            Self::Monitor => {
                // The options picker still uses the 0 = primary, 2.. = other
                // display numbering; resolve the saved stable id to that index.
                if !cfg.monitor_id.is_empty() {
                    match sys::monitor_list().iter().position(|m| m.id == cfg.monitor_id) {
                        Some(pos) => if pos == 0 { 0 } else { pos as u16 + 1 },
                        None => 0,
                    }
                } else if cfg.monitor > 1 && cfg.monitor <= options.monitors {
                    cfg.monitor as u16
                } else {
                    0
                }
            },
            Self::ActivatePage => {
                let page = Page::from_code(cfg.activate_page);
                if page.is_some_and(|p| p.visible(cfg.hidden_tabs)) { cfg.activate_page as u16 } else { 0 }
            },
            Self::MediaPause => cfg.media_pause_seconds,
            Self::ClockStyle => cfg.clock_style as u16,
            Self::Glance => cfg.idle_glance as u16,
            Self::Water => cfg.water_min,
            Self::Eyes => cfg.eye_min,
            Self::Buddy => cfg.buddy as u16,
            Self::Scene => options.scene,
        }
    }

    fn label(self, value: u16) -> String {
        if self == Self::AiDpi {return format!("{value} DPI");}
        if self == Self::Monitor {
            if value == 0 { "主显示器".into() } else { format!("显示器 {value}") }
        } else if self == Self::ActivatePage {
            if value == 0 { "上次使用".into() } else { Page::from_code(value as u8).map(ui::tab_label).unwrap_or("上次使用").into() }
        } else {
            self.entries().iter().find(|&&(id, _)| id == value)
                .map_or("—", |&(_, label)| label).to_owned()
        }
    }

    fn apply(self, app: &mut App, value: u16) {
        match self {
            Self::OcrModel => ocr::select_model(app, value),
            Self::OcrLayout => {
                app.cfg.ocr_layout = value.min(2);
                store::save_config(&app.cfg);
            }
            Self::LyricsScript=>{app.cfg.lyrics_script=value.min(2) as u8;store::save_config(&app.cfg);app.sync_lyrics();app.render();},
            Self::AiDpi => {app.cfg.ai_copy_dpi=store::ai_copy_dpi(value);store::save_config(&app.cfg);}
            Self::CountdownHold => {app.cfg.countdown_hold_secs=store::countdown_hold_secs(value);store::save_config(&app.cfg);}
            Self::NoticeDuration => {app.cfg.notices.duration_ms=value.clamp(800,5000);store::save_config(&app.cfg);}
            Self::Monitor => app.set_monitor(value as u8),
            Self::ActivatePage => { app.cfg.activate_page = value as u8; store::save_config(&app.cfg); }
            Self::MediaPause => app.set_media_pause_seconds(value),
            Self::ClockStyle => app.set_clock_style(value as u8),
            Self::Glance => app.set_idle_glance(value as u8),
            Self::Water => app.set_water_min(value),
            Self::Eyes => app.set_eye_min(value),
            Self::Buddy => app.set_buddy(value as u8),
            Self::Scene => {
                if let Some(options) = &mut app.options {
                    options.scene = value;
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command { DateSettings, NotesFolder, OpenFolder, EditApps, ReloadApps, PlayScene, InstallSearch, UninstallSearch, PickTc, EditTcArgs, EditTcOpenArgs, PreviewNotice, LyricsReload, OcrComponent, OcrModels, OcrCheck, OcrReset, OcrDownload, OcrManual, OcrPaths }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Update(crate::update::Action),
    Category(Category),
    Toggle(Switch),
    Pick(Choice),
    Record(Shortcut),
    TypeKey(Shortcut),
    ClearKey(Shortcut),
    DefaultKey(Shortcut),
    Tab(Page),
    MoveTab(Page, bool),
    SourceAdd,
    SourceEdit(usize),
    SourceDelete(usize),
    SourceTest(usize),
    SourceToggle(usize),
    SourceDrag(usize),
    Run(Command),
    Close,
}

struct Row { label: &'static str, detail: &'static str, action: Action }

const fn row(label: &'static str, action: Action) -> Row { Row { label, detail: "", action } }
const fn toggle(label: &'static str, switch: Switch) -> Row { row(label, Action::Toggle(switch)) }
const fn detail(label: &'static str, text: &'static str, switch: Switch) -> Row {
    Row { label, detail: text, action: Action::Toggle(switch) }
}
const fn pick(label: &'static str, choice: Choice) -> Row { row(label, Action::Pick(choice)) }

struct Group { title: &'static str, rows: &'static [Row] }

impl Category {
    fn groups(self) -> &'static [Group] {
        match self {
            Self::About => &[],
            Self::Display => const { &[
                Group { title: "", rows: &[
                    detail("自动隐藏", "鼠标移到屏幕顶边时显示刘海", Switch::AutoHide),
                    toggle("全屏应用中隐藏", Switch::Fullscreen),
                    toggle("被窗口遮挡时淡出", Switch::Covered),
                    toggle("鼠标移出时收起面板", Switch::AutoClose),
                    pick("媒体暂停后恢复时钟", Choice::MediaPause),
                ] },
                Group { title: "", rows: &[pick("显示器", Choice::Monitor)] },
            ] },
            Self::Tabs | Self::Keys | Self::Media => &[],
            Self::Clock => const { &[
                Group { title: "", rows: &[
                    toggle("顶部栏", Switch::TopBar),
                    toggle("在顶部栏显示 CPU 和内存", Switch::Stats),
                    toggle("隐藏顶部栏时预留屏幕空间", Switch::Reserve),
                    toggle("24 小时制", Switch::Clock24),
                    pick("时钟样式", Choice::ClockStyle),
                    row("日期与时间", Action::Run(Command::DateSettings)),
                ] },
                Group { title: "刘海速览", rows: &[
                    pick("常驻速览", Choice::Glance),
                    toggle("显示专注进度", Switch::FocusProgress),
                    toggle("显示工作日进度", Switch::WorkProgress),
                    toggle("滚动切换时间、日期和任务", Switch::IdleCycle),
                    detail("显示状态点", "麦克风、电池、专注状态", Switch::StateDot),
                ]},
                Group { title: "笔记", rows: &[
                    toggle("在刘海显示笔记入口", Switch::NotesIcon),
                    Row { label: "笔记保存位置", detail: r"默认  程序目录\Notes", action: Action::Run(Command::NotesFolder) },
                ]},
            ] },
            Self::Preview => const { &[
                Group { title: "空格预览", rows: &[
                    detail("暂存区与剪贴板", "选中文件或将鼠标移到图片记录上，按空格预览", Switch::PanelPreview),
                    detail("桌面与资源管理器", "仅在文件列表中生效。使用其他预览工具时可关闭", Switch::ShellPreview),
                    detail("长按空格松开后关闭", "短按保留预览，长按 0.75 秒后松开即关闭", Switch::HoldPreview),
                    detail("默认全屏预览", "适用于所有文件类型，按 F11 切换全屏", Switch::PreviewFullscreen),
                ] },
                Group { title: "PDF / AI 图片操作", rows: &[
                    Row {label:"复制图片 DPI", detail:"最长边 6000 像素，最多 1200 万像素", action:Action::Pick(Choice::AiDpi)},
                ] },
            ] },
            Self::Focus => const { &[
                Group { title: "", rows: &[
                    detail("智能提示", "低电量、休息、复制链接", Switch::SmartHints),
                    toggle("会议、低电量和休息提示音", Switch::HintSound),
                    detail("计时器与待办提示音", "每 2 秒播放一次，遵守提醒保持时间", Switch::CountdownSound),
                    Row { label: "提醒保持时间", detail: "计时器与待办共用，下次提醒生效", action: Action::Pick(Choice::CountdownHold) },
                    toggle("专注结束后自动休息 5 分钟", Switch::AutoBreak),
                ] },
                Group { title: "", rows: &[pick("喝水提醒", Choice::Water), pick("远眺护眼提醒", Choice::Eyes)] },
                Group { title: "刘海动态提示", rows: &[
                    toggle("音量与静音",Switch::NoticeVolume),
                    toggle("屏幕亮度",Switch::NoticeBrightness),
                    toggle("麦克风使用与静音状态",Switch::NoticeMicrophone),
                    toggle("大写锁定 Caps Lock",Switch::NoticeCaps),
                    toggle("数字锁定 Num Lock",Switch::NoticeNum),
                    toggle("滚动锁定 Scroll Lock",Switch::NoticeScroll),
                    pick("系统状态提示时长",Choice::NoticeDuration),
                    row("预览动态提示",Action::Run(Command::PreviewNotice)),
                ] },
                Group { title: "刘海常驻状态", rows: &[
                    toggle("大写锁定开启时", Switch::Pinned(StatusIcon::Caps)),
                    toggle("数字锁定关闭时", Switch::Pinned(StatusIcon::NumOff)),
                    toggle("滚动锁定开启时", Switch::Pinned(StatusIcon::Scroll)),
                    toggle("扬声器静音时", Switch::Pinned(StatusIcon::SpeakerMuted)),
                    toggle("麦克风静音时", Switch::Pinned(StatusIcon::MicMuted)),
                    toggle("麦克风使用时", Switch::Pinned(StatusIcon::Recording)),
                ] },
            ] },
            Self::Buddy => const { &[
                Group { title: "", rows: &[pick("桌面伙伴", Choice::Buddy), toggle("偶尔从刘海探头", Switch::Peek)] },
                Group { title: "", rows: &[toggle("偶尔播放小剧场", Switch::Scenes), pick("播放小剧场", Choice::Scene)] },
            ] },
            Self::System => const { &[
                Group { title: "", rows: &[toggle("随 Windows 启动", Switch::Autostart), toggle("在开始菜单和搜索中显示", Switch::StartMenu)] },
                Group { title: "", rows: &[
                    row("编辑固定的应用", Action::Run(Command::EditApps)),
                    row("重新加载固定的应用", Action::Run(Command::ReloadApps)),
                ] },
                Group { title: "搜索服务", rows: &[
                    Row { label: "安装搜索服务", detail: "安装并启动 rs.exe 后台索引，需要管理员权限", action: Action::Run(Command::InstallSearch) },
                    Row { label: "卸载搜索服务", detail: "停止并移除 rs.exe 后台索引服务", action: Action::Run(Command::UninstallSearch) },
                ] },
                Group { title: "文件管理器", rows: &[
                    detail("用 Total Commander 显示文件", "右键“在文件夹中显示”、Ctrl+Enter 等改用 Total Commander 定位", Switch::RevealTc),
                    Row { label: "选择 Total Commander 程序", detail: "未指定时自动查找运行中的程序或默认安装位置", action: Action::Run(Command::PickTc) },
                    Row { label: "自定义定位文件参数", detail: "“在文件夹中显示”等操作使用，支持 {path} 与 {dir} 占位符", action: Action::Run(Command::EditTcArgs) },
                    Row { label: "自定义打开目录参数", detail: "搜索框打开文件夹时使用，支持 {path} 与 {dir} 占位符，留空使用默认参数", action: Action::Run(Command::EditTcOpenArgs) },
                ] },
                Group { title: "截图", rows: &[
                    detail("区域截图后进入编辑模式", "框选时按住 Shift 可临时切换编辑和直接复制", Switch::CaptureEdit),
                ] },
                Group { title: "OCR 文字识别 · 多语言自动识别", rows: &[
                    toggle("启用截图文字识别", Switch::Ocr),
                    pick("识别模型", Choice::OcrModel),
                    pick("输出排版", Choice::OcrLayout),
                    row("模型管理", Action::Run(Command::OcrDownload)),
                    Row { label: "运行库目录", detail: "默认使用 Nock 同目录下的 ocr\\onnxruntime.dll", action: Action::Run(Command::OcrComponent) },
                    Row { label: "模型目录", detail: "选择包含 det.onnx、rec.onnx 和 dict.txt 的目录", action: Action::Run(Command::OcrModels) },
                    row("检测配置", Action::Run(Command::OcrCheck)),
                ] },
            ] },
        }
    }
}

#[derive(Clone, Copy)]
struct Hit { rect: Rect, action: Action, content: bool }

pub(crate) struct Options {
    hwnd: HWND,
    gfx: Gfx,
    scale: f32,
    width: f32,
    height: f32,
    monitors: u8,
    autostart: bool,
    scene: u16,
    category: Category,
    scroll: f32,
    scroll_max: f32,
    track: Option<Rect>,
    scroll_grab: Option<f32>,
    source_drag: Option<lyrics::SourceDrag>,
    source_test: Option<crate::lyrics::probe::Tester>,
    source_editing: bool,
    ocr: ocr::State,
    about: crate::update::View,
    hits: Vec<Hit>,
    hot: Option<Action>,
    focus: Option<Action>,
    tracking: bool,
    status: &'static str,
    recording: Option<Shortcut>,
    key_error: Option<String>,
}

fn screen_work_area(monitor: HMONITOR) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe { let _ = GetMonitorInfoW(monitor, &mut info); }
    if info.rcWork.right > info.rcWork.left {
        info.rcWork
    } else {
        RECT { left: 0, top: 0, right: 800, bottom: 600 }
    }
}

fn metrics(work: RECT, scale: f32) -> (f32, f32) {
    (
        WIDTH.min(((work.right - work.left) as f32 / scale - 24.0).max(330.0)),
        HEIGHT.min(((work.bottom - work.top) as f32 / scale - 24.0).max(280.0)),
    )
}

impl Options {
    fn new(monitor: HMONITOR) -> Result<Self> {
        let scale = sys::scale_of(monitor);
        let work = screen_work_area(monitor);
        let (width, height) = metrics(work, scale);
        let gfx = Gfx::new((width * scale).ceil() as i32, (height * scale).ceil() as i32, scale)?;
        let hinst: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
        let name = w!("NockOptionsWindow");
        let hwnd = unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: hinst,
                lpszClassName: name,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                ..Default::default()
            };
            RegisterClassW(&class);
            let (pw, ph) = ((width * scale) as i32, (height * scale) as i32);
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW, name, w!("Nock 选项"), WS_POPUP | WS_SYSMENU,
                work.left + (work.right - work.left - pw) / 2,
                work.top + (work.bottom - work.top - ph) / 2,
                pw, ph, None, None, Some(hinst), None,
            )?
        };
        Ok(Self {
            hwnd, gfx, scale, width, height, monitors: monitor_count(),
            autostart: sys::autostart_enabled(), scene: 0, category: Category::Display,
            scroll: 0.0, scroll_max: 0.0, track: None, scroll_grab: None, source_drag: None, source_test: None, source_editing: false,
            ocr: ocr::State::default(),
            about: Default::default(),
            hits: Vec::new(), hot: None, focus: None, tracking: false, status: "", recording: None, key_error: None,
        })
    }

    fn side(&self) -> f32 { if self.width < 470.0 { 124.0 } else { 155.0 } }

    fn view(&self) -> Rect {
        Rect::new(self.side() + 16.0, 108.0, self.width - self.side() - 34.0, self.height - 170.0)
    }

    fn bounds(&self) -> RECT {
        let mut bounds = RECT::default();
        unsafe { let _ = GetWindowRect(self.hwnd, &mut bounds); }
        bounds
    }

    fn reflow(&mut self, bounds: RECT, new_scale: Option<f32>) {
        // A window can straddle two monitors. Resolve its screen from the full
        // rectangle, and use the DPI Windows supplied during a DPI transition.
        let monitor = unsafe { MonitorFromRect(&bounds, MONITOR_DEFAULTTONEAREST) };
        let work = screen_work_area(monitor);
        let scale = new_scale.unwrap_or_else(|| sys::scale_of(monitor));
        let (width, height) = metrics(work, scale);
        if (self.width, self.height, self.scale) != (width, height, scale) {
            if let Ok(gfx) = Gfx::new((width * scale).ceil() as i32, (height * scale).ceil() as i32, scale) {
                (self.gfx, self.width, self.height, self.scale) = (gfx, width, height, scale);
            }
        }
        let (pw, ph) = ((self.width * self.scale).round() as i32, (self.height * self.scale).round() as i32);
        unsafe {
            let _ = SetWindowPos(self.hwnd, None,
                bounds.left.clamp(work.left, (work.right - pw).max(work.left)),
                bounds.top.clamp(work.top, (work.bottom - ph).max(work.top)),
                pw, ph, SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }

    fn paint(&mut self, cfg: &store::Config, accent: Color) -> Result<()> {
        let (pw, ph) = ((self.width * self.scale).round() as i32, (self.height * self.scale).round() as i32);
        let g = &self.gfx;
        let f = &g.fonts;
        let mut hits = Vec::new();
        g.begin(pw, ph)?;
        let bounds = Rect::new(0.5, 0.5, self.width - 1.0, self.height - 1.0);
        g.fill_rrect(bounds, 20.0, BG);
        let footer = self.height - FOOTER;
        g.fill_rrect(Rect::new(1.0, HEADER, self.side() - 1.0, footer - HEADER), 0.0, SIDE);
        g.fill_rrect(Rect::new(self.side(), HEADER, 1.0, footer - HEADER), 0.0, LINE);
        g.fill_rrect(Rect::new(1.0, HEADER - 1.0, self.width - 2.0, 1.0), 0.0, LINE);
        g.fill_rrect(Rect::new(1.0, footer, self.width - 2.0, 1.0), 0.0, LINE);
        g.stroke_rrect(bounds, 20.0, LINE, 1.0);

        let mark = Rect::new(19.0, 20.0, 23.0, 14.0);
        g.stroke_rrect(mark, 7.0, LINE, 1.0);
        g.fill_rrect(Rect::new(mark.cx() - 3.5, mark.cy() - 1.0, 7.0, 2.0), 1.0, accent);
        g.text("Nock 选项", Rect::new(52.0, 0.0, 210.0, HEADER), &f.heading, TEXT, Align::Left);
        let close = Rect::new(self.width - 48.0, 9.0, 34.0, 34.0);
        self.draw_hit(Action::Close, close, &mut hits, false, accent, false);
        g.icon('\u{E711}', close, &f.icon16, MUTED);

        let mut heading = "";
        let step = ((footer - HEADER - 18.0) / CATEGORIES.len() as f32).min(40.0);
        for (i, &(category, label, glyph)) in CATEGORIES.iter().enumerate() {
            let r = Rect::new(9.0, HEADER + 10.0 + i as f32 * step, self.side() - 18.0, step - 3.0);
            let current = self.category == category;
            self.draw_hit(Action::Category(category), r, &mut hits, false, accent, current);
            if current {
                heading = label;
                g.fill_rrect(Rect::new(r.x, r.cy() - 8.0, 3.0, 16.0), 1.0, accent);
            }
            let ink = if current { accent } else { MUTED };
            let (offset, font) = if r.w < 120. { (30., &f.small) } else { (35., &f.tab) };
            g.icon(glyph, Rect::new(r.x + 7., r.y, 20., r.h), &f.icon16, ink);
            g.text(label, Rect::new(r.x + offset, r.y, r.w - offset - 2., r.h), font, ink, Align::Left);
            if category == Category::About && self.about.badge() {
                g.fill_circle(r.x + r.w - 12., r.cy(), 3., Color::rgb(77, 162, 255));
            }
        }
        let view = self.view();
        g.text(heading, Rect::new(view.x, 68.0, view.w, 30.0), &f.panel_title, TEXT, Align::Left);
        if self.category == Category::Keys && view.w >= 350.0 {
            g.text("点击组合键录入，或点铅笔手动输入", Rect::new(view.x + 80.0, 68.0, view.w - 80.0, 30.0), &f.small, MUTED, Align::Right);
        }
        let length = if self.category == Category::Tabs { self.tabs_height(view, cfg) }
            else if self.category == Category::About { self.about_height(view) }
            else if self.category == Category::Keys { keys::height(view, cfg) }
            else if self.category == Category::Media { lyrics::height(cfg) }
            else { self.category.groups().iter().map(|g| group_height(g, self.ocr.rows(g, cfg))).sum() };
        self.scroll_max = (length - view.h).max(0.0);
        self.scroll = self.scroll.clamp(0.0, self.scroll_max);
        g.clipped(view, || {
            let y = view.y - self.scroll;
            if self.category == Category::Tabs {
                self.draw_tabs(view, y, cfg, accent, &mut hits);
            } else if self.category == Category::About {
                self.draw_about(view, y, cfg, accent, &mut hits);
            } else if self.category == Category::Keys {
                self.draw_keys(view, y, cfg, accent, &mut hits);
            } else if self.category == Category::Media {
                self.draw_media(view,y,cfg,accent,&mut hits);
            } else {
                self.draw_groups(view, y, cfg, accent, &mut hits);
            }
        });
        self.track = (self.scroll_max > 0.0).then(|| Rect::new(view.x + view.w + 4.0, view.y, 10.0, view.h));
        if let Some(track) = self.track {
            let thumb = self.scroll_thumb(track);
            g.fill_rrect(Rect::new(track.cx() - 1.5, track.y, 3.0, track.h), 1.5, LINE);
            g.fill_rrect(Rect::new(track.cx() - 1.5, thumb.y, 3.0, thumb.h), 1.5, MUTED.fade(0.65));
        }
        let status = if self.category == Category::Media && !cfg.lyrics_sources.is_empty()
            && !cfg.lyrics_sources.iter().any(|s| s.enabled) {
            "所有歌词来源均已禁用，请启用至少一个来源"
        } else if self.status.is_empty() && self.category == Category::About {
            concat!("基于 Nock ", env!("CARGO_PKG_VERSION"), "  ·  MIT License")
        } else if self.status.is_empty() { "更改即时生效" } else { self.status };
        let status = if self.recording.is_some() {
            "请按组合键，Esc 取消，Delete 清除"
        } else {
            match self.hot {
                Some(Action::TypeKey(_)) => "手动填写组合键，避免触发其他应用的快捷键",
                Some(Action::DefaultKey(_)) => "恢复此项的默认快捷键",
                Some(Action::ClearKey(_)) => "清除此项快捷键",
                Some(Action::Record(_)) => "点击后按下组合键，Esc 取消",
                _ => status,
            }
        };
        let download_error = self.ocr.failed.filter(|_| self.category == Category::System)
            .map(|reason| format!("{reason}，可点「手动安装」"));
        let ink = if self.key_error.is_some() || download_error.is_some() { Color::rgb(255, 164, 137) } else { MUTED };
        if let Some(test) = self.source_test.as_ref().filter(|t| self.category == Category::Media && self.key_error.is_none() && !t.heading.is_empty()) {
            g.text(&test.heading, Rect::new(19., footer + 4., self.width - 174., 18.), &f.tiny, MUTED, Align::Left);
            let color = match test.ok {Some(true) => Color::rgb(144, 207, 159), Some(false) => Color::rgb(255, 164, 137), None => MUTED};
            g.text(&test.message, Rect::new(19., footer + 23., self.width - 174., 22.), &f.small, color, Align::Left);
        } else {
            g.text(self.key_error.as_deref().or(download_error.as_deref()).unwrap_or(status), Rect::new(19.0, footer, self.width - 174.0, FOOTER), &f.small, ink, Align::Left);
        }
        let folder = Rect::new(self.width - 142.0, footer + 9.0, 127.0, 32.0);
        g.fill_rrect(folder, 10., PANEL_FIELD);
        self.draw_hit(Action::Run(Command::OpenFolder), folder, &mut hits, false, accent, false);
        g.icon('\u{E838}', Rect::new(folder.x + 5.0, folder.y, 22.0, folder.h), &f.icon14, accent);
        g.text("打开设置文件夹", Rect::new(folder.x + 28.0, folder.y, folder.w - 28.0, folder.h), &f.small, TEXT, Align::Left);

        g.end()?;
        let window = self.bounds();
        g.present(self.hwnd, window.left, window.top, pw, ph)?;
        self.hits = hits;
        Ok(())
    }

    fn draw_hit(&self, action: Action, r: Rect, hits: &mut Vec<Hit>, content: bool, accent: Color, selected: bool) {
        hits.push(Hit { rect: r, action, content });
        // Keep the hover and focus outline visible around the switch without enlarging its hit area.
        let r = if matches!(action, Action::Toggle(_) | Action::Tab(_) | Action::SourceToggle(_)) {
            Rect::new(r.x - 3., r.y - 3., r.w + 6., r.h + 6.)
        } else { r };
        if selected {
            self.gfx.fill_rrect(r, 10.0, ui::selection(accent));
        } else if self.hot == Some(action) {
            self.gfx.fill_rrect(r, 10.0, HOVER);
        }
        if self.focus == Some(action) {
            self.gfx.stroke_rrect(r, 10.0, accent, 1.0);
        }
    }

    fn draw_switch(&self, row: Rect, action: Option<Action>, on: bool, accent: Color, hits: &mut Vec<Hit>) {
        let r = switch_rect(row);
        if let Some(action) = action {
            self.draw_hit(action, r, hits, true, accent, false);
        }
        self.gfx.fill_rrect(r, 9.0, if on { accent } else { ui::SWITCH_OFF });
        self.gfx.fill_circle(r.x + if on { 25.0 } else { 9.0 }, r.cy(), 6., Color::white(1.));
    }

    fn draw_groups(&self, view: Rect, mut y: f32, cfg: &store::Config, accent: Color, hits: &mut Vec<Hit>) {
        let g = &self.gfx;
        let f = &g.fonts;
        for group in self.category.groups() {
            if !group.title.is_empty() {
                g.text(group.title, Rect::new(view.x + 1.0, y, view.w, 23.0), &f.menu, MUTED, Align::Left);
                y += 27.0;
            }
            let rows = self.ocr.rows(group, cfg);
            let height: f32 = rows.iter().map(row_height).sum();
            let card = Rect::new(view.x, y, view.w, height);
            g.fill_rrect(card, 14., GROUP);
            for (i, row) in rows.iter().enumerate() {
                let r = Rect::new(view.x + 11.0, y, view.w - 22.0, row_height(row));
                if i > 0 { g.fill_rrect(Rect::new(r.x, r.y, r.w, 1.0), 0.0, LINE); }
                let mut text = Rect::new(r.x + 1.0, r.y, r.w - 45.0, r.h);
                match row.action {
                    Action::Toggle(switch) => {
                        self.draw_switch(r, Some(row.action), switch.value(cfg, self.autostart), accent, hits);
                    }
                    Action::Pick(choice) => {
                        let play_width = if choice == Choice::Scene { 53.0 } else { 0.0 };
                        let select_width = (r.w * 0.48).min(if play_width > 0.0 { 180.0 } else { 140.0 });
                        let button = Rect::new(r.x + r.w - select_width - play_width, r.cy() - 15.0, select_width, 30.0);
                        let selectable = (choice != Choice::Monitor || self.monitors > 1)
                            && (choice != Choice::OcrModel || !self.ocr.downloading());
                        g.fill_rrect(button, 10., PANEL_FIELD);
                        if selectable {
                            self.draw_hit(row.action, button, hits, true, accent, false);
                            g.icon('\u{E70D}', Rect::new(button.x + button.w - 21.0, button.y, 19.0, button.h), &f.icon14, MUTED);
                        }
                        let value = choice.label(choice.value(cfg, self));
                        let w = button.w - if selectable { 24.0 } else { 11.0 };
                        g.text(&value, Rect::new(button.x + 7.0, button.y, w - 5.0, button.h), &f.small, TEXT, Align::Left);
                        text.w = (button.x - text.x - 6.0).max(1.0);
                        if choice == Choice::Scene {
                            let play = Rect::new(r.x + r.w - 47.0, button.y, 47.0, button.h);
                            g.fill_rrect(play, 10., PANEL_FIELD);
                            self.draw_hit(Action::Run(Command::PlayScene), play, hits, true, accent, false);
                            g.text("播放", play, &f.small, TEXT, Align::Center);
                        }
                    }
                    Action::Run(Command::OcrDownload | Command::OcrCheck) => {
                        self.draw_ocr_actions(r, cfg, accent, hits, row.action == Action::Run(Command::OcrCheck));
                        y += r.h;
                        continue;
                    }
                    Action::Run(command) => {
                        self.draw_hit(row.action, r, hits, true, accent, false);
                        if matches!(command, Command::DateSettings) {
                            let sample = crate::datetime::date(cfg, false);
                            let width = (r.w - 126.0).max(10.0);
                            g.text(&sample, Rect::new(r.x + r.w - width - 27.0, r.y, width, r.h),
                                &f.small, MUTED, Align::Right);
                            text.w = 96.0;
                        }
                        g.icon('\u{E76C}', Rect::new(r.x + r.w - 19.0, r.y, 19.0, r.h), &f.icon14, MUTED);
                    }
                    _ => {}
                }
                if !row.detail.is_empty() {
                    text.y += (r.h - 42.) / 2.;
                    text.h = 23.0;
                    let detail = match row.action {
                        Action::Run(Command::NotesFolder) if !cfg.notes_dir.is_empty() => &cfg.notes_dir,
                        Action::Run(Command::OcrComponent) if !cfg.ocr_dir.is_empty() => &cfg.ocr_dir,
                        Action::Run(Command::OcrModels) if !cfg.ocr_models.is_empty() => &cfg.ocr_models,
                        _ => row.detail,
                    };
                    g.text(detail, Rect::new(text.x, text.y + 23.0, text.w, 17.0), &f.small, MUTED, Align::Left);
                }
                g.text(row.label, text, &f.tab, TEXT, Align::Left);
                y += r.h;
            }
            y += 11.0;
        }
    }

    fn preview_rows(&self, view: Rect, cfg: &store::Config, mut draw: impl FnMut(Page, Rect)) -> f32 {
        let mut x = 8.0;
        let mut y = 6.0;
        for page in cfg.tab_order.iter().copied().filter(|page| page.visible(cfg.hidden_tabs)) {
            let width = ui::tab_label(page).chars().count() as f32 * 13.0 + 11.0;
            if x + width > view.w - 5.0 && x > 8.0 {
                x = 8.0;
                y += 25.0;
            }
            draw(page, Rect::new(x, y, width, 23.0));
            x += width + 3.0;
        }
        y + 30.0
    }

    fn tab_columns(view: Rect) -> usize {
        if view.w >= 330. { 2 } else { 1 }
    }

    fn tabs_height(&self, view: Rect, cfg: &store::Config) -> f32 {
        let rows = cfg.tab_order.len().div_ceil(Self::tab_columns(view));
        self.preview_rows(view, cfg, |_, _| {}) + 11.0 + rows as f32 * 44.0 + 28.0 + 11.0 + 58.0
    }

    fn draw_tabs(&self, view: Rect, y: f32, cfg: &store::Config, accent: Color, hits: &mut Vec<Hit>) {
        let g = &self.gfx;
        let f = &g.fonts;
        let preview_height = self.preview_rows(view, cfg, |_, _| {});
        g.fill_rrect(Rect::new(view.x, y, view.w, preview_height), 14., GROUP);
        let mut first = true;
        self.preview_rows(view, cfg, |page, mut r| {
            r.x += view.x;
            r.y += y;
            if first { g.fill_rrect(r, 11.0, ui::selection(accent)); }
            g.text(ui::tab_label(page), r, &f.tab, if first { accent } else { MUTED }, Align::Center);
            first = false;
        });
        let y = y + preview_height + 11.0;
        let only_one = cfg.tab_order.iter().filter(|page| page.visible(cfg.hidden_tabs)).count() == 1;
        let columns = Self::tab_columns(view);
        let rows_h = cfg.tab_order.len().div_ceil(columns) as f32 * 44.0;
        g.fill_rrect(Rect::new(view.x, y, view.w, rows_h), 14., GROUP);
        let column_w = view.w / columns as f32;
        for (i, &page) in cfg.tab_order.iter().enumerate() {
            let r = Rect::new(view.x + 10.0 + (i % columns) as f32 * column_w, y + (i / columns) as f32 * 44.0, column_w - 20.0, 44.0);
            if i >= columns { g.fill_rrect(Rect::new(r.x, r.y, r.w, 1.0), 0.0, LINE); }
            let visible = page.visible(cfg.hidden_tabs);
            let locked = visible && only_one;
            self.draw_switch(r, (!locked).then_some(Action::Tab(page)), visible,
                if locked { accent.fade(0.6) } else { accent }, hits);
            g.text(ui::tab_label(page), Rect::new(r.x, r.y, r.w - 98.0, r.h), &f.tab, TEXT, Align::Left);
            for (down, enabled, label, x) in [
                (false, i > 0, "↑", r.x + r.w - 96.0),
                (true, i + 1 < cfg.tab_order.len(), "↓", r.x + r.w - 70.0),
            ] {
                let arrow = Rect::new(x, r.y + 8.0, 24.0, 28.0);
                if enabled { self.draw_hit(Action::MoveTab(page, down), arrow, hits, true, accent, false); }
                g.text(label, arrow, &f.small, if enabled { TEXT } else { MUTED.fade(0.38) }, Align::Center);
            }
        }
        g.text("用 ↑ ↓ 调整顺序，至少保留一个标签。", Rect::new(view.x, y + rows_h + 6.0, view.w, 20.0), &f.small, MUTED, Align::Left);
        // Fixed tab when the panel is opened by a mouse click.
        let card_y = y + rows_h + 32.0;
        g.fill_rrect(Rect::new(view.x, card_y, view.w, 58.0), 14., GROUP);
        let r = Rect::new(view.x + 11.0, card_y, view.w - 22.0, 58.0);
        let action = Action::Pick(Choice::ActivatePage);
        let button_w = (r.w * 0.48).min(140.);
        let button = Rect::new(r.x + r.w - button_w, r.cy() - 15.0, button_w, 30.0);
        g.fill_rrect(button, 10., PANEL_FIELD);
        self.draw_hit(action, button, hits, true, accent, false);
        g.icon('\u{E70D}', Rect::new(button.x + button.w - 21.0, button.y, 19.0, button.h), &f.icon14, MUTED);
        let value = Choice::ActivatePage.label(Choice::ActivatePage.value(cfg, self));
        g.text(&value, Rect::new(button.x + 7.0, button.y, button.w - 31.0, button.h), &f.small, TEXT, Align::Left);
        let label_w = r.w - button_w - 10.;
        let label = if label_w < 120. { "默认标签" } else { "鼠标点击激活时显示" };
        g.text(label, Rect::new(r.x + 1.0, r.y + 7.0, label_w, 23.0), &f.tab, TEXT, Align::Left);
        g.text("点击刘海或托盘图标时切换，媒体仅在播放或暂停时生效", Rect::new(r.x + 1.0, r.y + 29.0, label_w, 18.0), &f.small, MUTED, Align::Left);
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits.iter().rev().find(|hit| hit.rect.contains(x, y) && (!hit.content || self.view().contains(x, y))).copied()
    }

    fn scroll_thumb(&self, track: Rect) -> Rect {
        let height = (track.h * track.h / (track.h + self.scroll_max)).clamp(20.0, track.h - 1.0);
        Rect::new(track.x, track.y + (track.h - height) * self.scroll / self.scroll_max, track.w, height)
    }

    fn scroll_to(&mut self, offset: f32) {
        self.recording = None;
        self.scroll = offset.clamp(0.0, self.scroll_max);
        self.hot = None;
    }

    fn drag_scroll(&mut self, y: f32) {
        if let (Some(track), Some(grab)) = (self.track, self.scroll_grab) {
            let travel = track.h - self.scroll_thumb(track).h;
            self.scroll_to((y - track.y - grab) / travel * self.scroll_max);
        }
    }

    fn focus_next(&mut self, backwards: bool) {
        if self.hits.is_empty() { return; }
        let len = self.hits.len();
        let i = self.hits.iter().position(|hit| Some(hit.action) == self.focus);
        let next = match (i, backwards) {
            (None, false) => 0,
            (None, true) => len - 1,
            (Some(i), false) => (i + 1) % len,
            (Some(i), true) => (i + len - 1) % len,
        };
        let hit = self.hits[next];
        self.focus = Some(hit.action);
        if hit.content {
            let view = self.view();
            let shift = if hit.rect.y < view.y { hit.rect.y - view.y }
                else { (hit.rect.y + hit.rect.h - view.y - view.h).max(0.0) };
            self.scroll_to(self.scroll + shift);
        }
    }
}

fn row_height(row: &Row) -> f32 {
    match row.action {
        Action::Run(Command::OcrComponent | Command::OcrModels) => 46.,
        Action::Run(Command::OcrDownload) => 62.,
        Action::Run(Command::OcrCheck) | Action::Pick(Choice::OcrLayout | Choice::OcrModel) | Action::Toggle(Switch::Ocr) => 36.,
        _ if row.detail.is_empty() => 47.,
        _ => 54.,
    }
}

fn group_height(group: &Group, rows: &[Row]) -> f32 {
    rows.iter().map(row_height).sum::<f32>() + 11.0 + if group.title.is_empty() { 0.0 } else { 27.0 }
}

fn switch_rect(row: Rect) -> Rect {
    Rect::new(row.x + row.w - 34.0, row.cy() - 9.0, 34.0, 18.0)
}

fn monitor_count() -> u8 { sys::monitors().len().clamp(1, 16) as u8 }

pub(crate) fn request_open(hwnd: HWND) {
    unsafe { let _ = PostMessageW(Some(hwnd), WM_OPEN, WPARAM(0), LPARAM(0)); }
}


pub(crate) fn visible_window(app: &App) -> Option<HWND> {
    app.options.as_ref().map(|options| options.hwnd).filter(|&hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
}

pub(crate) fn open(app: &mut App) {
    open_with_ocr_error(app, None);
}

fn open_with_ocr_error(app: &mut App, problem: Option<&'static str>) {
    let accent = app.theme_color();
    if app.launcher_open() {
        app.close_launcher();
    }
    if app.options.is_none() {
        app.options = Options::new(sys::pick_monitor(app.cfg.monitor)).ok();
    }
    if let Some(options) = &mut app.options {
        options.monitors = monitor_count();
        options.autostart = sys::autostart_enabled();
        options.recording = None;
        options.key_error = None;
        options.status = "";
        options.ocr.refresh(&app.cfg);
        options.about = app.updates.view.clone();
        if let Some(problem) = problem {
            options.ocr.paths = true;
            options.category = Category::System;
            options.scroll = f32::MAX;
            options.focus = Some(Action::Run(Command::OcrModels));
            options.key_error = Some(problem.into());
        }
        options.reflow(options.bounds(), None);
        if options.paint(&app.cfg, accent).is_ok() {
            unsafe {
                let _ = ShowWindow(options.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(options.hwnd);
            }
        }
    }
}

pub(crate) fn display_changed(app: &App) {
    if let Some(hwnd) = visible_window(app) {
        unsafe { let _ = PostMessageW(Some(hwnd), WM_REPOSITION, WPARAM(0), LPARAM(0)); }
    }
}


pub(crate) fn redraw(app: &mut App) {
    let accent = app.theme_color();
    if let Some(options) = &mut app.options {
        if options.about != app.updates.view {
            options.about.clone_from(&app.updates.view);
        }
        let _ = options.paint(&app.cfg, accent);
    }
}

fn folder(owner: HWND, title: &str, current: Option<&Path>) -> Option<String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoTaskMemFree, IBindCtx, CLSCTX_INPROC_SERVER,
    };
    use windows::Win32::UI::Shell::*;
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        dialog
            .SetOptions(
                dialog.GetOptions().ok()?
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .ok()?;
        if let Some(path) = current {
            let item: Result<IShellItem> =
                SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None::<&IBindCtx>);
            if let Ok(item) = item {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let raw = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

fn select_value(app: &App, choice: Choice, rect: Rect) -> Option<u16> {
    let options = app.options.as_ref()?;
    let hwnd = options.hwnd;
    let scale = options.scale;
    let current = choice.value(&app.cfg, options);
    let entries: Vec<(u16, String)> = if choice == Choice::Monitor {
        std::iter::once(0).chain(2..=options.monitors as u16).map(|id| (id, choice.label(id))).collect()
    } else if choice == Choice::ActivatePage {
        let mut list = vec![(0u16, "上次使用".to_owned())];
        for page in app.cfg.tab_order.iter().copied().filter(|p| p.visible(app.cfg.hidden_tabs)) {
            list.push((page.code() as u16, ui::tab_label(page).to_owned()));
        }
        list
    } else {
        choice.entries().iter().map(|&(id, name)| (id, name.to_owned())).collect()
    };
    options_menu(hwnd, scale, rect, Some(current), &entries)
}

fn options_menu(hwnd: HWND, scale: f32, rect: Rect, current: Option<u16>, entries: &[(u16, String)]) -> Option<u16> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let mut at = POINT { x: (rect.x * scale).round() as i32, y: ((rect.y + rect.h) * scale).round() as i32 };
        let _ = ClientToScreen(hwnd, &mut at);
        for (index, (id, label)) in entries.iter().enumerate() {
            let mark = if Some(*id) == current { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, MF_STRING | mark, index + 1, &HSTRING::from(label));
        }
        let result = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        entries.get((result.0 as usize).wrapping_sub(1)).map(|&(id, _)| id)
    }
}

fn notes_folder(owner: HWND, rect: Rect, scale: f32, custom: String) {
    let current = crate::notes::directory(&custom);
    let mut items = vec![(1, "选择文件夹…".into()), (2, "打开当前文件夹".into())];
    if !custom.is_empty() { items.push((3, "恢复默认位置".into())); }
    let dir = match options_menu(owner, scale, rect, None, &items) {
        Some(1) => {
            let Some(path) = folder(owner, "选择笔记保存位置", Some(&current)) else { return };
            std::path::PathBuf::from(path)
        }
        Some(2) => {
            if custom.is_empty() { let _ = std::fs::create_dir_all(&current); }
            return sys::open(&current.to_string_lossy(), "");
        }
        Some(3) => crate::notes::directory(""),
        _ => return,
    };
    if dir == current { return; }
    let path = dir.join("notes.db");
    let existing = path.exists();
    if existing {
        let question = format!("目标文件夹已有笔记，要切换到这份笔记吗？\n\n{}\n\n当前笔记将保留在原目录，两份笔记不会合并或互相覆盖。", path.display());
        if unsafe { MessageBoxW(Some(owner), &HSTRING::from(question), w!("笔记保存位置"), MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) } != IDYES { return; }
    }
    // The picker and confirmation dialog both run nested message loops.
    let Some(app) = crate::app().filter(|a| a.cfg.notes_dir == custom && a.options.as_ref().is_some_and(|o| o.hwnd == owner)) else { return };
    match crate::notes::change_directory(&mut app.cfg, &dir, existing) {
        Ok(status) => {
            if let Some(options) = &mut app.options { options.status = status; }
            redraw(app);
        }
        Err(reason) => unsafe {
            MessageBoxW(Some(owner), &HSTRING::from(reason), w!("笔记保存位置"), MB_OK | MB_ICONWARNING);
        }
    }
}

fn activate(app: &mut App, hit: Hit) {
    let Some(options) = &mut app.options else { return };
    options.status = "";
    let previous = options.recording.take();
    options.key_error = None;
    let scene = options.scene;
    match hit.action {
        Action::Update(action) => {
            app.updates.action(app.hwnd, &mut app.cfg, action);
            app.render();
        }
        Action::Category(category) => {
            options.cancel_source_drag();
            if options.category != category {
                options.category = category;
                options.scroll = 0.0;
            }
        }
        Action::Close => {
            options.cancel_source_drag();
            if let Some(test) = &mut options.source_test { test.cancel(); }
            options.focus = None;
            options.hot = None;
            unsafe { let _ = ShowWindow(options.hwnd, SW_HIDE); }
            return;
        }
        Action::Record(command) => {
            if previous != Some(command) { options.recording = Some(command); }
        }
        Action::TypeKey(command) => keys::type_key(app, command),
        Action::ClearKey(command) => keys::apply(app, command, None),
        Action::DefaultKey(command) => keys::apply(app, command, command.default_key()),
        Action::Tab(page) => app.toggle_tab(page),
        Action::MoveTab(page, down) => app.move_tab(page, down),
        Action::SourceAdd | Action::SourceEdit(_) => {
            if options.source_editing { return; }
            let index = if let Action::SourceEdit(i) = hit.action { Some(i) } else { None };
            options.source_editing = true;
            // The modal loop dispatches other window messages. Pass owned data,
            // then reacquire the current app/window only after the dialog exits.
            return lyrics::edit(options.hwnd, index, app.cfg.lyrics_sources.clone());
        }
        Action::SourceDelete(index) => lyrics::delete(app,index),
        Action::SourceTest(index) => lyrics::test(app,index),
        Action::SourceToggle(index) => lyrics::toggle(app,index),
        Action::SourceDrag(_) => {},
        Action::Toggle(switch) => switch.toggle(app),
        Action::Pick(choice) => {
            if let Some(value) = select_value(app, choice, hit.rect) {
                choice.apply(app, value);
            }
        }
        Action::Run(command) => match command {
            Command::NotesFolder => return notes_folder(options.hwnd, hit.rect, options.scale, app.cfg.notes_dir.clone()),
            Command::OcrComponent | Command::OcrModels => {
                return ocr::pick(options.hwnd, command, crate::app::OcrPaths::from_config(&app.cfg).ok());
            }
            Command::OcrReset => ocr::reset(app),
            Command::OcrCheck => {
                options.ocr.failed = None;
                options.ocr.refresh(&app.cfg);
                let status = app.check_ocr();
                if let Some(options) = &mut app.options { options.status = status; }
            }
            Command::OcrDownload => ocr::download_or_cancel(app),
            Command::OcrManual => ocr::manual(options, hit.rect, app.cfg.ocr_model),
            Command::OcrPaths => {
                options.ocr.paths = !options.ocr.paths;
                options.scroll = f32::MAX;
            }
            Command::LyricsReload => app.reload_lyrics(),
            Command::DateSettings => crate::datetime::settings(options.hwnd, app),
            Command::OpenFolder => sys::open(&store::data_dir().to_string_lossy(), ""),
            Command::EditApps => sys::open("notepad.exe", &format!("\"{}\"", store::apps_path().display())),
            Command::ReloadApps => {
                app.reload_apps();
                if let Some(options) = &mut app.options { options.status = "已重新加载固定的应用"; }
            }
            Command::InstallSearch | Command::UninstallSearch => {
                let uninstall = matches!(command, Command::UninstallSearch);
                match sys::search_service_exe() {
                    Some(exe) => {
                        options.status = if uninstall {
                            "正在请求管理员权限卸载搜索服务…"
                        } else {
                            "正在请求管理员权限安装搜索服务…"
                        };
                        sys::search_service(app.hwnd.0 as isize, &exe, uninstall);
                    }
                    None => options.status = "未找到 rs.exe，请将其与 Nock.exe 放在同一目录",
                }
            }
            Command::PickTc => {
                if let Some(exe) = crate::shelf::pick_totalcmd(options.hwnd, &app.cfg.tc_path) {
                    app.cfg.tc_path = exe;
                    app.cfg.reveal_tc = true;
                    store::save_config(&app.cfg);
                    if let Some(options) = &mut app.options { options.status = "已选择 Total Commander 程序"; }
                }
            }
            Command::EditTcArgs => {
                let shown = app.cfg.tc_args.clone();
                let hint = "占位符 {path} 为完整路径，{dir} 为所在目录（自动加引号）\n\
                    参考示例：/O /T /A /P {path}（定位文件，不进入压缩包）\n\
                    参数完全由你设置；留空仅传路径，无占位符时末尾附加路径";
                if let Some(values) = crate::forms::edit(
                    options.hwnd,
                    "Total Commander 定位参数",
                    '\u{E756}',
                    vec![crate::forms::text("参数模板", &shown)],
                    hint,
                    |_| None,
                ) {
                    let raw = values[0]
                        .replace(['\r', '\n'], " ")
                        .trim()
                        .to_string();
                    app.cfg.tc_args = raw;
                    let custom = !app.cfg.tc_args.is_empty();
                    if custom {
                        app.cfg.reveal_tc = true;
                    }
                    store::save_config(&app.cfg);
                    if let Some(options) = &mut app.options {
                        options.status = if custom {
                            "已保存 Total Commander 定位参数"
                        } else {
                            "已清空定位参数，仅传入路径"
                        };
                    }
                }
            }
            Command::EditTcOpenArgs => {
                let shown = app.cfg.tc_open_args.clone();
                let hint = "占位符 {path} 为要打开的文件夹路径，{dir} 为其父目录（自动加引号）\n\
                    参考示例：/O /T {path}；参数完全由你设置\n\
                    留空仅传路径，无占位符时末尾附加路径";
                if let Some(values) = crate::forms::edit(
                    options.hwnd,
                    "Total Commander 打开目录参数",
                    '\u{E756}',
                    vec![crate::forms::text("参数模板", &shown)],
                    hint,
                    |_| None,
                ) {
                    let raw = values[0]
                        .replace(['\r', '\n'], " ")
                        .trim()
                        .to_string();
                    app.cfg.tc_open_args = raw;
                    let custom = !app.cfg.tc_open_args.is_empty();
                    if custom {
                        app.cfg.reveal_tc = true;
                    }
                    store::save_config(&app.cfg);
                    if let Some(options) = &mut app.options {
                        options.status = if custom {
                            "已保存 Total Commander 打开目录参数"
                        } else {
                            "已清空打开目录参数，仅传入路径"
                        };
                    }
                }
            }
            Command::PlayScene => app.play_scene(scene as usize),
            Command::PreviewNotice => {
                let shown=app.preview_notices();
                if let Some(options)=&mut app.options {
                    options.status=if shown {"预览已显示"}else{"请先收起或显示刘海，并等待当前提醒结束"};
                }
            }
        },
    }
    redraw(app);
}

pub(crate) fn search_service_finished(app: &mut App, wp: usize) {
    if wp & 0xff == 0 { app.updates.view.service = false; app.render(); }
    let uninstall = (wp >> 8) != 0;
    let status = match (wp & 0xff, uninstall) {
        (0, false) => "搜索服务已安装并启动",
        (0, true) => "搜索服务已卸载",
        (1, _) => "已取消搜索服务操作",
        _ => "搜索服务操作失败",
    };
    if let Some(options) = &mut app.options { options.status = status; }
    if visible_window(app).is_some() { redraw(app); }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Only input and asynchronous layout messages need app state. In particular,
    // moving or presenting the layered window can synchronously send other messages.
    if !matches!(msg, WM_CLOSE | WM_NCHITTEST | WM_MOUSEMOVE | crate::WM_MOUSELEAVE | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_CAPTURECHANGED | WM_MOUSEWHEEL | WM_KEYDOWN | WM_SYSKEYDOWN | WM_KILLFOCUS | WM_DPICHANGED | WM_REPOSITION | WM_TIMER | crate::lyrics::probe::WM_READY | ocr::download::READY)
    {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    }
    let Some(app) = crate::app() else { return LRESULT(0) };
    let Some(options) = app.options.as_mut().filter(|option| option.hwnd == hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    };
    let (x, y) = (crate::lo(lp) as f32 / options.scale, crate::hi(lp) as f32 / options.scale);
    match msg {
        ocr::download::READY => ocr::finish_download(app),
        WM_TIMER if wp.0 == ocr::PROGRESS_TIMER => {
            if options.category == Category::System && visible_window(app).is_some() { redraw(app); }
        }
        crate::lyrics::probe::WM_READY => {
            if !options.source_editing && options.source_test.as_mut().is_some_and(|t| t.poll()) {
                redraw(app);
            }
        }
        WM_NCHITTEST => {
            let bounds = options.bounds();
            let x = x - bounds.left as f32 / options.scale;
            let y = y - bounds.top as f32 / options.scale;
            return LRESULT(if (0.0..HEADER).contains(&y) && x < options.width - 48.0 { HTCAPTION } else { HTCLIENT } as isize);
        }
        WM_CLOSE => activate(app, Hit { rect: Rect::new(0.0, 0.0, 0.0, 0.0), action: Action::Close, content: false }),
        WM_MOUSEMOVE => {
            if options.source_drag.is_some() {
                options.move_source_drag(y);
                redraw(app);
            } else if options.scroll_grab.is_some() {
                options.drag_scroll(y);
                redraw(app);
            } else {
                if !options.tracking {
                    let mut track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    options.tracking = unsafe { TrackMouseEvent(&mut track).is_ok() };
                }
                let hot = options.hit_at(x, y).map(|hit| hit.action);
                if hot != options.hot {
                    options.hot = hot;
                    redraw(app);
                }
            }
        }
        crate::WM_MOUSELEAVE => {
            options.tracking = false;
            options.hot = None;
            redraw(app);
        }
        WM_LBUTTONDOWN => {
            options.focus = None;
            if let Some(track) = options.track.filter(|track| track.contains(x, y)) {
                let thumb = options.scroll_thumb(track);
                options.scroll_grab = Some(if thumb.contains(x, y) { y - thumb.y } else { thumb.h / 2.0 });
                unsafe { SetCapture(hwnd); }
                options.drag_scroll(y);
                redraw(app);
            } else if let Some(hit) = options.hit_at(x, y) {
                if let Action::SourceDrag(index)=hit.action {
                    options.begin_source_drag(index,hit.rect,y,app.cfg.lyrics_sources.len());
                    redraw(app);
                } else {activate(app, hit);}
            } else if options.recording.take().is_some() {
                redraw(app);
            }
        }
        WM_LBUTTONUP => {
            if options.source_drag.is_some() {
                if let Some((from,to))=options.end_source_drag() {lyrics::move_source(app,from,to);}
                redraw(app);
            } else if options.scroll_grab.take().is_some() {
                unsafe { let _ = ReleaseCapture(); }
            }
        }
        WM_CAPTURECHANGED => {
            options.scroll_grab = None;
            options.cancel_source_drag();
            redraw(app);
        }
        WM_TIMER if wp.0==lyrics::SCROLL_TIMER => {
            if options.source_autoscroll(){redraw(app);}
        }
        WM_MOUSEWHEEL => {
            let delta = (wp.0 >> 16) as u16 as i16;
            options.scroll_to(options.scroll - f32::from(delta) * 0.42);
            redraw(app);
        }
        WM_KILLFOCUS => {
            if options.source_drag.is_some(){options.cancel_source_drag();redraw(app);}
            if app.options.as_mut().is_some_and(|options|options.recording.take().is_some()) { redraw(app); }
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if options.recording.is_some() => {
            if lp.0 & (1 << 30) == 0 {
                keys::pressed(app, VIRTUAL_KEY(wp.0 as u16));
            }
        }
        WM_SYSKEYDOWN => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        WM_KEYDOWN => match VIRTUAL_KEY(wp.0 as u16) {
            VK_ESCAPE if options.source_drag.is_some()=>{options.cancel_source_drag();redraw(app);},
            _ if options.source_drag.is_some() => {},
            VK_ESCAPE => unsafe { let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)); },
            VK_UP | VK_DOWN if options.source_drag.is_none() && unsafe{GetKeyState(VK_CONTROL.0 as i32)<0}=>{
                if let Some(Action::SourceDrag(index))=options.focus {
                    let to=if wp.0 as u16==VK_UP.0{index.saturating_sub(1)}else{index+1};
                    lyrics::move_source(app,index,to);redraw(app);
                }
            },
            VK_TAB => {
                options.focus_next(unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 });
                redraw(app);
            }
            VK_RETURN | VK_SPACE => {
                if lp.0 & (1 << 30) != 0 { return LRESULT(0); }
                if let Some(hit) = options.hits.iter().find(|hit| Some(hit.action) == options.focus).copied() {
                    activate(app, hit);
                }
            }
            VK_PRIOR | VK_NEXT => {
                let page = options.view().h * 0.85;
                options.scroll_to(options.scroll + if wp.0 as u16 == VK_NEXT.0 { page } else { -page });
                redraw(app);
            }
            _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        },
        WM_DPICHANGED => {
            options.cancel_source_drag();
            let suggested = unsafe { *(lp.0 as *const RECT) };
            let dpi = (wp.0 & 0xffff) as u16;
            options.reflow(suggested, (dpi != 0).then_some(f32::from(dpi) / 96.0));
            redraw(app);
        }
        WM_REPOSITION => {
            options.cancel_source_drag();
            options.monitors = monitor_count();
            options.reflow(options.bounds(), None);
            redraw(app);
        }
        _ => {}
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Act, EXP_H, EXP_W};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    fn check_switch_hits(o: &Options) {
        for hit in o.hits.iter().filter(|h| matches!(h.action,
            Action::Toggle(_) | Action::Tab(_) | Action::SourceToggle(_))) {
            let r = hit.rect;
            assert_eq!((r.w, r.h), (34., 18.));
            if !o.view().contains(r.cx(), r.cy()) { continue; }
            let toggles = |x, y| o.hit_at(x, y).is_some_and(|h| h.action == hit.action);
            assert!(toggles(r.cx(), r.cy()));
            assert!(toggles(r.x + 3., r.cy()) && toggles(r.x + r.w - 3., r.cy()));
            assert!(!toggles(r.x - 1., r.cy()) && !toggles(r.x + r.w + 1., r.cy()));
            assert!(!toggles(r.cx(), r.y - 1.) && !toggles(r.cx(), r.y + r.h + 1.));
            assert!(!toggles(o.view().x + 16., r.cy()));
        }
    }

    #[test]
    #[ignore = "Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn options_categories_at_each_scale() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut o = Options::new(sys::pick_monitor(0)).unwrap();
        let mut app = App::new(HWND::default(), 1.).unwrap();
        crate::app::panel_layout_tests::theme_playback(&mut app, Some([225, 135, 80]), true);
        let accent = app.theme_color();
        assert_ne!(accent, crate::app::DEFAULT_ACCENT);
        for scale in [1., 1.25, 1.5, 2.] {
            o.scale = scale;
            o.width = WIDTH;
            o.height = HEIGHT;
            let (w, h) = ((WIDTH * scale).round() as i32, (HEIGHT * scale).round() as i32);
            o.gfx = Gfx::new(w, h, scale).unwrap();
            for (i, &(category, label, _)) in CATEGORIES.iter().enumerate() {
                o.category = category;
                o.scroll = 0.;
                o.paint(&app.cfg, accent).unwrap();
                let tab = o.hits.iter().find(|hit| hit.action == Action::Category(category)).unwrap();
                crate::app::panel_layout_tests::check_pixel(&o.gfx, scale, tab.rect.x + 1.5, tab.rect.cy(), accent);
                crate::app::panel_layout_tests::check_pixel(&o.gfx, scale, tab.rect.x + 6., tab.rect.cy(), ui::selection(accent));
                assert!(o.gfx.text_width(label, &o.gfx.fonts.tab) <= tab.rect.w - 37.);
                assert!(o.hits.iter().all(|hit| hit.rect.x >= 0. && hit.rect.x + hit.rect.w <= WIDTH));
                check_switch_hits(&o);
                crate::app::panel_layout_tests::snapshot_gfx(&o.gfx, &format!("options-{i}"), scale, w as u32, h as u32);
                if category == Category::About {
                    use crate::update::{Action as Link, Phase, View};
                    assert!(o.hits.iter().any(|h| h.action == Action::Update(Link::Check)));
                    o.about = View { phase: Phase::Ready, version: "6.5.6".into(),
                        notes: vec!["新增截图标注工具，双击复制选区。".into(), "优化多行数字和竖排文字识别。".into()],
                        ..Default::default() };
                    o.paint(&app.cfg, accent).unwrap();
                    assert!(o.hits.iter().any(|h| h.action == Action::Update(Link::Restart)));
                    crate::app::panel_layout_tests::snapshot_gfx(&o.gfx, "update-ready", scale, w as u32, h as u32);
                    o.about = View::default();
                }
                if o.scroll_max > 0. {
                    o.scroll = o.scroll_max;
                    o.paint(&app.cfg, accent).unwrap();
                    check_switch_hits(&o);
                }
                if category == Category::Clock {
                    let location = o.hits.iter().find(|h| h.action == Action::Run(Command::NotesFolder)).unwrap();
                    assert!(o.view().contains(location.rect.cx(), location.rect.cy()));
                }
                if category == Category::System {
                    let ocr = o.hits.iter().find(|h| h.action == Action::Toggle(Switch::Ocr)).unwrap();
                    assert!(o.view().contains(ocr.rect.cx(), ocr.rect.cy()));
                    assert!(o.hit_at(o.view().x + 60., ocr.rect.cy()).is_none());
                }
            }
            assert_eq!(o.preview_rows(o.view(), &app.cfg, |_, _| {}), 36.);
            o.width = 420.;
            o.category = Category::Tabs;
            o.scroll = 0.;
            o.paint(&app.cfg, accent).unwrap();
            check_switch_hits(&o);
            let mut tabs = o.hits.iter().filter(|hit| matches!(hit.action, Action::Tab(_)));
            let first = tabs.next().unwrap().rect;
            let second = tabs.next().unwrap().rect;
            assert!(second.y >= first.y + first.h);
            let row_width = first.x + first.w - (o.view().x + 10.);
            assert!(row_width - 98. >= o.gfx.text_width("剪贴板", &o.gfx.fonts.tab));
            crate::app::panel_layout_tests::snapshot_gfx(&o.gfx, "tabs-narrow", scale, (o.width * scale) as u32, h as u32);
        }
        unsafe { let _ = DestroyWindow(o.hwnd); }
    }

    #[test]
    #[ignore = "Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn ai_copy_dpi_option_is_visible_and_persists_validated_values() {
        let profile=std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(),Some(&profile));
        unsafe {CoInitializeEx(None,COINIT_APARTMENTTHREADED).ok().unwrap();}
        let mut app=App::new(HWND::default(),1.).unwrap();
        app.options=Some(Options::new(sys::pick_monitor(0)).unwrap());
        let options=app.options.as_mut().unwrap();
        options.category=Category::Preview;
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert!(options.hits.iter().any(|hit|hit.action==Action::Pick(Choice::AiDpi)));
        assert!(Category::Preview.groups().iter().any(|group|group.title.contains("PDF") && group.title.contains("AI")));
        assert_eq!(app.cfg.ai_copy_dpi,150);
        for &(dpi,_) in Choice::AiDpi.entries() {
            Choice::AiDpi.apply(&mut app,dpi);
            assert_eq!(store::load_config().ai_copy_dpi,dpi);
            assert!(Choice::AiDpi.label(dpi).contains(&dpi.to_string()));
        }
        let path=store::data_dir().join("config.ini");
        for (raw,expected) in [("",150),("0",150),("-1",150),("601",150),("bad",150),(" 240 ",240)] {
            std::fs::write(&path,format!("ai_copy_dpi={raw}\n")).unwrap();
            assert_eq!(store::load_config().ai_copy_dpi,expected);
        }
        std::fs::write(&path,"panel_preview=1\n").unwrap();
        assert_eq!(store::load_config().ai_copy_dpi,150);
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and an isolated NOCK_TEST_APPDATA"]
    fn options_change_live_configuration_and_keep_a_tab_visible() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        app.page = Page::Media;
        app.expanded = true;
        app.sw.x = EXP_W;
        app.sh.x = EXP_H;
        app.render();
        let gear = app.hits.iter().find(|hit| hit.act == Act::Options).unwrap().r;
        let last_tab = app.hits.iter().rfind(|hit| matches!(hit.act, Act::Tab(_))).unwrap().r;
        let collapse = app.hits.iter().find(|hit| hit.act == Act::Collapse).unwrap().r;
        assert!(last_tab.x + last_tab.w <= gear.x && gear.x + gear.w <= collapse.x);

        let monitor = sys::pick_monitor(0);
        app.options = Some(Options::new(monitor).unwrap());
        assert!(app.options.as_mut().unwrap().paint(&app.cfg, crate::app::DEFAULT_ACCENT).is_ok());
        let click = |app: &mut App, action: Action| {
            let options = app.options.as_ref().unwrap();
            let hit = options.hits.iter().find(|hit| hit.action == action).copied().unwrap();
            assert!(options.hit_at(hit.rect.cx(), hit.rect.cy()).is_some_and(|h| h.action == action));
            activate(app, hit);
        };
        assert_eq!(app.cfg.media_pause_seconds, 5);
        assert!(app.options.as_ref().unwrap().hits.iter()
            .any(|hit| hit.action == Action::Pick(Choice::MediaPause)));
        for &(seconds, label) in MEDIA_PAUSE {
            Choice::MediaPause.apply(&mut app, seconds);
            assert_eq!(store::load_config().media_pause_seconds, seconds);
            assert_eq!(Choice::MediaPause.label(seconds), label);
        }
        click(&mut app, Action::Category(Category::Focus));
        assert!(app.options.as_ref().unwrap().hits.iter()
            .any(|hit| hit.action == Action::Pick(Choice::CountdownHold)));
        assert_eq!(app.cfg.countdown_hold_secs, 15);
        for &(seconds, label) in Choice::CountdownHold.entries() {
            Choice::CountdownHold.apply(&mut app, seconds);
            assert_eq!(store::load_config().countdown_hold_secs, seconds);
            assert_eq!(Choice::CountdownHold.label(seconds), label);
        }
        Choice::CountdownHold.apply(&mut app, 0);
        assert_eq!(store::load_config().countdown_hold_secs, 15);
        let config_path = store::data_dir().join("config.ini");
        let saved = std::fs::read_to_string(&config_path).unwrap();
        for raw in ["", "0", "-1", "61", "999999", "bad"] {
            std::fs::write(&config_path, format!("countdown_hold_secs={raw}\n")).unwrap();
            assert_eq!(store::load_config().countdown_hold_secs, 15);
        }
        std::fs::write(&config_path, &saved).unwrap();
        click(&mut app, Action::Category(Category::Display));
        let prev = app.cfg.auto_hide;
        click(&mut app, Action::Toggle(Switch::AutoHide));
        assert_eq!(app.cfg.auto_hide, !prev);
        assert_eq!(store::load_config().auto_hide, !prev);

        click(&mut app, Action::Category(Category::Tabs));
        click(&mut app, Action::MoveTab(Page::Controls, false));
        assert_eq!(app.cfg.tab_order[..2], [Page::Controls, Page::Media]);
        assert_eq!(store::load_config().tab_order, app.cfg.tab_order);
        assert_eq!(ui::tab_rects(&app.cfg, app.indicators().width())[0].0, Page::Controls);
        for page in PAGES.into_iter().filter(|&page| page != Page::Media) {
            click(&mut app, Action::Tab(page));
        }
        assert_eq!(app.cfg.hidden_tabs.count_ones(), (PAGES.len() - 1) as u32);
        assert_eq!(store::load_config().hidden_tabs, app.cfg.hidden_tabs);
        assert!(!app.options.as_ref().unwrap().hits.iter().any(|hit| hit.action == Action::Tab(Page::Media)));

        click(&mut app, Action::Category(Category::Preview));
        for switch in [Switch::PanelPreview, Switch::ShellPreview, Switch::HoldPreview, Switch::PreviewFullscreen] {
            click(&mut app, Action::Toggle(switch));
            assert!(!switch.value(&store::load_config(), false));
            click(&mut app, Action::Toggle(switch));
            assert!(switch.value(&store::load_config(), false));
        }
        click(&mut app, Action::Category(Category::Clock));
        assert_eq!(app.options.as_ref().unwrap().hits.iter()
            .filter(|hit| hit.action == Action::Run(Command::DateSettings)).count(), 1);
        for &(id, example) in crate::datetime::PRESETS {
            crate::datetime::apply_date(&mut app, example, "MM-dd ddd", false, false);
            let format = crate::cal::NotchDateFormat::from_id(id);
            assert_eq!(app.cfg.notch_date_format, format);
            assert_eq!(store::load_config().notch_date_format, format);
            assert_eq!(format.format(2026, 12, 6, 0), example);
            for weekday in 0..7 {
                let longest = format.format(2026, 12, 31, weekday);
                assert!(app.gfx.text_width(&longest, &app.gfx.fonts.small) <= crate::app::COL_DATE_W);
            }
        }
        crate::datetime::apply_date(&mut app, "自定义", "MM-dd ddd", true, true);
        let cfg = store::load_config();
        assert!(cfg.use_date_pattern && cfg.show_seconds && cfg.sync_date);
        assert_eq!(cfg.date_pattern, "MM-dd ddd");
        crate::datetime::apply_date(&mut app, "12月6日 星期日", "", false, false);
        assert!(!app.cfg.use_date_pattern);
        assert_eq!(app.cfg.date_pattern, "MM-dd ddd");
        let options = app.options.as_mut().unwrap();
        assert!(options.track.is_some() && options.scroll_max > 0.0);
        let last = options.hits.iter().find(|hit| hit.action == Action::Toggle(Switch::StateDot)).unwrap();
        assert!(last.rect.y >= options.view().y + options.view().h);
        for _ in 0..options.hits.len() {
            options.focus_next(false);
            if options.focus == Some(Action::Toggle(Switch::StateDot)) { break; }
        }
        assert!(options.scroll > 0.0);
        redraw(&mut app);
        let prev = app.cfg.state_dot;
        click(&mut app, Action::Toggle(Switch::StateDot));
        assert_eq!(app.cfg.state_dot, !prev);

        Choice::Water.apply(&mut app, 45);
        assert_eq!(store::load_config().water_min, 45);
        for category in [Category::Focus, Category::Buddy, Category::System, Category::Display] {
            click(&mut app, Action::Category(category));
        }

        if let Some(path) = std::env::var_os("NOCK_OPTIONS_PREVIEW") {
            let options = app.options.as_ref().unwrap();
            let (bw, _, buf) = options.gfx.snapshot();
            let (pw, ph) = ((options.width * options.scale).round() as i32, (options.height * options.scale).round() as i32);
            let mut output = Vec::new();
            output.extend_from_slice(&pw.to_le_bytes());
            output.extend_from_slice(&ph.to_le_bytes());
            for y in 0..ph {
                let offset = (y * bw * 4) as usize;
                output.extend_from_slice(&buf[offset..offset + (pw * 4) as usize]);
            }
            std::fs::write(path, output).unwrap();
        }

        let hwnd = app.options.take().unwrap().hwnd;
        unsafe { DestroyWindow(hwnd).unwrap() };
    }
}
