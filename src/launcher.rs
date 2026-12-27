//! Global search card (Alt+Space): files through the rs.exe services, instant
//! rows (calculator, Windows tools), Run mode and the search history.
//!
//! The card is a separate layered window of the notch window class; its input
//! is routed here by `wndproc` (`App::launcher_msg`). It borrows the notch's
//! palette and drawing backend, and adds results to the Shelf page directly.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
#[cfg(test)]
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::App;
use crate::gfx::{Align, Color, Gfx, Rect};
use crate::search_preview::{self, Preview};
use crate::store;
use crate::sys;
use crate::text_input;
mod search;
mod interaction;
use interaction::{Activation, RowClicks};
use search::{ANSWER, QUERY_SEQ};
#[cfg(test)]
use search::pipe;

/// Posted by the search worker when the newest query's rows are ready.
pub(crate) const WM_RESULTS: u32 = WM_APP + 43;
/// Posted by the icon worker after each file icon has been extracted.
pub(crate) const WM_ICONS: u32 = WM_APP + 44;
pub(crate) const WM_RUN: u32 = WM_APP + 51;
pub(crate) const WM_PREVIEW_DATA: u32 = WM_APP + 50;

// logical pixels; multiplied by the monitor scale when used
const W: f32 = 580.0;
const INPUT_H: f32 = 64.0;
const ROW_H: f32 = 52.0;
const PAD: f32 = 8.0;
const FOOT_H: f32 = 34.0;
const MAX_ROWS: usize = 7;
const RADIUS: f32 = 20.0;
const HISTORY_ROW_H: f32 = 28.0;
const MAX_H: f32 = INPUT_H + PAD + ROW_H * MAX_ROWS as f32 + FOOT_H;
const SLIDE: f32 = 16.0;

const T_DEBOUNCE: usize = 1;
const T_ANIM: usize = 2;
const T_NOTICE: usize = 3;
const T_PREVIEW: usize = 4;
const T_PDF: usize = 5;
const T_TIP: usize = 6;
const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::ui::{
    BLACK as BG, MUTED as T3, PANEL_FIELD as BTN, PANEL_HOVER as BTN_HOT,
    PANEL_ROW, PANEL_SURFACE, SECONDARY as T2, T1,
};
const BORDER: Color = Color::white(0.12);
const TIP_BG: Color = BTN_HOT;
/// Header icon buttons: 32×32 squares, 6px apart, 16px from the card's right edge.
const HEADER_BTN: f32 = 32.0;
const HEADER_GAP: f32 = 6.0;
const HEADER_RIGHT: f32 = 16.0;
const TIP_H: f32 = 24.0;
/// Blank strip at the top of the card used to drag the whole search unit.
const DRAG_STRIP: f32 = 12.0;

const SEARCH_HINT: &str = "搜索文件、应用或命令  ·  输入 > 运行";
const RUN_HINT: &str = "键入程序、文件夹、文档或网站";



// ------------------------------------------------------------------ input

const MAX_INPUT_UNITS: usize = 200;

/// Single-line search field, edited on character boundaries.
#[derive(Clone, Default)]
struct InputText {
    units: Vec<u16>,
    cursor: usize,
    pending_high: Option<u16>,
}

impl InputText {
    fn new(text: &str) -> Self {
        let units: Vec<u16> = text.encode_utf16().collect();
        Self { cursor: units.len(), units, pending_high: None }
    }

    fn set_cursor(&mut self, at: usize) {
        self.cursor = at.min(self.units.len());
        self.pending_high = None;
    }

    fn previous(&self, word: bool) -> usize {
        let before = &self.units[..self.cursor];
        if word {
            let end = before.iter().rposition(|&unit| !space(unit)).map_or(0, |i| i + 1);
            return before[..end].iter().rposition(|&unit| space(unit)).map_or(0, |i| i + 1);
        }
        let at = self.cursor.saturating_sub(1);
        at.saturating_sub(usize::from(self.units.get(at).is_some_and(|&unit| low(unit))))
    }

    fn next(&self, word: bool) -> usize {
        let after = &self.units[self.cursor..];
        if word {
            let end = after.iter().position(|&unit| space(unit)).unwrap_or(after.len());
            return self.cursor + end + after[end..].iter().position(|&unit| !space(unit)).unwrap_or(after.len() - end);
        }
        let at = (self.cursor + 1).min(self.units.len());
        at + usize::from(self.units.get(at).is_some_and(|&unit| low(unit)))
    }

    fn erase(&mut self, backwards: bool, word: bool, all: bool) -> bool {
        let (start, end) = if all {
            (0, self.units.len())
        } else if backwards {
            (self.previous(word), self.cursor)
        } else {
            (self.cursor, self.next(word))
        };
        self.units.drain(start..end);
        self.set_cursor(start);
        start != end
    }

    fn type_unit(&mut self, unit: u16, replace: bool) -> bool {
        if (0xd800..=0xdbff).contains(&unit) {
            self.pending_high = Some(unit);
            return false;
        }
        let high = self.pending_high.take();
        if low(unit) {
            return high.is_some_and(|high| self.insert(&[high, unit], replace));
        }
        self.insert(&[unit], replace)
    }

    fn insert(&mut self, units: &[u16], replace: bool) -> bool {
        let remaining = if replace { MAX_INPUT_UNITS } else { MAX_INPUT_UNITS.saturating_sub(self.units.len()) };
        let mut end = remaining.min(units.len());
        if end > 0 && units.get(end).is_some_and(|&unit| low(unit)) {
            end -= 1;
        }
        if end == 0 {
            return false;
        }
        if replace {
            self.units.clear();
            self.cursor = 0;
        }
        self.units.splice(self.cursor..self.cursor, units[..end].iter().copied());
        self.set_cursor(self.cursor + end);
        true
    }
}

fn low(unit: u16) -> bool {
    (0xdc00..=0xdfff).contains(&unit)
}

fn space(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace)
}

// --------------------------------------------------------------- Run mode

/// What the Run mode does with a typed line: Windows Run box semantics, its
/// history and suggestions while typing.
mod run {
    use std::path::PathBuf;

    use crate::store::AppEntry;

    const HISTORY_MAX: usize = 50;

    /// Splits a typed line into (file, arguments) the way the Windows Run box
    /// does: a quoted first part is the file; an existing path, a URL or a
    /// `shell:` / `ms-settings:` address is taken whole; otherwise the first
    /// word is the program and the rest its arguments.
    pub fn split_cmd(line: &str, exists: impl Fn(&str) -> bool) -> (String, String) {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix('"') {
            let (file, args) = rest.split_once('"').unwrap_or((rest, ""));
            return (file.to_string(), args.trim().to_string());
        }
        let scheme = line
            .split_once(':')
            .is_some_and(|(s, _)| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-+.".contains(c)));
        if scheme || exists(line) {
            return (line.to_string(), String::new());
        }
        let (file, args) = line.split_once(' ').unwrap_or((line, ""));
        (file.to_string(), args.trim().to_string())
    }

    /// A bare Control Panel applet ("mmsys.cpl") goes through control.exe.
    pub fn control_applet(file: String, args: String) -> (String, String) {
        if file.len() > 4 && file.to_ascii_lowercase().ends_with(".cpl") && !file.contains(['\\', '/', ':']) {
            let args = if args.is_empty() { file } else { format!("{file} {args}") };
            return ("control.exe".into(), args);
        }
        (file, args)
    }

    /// Expands %VARIABLES% (unknown ones stay as typed).
    pub fn expand(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(a) = rest.find('%') {
            out.push_str(&rest[..a]);
            let after = &rest[a + 1..];
            match after.find('%') {
                Some(b) if b > 0 && std::env::var(&after[..b]).is_ok() => {
                    out.push_str(&std::env::var(&after[..b]).unwrap());
                    rest = &after[b + 1..];
                }
                _ => {
                    out.push('%');
                    rest = after;
                }
            }
        }
        out + rest
    }

    fn history_file() -> Option<PathBuf> {
        Some(crate::store::data_dir().join("run_history.txt"))
    }

    pub fn history() -> Vec<String> {
        history_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .unwrap_or_default()
            .trim_start_matches('\u{feff}')
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect()
    }

    /// `line` moved to the top of `list` (no duplicates, any case), at most HISTORY_MAX kept.
    pub fn remember_in(list: &mut Vec<String>, line: &str) {
        let line = line.trim();
        list.retain(|l| !l.eq_ignore_ascii_case(line));
        list.insert(0, line.to_string());
        list.truncate(HISTORY_MAX);
    }

    pub fn remember(line: &str) {
        let mut h = history();
        remember_in(&mut h, line);
        if let Some(f) = history_file() {
            let _ = std::fs::write(f, h.join("\n"));
        }
    }

    /// Drops `line` from `list` (trimmed, any case); true when it was there.
    pub fn forget_in(list: &mut Vec<String>, line: &str) -> bool {
        let before = list.len();
        list.retain(|l| !l.trim().eq_ignore_ascii_case(line.trim()));
        list.len() != before
    }

    /// Drops `line` from the saved history, e.g. a pinned app that was removed.
    pub fn forget(line: &str) {
        let mut h = history();
        if forget_in(&mut h, line) {
            if let Some(f) = history_file() {
                let _ = std::fs::write(f, h.join("\n"));
            }
        }
    }

    /// Commands people type into Run, with what they open: (command, 说明).
    pub const KNOWN: &[(&str, &str)] = &[
        ("cmd", "命令提示符"),
        ("powershell", "Windows PowerShell"),
        ("regedit", "注册表编辑器"),
        ("taskmgr", "任务管理器"),
        ("control", "控制面板"),
        ("msconfig", "系统配置、启动"),
        ("services.msc", "服务"),
        ("devmgmt.msc", "设备管理器"),
        ("wt", "Windows 终端"),
        ("notepad", "记事本"),
        ("calc", "计算器"),
        ("mspaint", "画图"),
        ("diskmgmt.msc", "磁盘管理、分区"),
        ("compmgmt.msc", "计算机管理"),
        ("eventvwr.msc", "事件查看器、日志"),
        ("gpedit.msc", "本地组策略编辑器"),
        ("taskschd.msc", "任务计划程序"),
        ("lusrmgr.msc", "本地用户和组"),
        ("perfmon", "性能监视器"),
        ("resmon", "资源监视器"),
        ("appwiz.cpl", "程序和功能、卸载程序"),
        ("optionalfeatures", "Windows 功能"),
        ("ncpa.cpl", "网络连接、适配器"),
        ("sysdm.cpl", "系统属性、计算机名、环境变量"),
        ("powercfg.cpl", "电源选项"),
        ("mmsys.cpl", "声音、播放设备"),
        ("main.cpl", "鼠标"),
        ("desk.cpl", "显示、分辨率"),
        ("timedate.cpl", "日期和时间"),
        ("inetcpl.cpl", "Internet 选项、代理"),
        ("firewall.cpl", "Windows Defender 防火墙"),
        ("cleanmgr", "磁盘清理"),
        ("dfrgui", "优化驱动器、碎片整理"),
        ("msinfo32", "系统信息"),
        ("dxdiag", "DirectX 诊断工具、显卡"),
        ("winver", "关于 Windows、版本"),
        ("mstsc", "远程桌面连接"),
        ("osk", "屏幕键盘"),
        ("magnify", "放大镜"),
        ("charmap", "字符映射表"),
        ("snippingtool", "截图工具、屏幕截图"),
        ("mrt", "恶意软件删除工具"),
        ("%temp%", "临时文件"),
        ("%appdata%", "AppData 文件夹 (Roaming)"),
        ("%localappdata%", "AppData 文件夹 (Local)"),
        ("shell:startup", "启动文件夹"),
        ("shell:downloads", "下载"),
        ("shell:appsfolder", "所有应用"),
        ("ms-settings:", "Windows 设置"),
        ("ms-settings:windowsupdate", "Windows 更新"),
        ("ms-settings:display", "设置：显示"),
        ("ms-settings:bluetooth", "设置：蓝牙和设备"),
        ("ms-settings:network", "设置：网络和 Internet"),
        ("ms-settings:appsfeatures", "设置：已安装的应用"),
        ("ms-settings:personalization", "设置：个性化"),
        ("ms-settings:sound", "设置：声音"),
    ];
    const POPULAR: usize = 8;

    /// The KNOWN entry for exactly this command, any case.
    pub fn describe(line: &str) -> Option<usize> {
        KNOWN.iter().position(|k| k.0.eq_ignore_ascii_case(line.trim()))
    }

    /// Program names Run can start by name: the .exe files on PATH and the App
    /// Paths entries (chrome, winword...). Sorted, no duplicates, without ".exe".
    pub fn programs() -> Vec<String> {
        let mut v: Vec<String> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default()
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .chain(app_paths())
            .filter_map(|n| n.to_lowercase().ends_with(".exe").then(|| n[..n.len() - 4].to_string()))
            .collect();
        v.sort_by_key(|s| s.to_lowercase());
        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        v
    }

    fn app_paths() -> Vec<String> {
        use windows::core::{HSTRING, PWSTR};
        use windows::Win32::Foundation::ERROR_SUCCESS;
        use windows::Win32::System::Registry::{
            RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ,
        };
        let p = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\App Paths");
        let mut out = vec![];
        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            let mut k = HKEY::default();
            unsafe {
                if RegOpenKeyExW(root, &p, None, KEY_READ, &mut k) != ERROR_SUCCESS {
                    continue;
                }
                for i in 0.. {
                    let mut buf = [0u16; 260];
                    let mut n = buf.len() as u32;
                    if RegEnumKeyExW(k, i, Some(PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                        break;
                    }
                    out.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
                let _ = RegCloseKey(k);
            }
        }
        out
    }

    /// Where a suggestion row comes from (it decides the row's subtitle).
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Src {
        Typed,
        History,
        Folder,
        Known(usize), // index into KNOWN
        Program,
        App(usize), // index into the pinned apps (apps.txt)
    }

    /// Rows for the typed text, best first: an app named exactly so, or a name
    /// prefix's app above the text itself (Enter runs the selected row); history
    /// lines and pinned apps that start with it; pinned apps whose name or
    /// target contains it; known commands and programs that start with it;
    /// history lines and known commands that contain it; the entries of a typed
    /// folder. Empty text: the recent history, every pinned app, then the
    /// common commands (the list scrolls past seven rows).
    pub fn suggest(text: &str, history: &[String], programs: &[String], apps: &[AppEntry]) -> Vec<(String, Src)> {
        suggest_inner(text, history, programs, apps, true)
    }
    pub fn suggest_fast(text: &str, history: &[String], programs: &[String], apps: &[AppEntry]) -> Vec<(String, Src)> {
        suggest_inner(text, history, programs, apps, false)
    }
    fn suggest_inner(text: &str, history: &[String], programs: &[String], apps: &[AppEntry], folders: bool) -> Vec<(String, Src)> {
        let t = text.trim();
        let add = |s: &str, src: Src, out: &mut Vec<(String, Src)>| {
            if out.len() < 30 && !out.iter().any(|o| o.0.eq_ignore_ascii_case(s)) {
                out.push((s.to_string(), src));
            }
        };
        // A line that is exactly an app's name stands for that app, wherever it came from.
        let app_named = |line: &str| apps.iter().position(|a| a.name.eq_ignore_ascii_case(line.trim()));
        if t.is_empty() {
            let mut out = vec![];
            for h in history.iter().take(20) {
                add(h, app_named(h).map_or(Src::History, Src::App), &mut out);
            }
            for (i, a) in apps.iter().enumerate() {
                add(&a.name, Src::App(i), &mut out);
            }
            for (i, k) in KNOWN.iter().enumerate().take(POPULAR) {
                add(k.0, Src::Known(i), &mut out);
            }
            return out;
        }
        let low = t.to_lowercase();
        let mut out = vec![];
        let prefix = |a: &&AppEntry| a.name.to_lowercase().starts_with(&low);
        match app_named(t) {
            Some(i) => out.push((apps[i].name.clone(), Src::App(i))),
            None => {
                // A name prefix picks the app first; the literal text stays one row below.
                for (i, a) in apps.iter().enumerate().filter(|(_, a)| prefix(a)) {
                    add(&a.name, Src::App(i), &mut out);
                }
                add(t, Src::Typed, &mut out);
            }
        }
        for h in history.iter().filter(|h| h.to_lowercase().starts_with(&low)) {
            add(h, app_named(h).map_or(Src::History, Src::App), &mut out);
        }
        for (i, a) in apps.iter().enumerate().filter(|(_, a)| a.name.to_lowercase().starts_with(&low)) {
            add(&a.name, Src::App(i), &mut out);
        }
        // Pinned apps matching by name or target rank above generic commands.
        for (i, a) in apps.iter().enumerate() {
            if a.name.to_lowercase().contains(&low) || a.target.to_lowercase().contains(&low) {
                add(&a.name, Src::App(i), &mut out);
            }
        }
        for (i, k) in KNOWN.iter().enumerate().filter(|(_, k)| k.0.starts_with(&low)) {
            add(k.0, Src::Known(i), &mut out);
        }
        for p in programs.iter().filter(|p| p.to_lowercase().starts_with(&low)).take(8) {
            add(p, Src::Program, &mut out);
        }
        for h in history.iter().filter(|h| h.to_lowercase().contains(&low)) {
            add(h, app_named(h).map_or(Src::History, Src::App), &mut out);
        }
        if low.chars().count() >= 3 {
            for (i, k) in KNOWN
                .iter()
                .enumerate()
                .filter(|(_, k)| k.0.contains(&low) || k.1.to_lowercase().contains(&low))
            {
                add(k.0, Src::Known(i), &mut out);
            }
        }
        if let Some((dir, prefix)) = folders.then(|| t.trim_start_matches('"').rsplit_once('\\')).flatten() {
            let real = expand(&format!("{dir}\\"));
            if let Ok(rd) = std::fs::read_dir(&real) {
                let pl = prefix.to_lowercase();
                let mut v: Vec<(bool, String)> = rd
                    .flatten().take(4096)
                    .filter_map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        let d = e.file_type().is_ok_and(|t| t.is_dir());
                        n.to_lowercase().starts_with(&pl).then(|| (!d, format!("{dir}\\{n}{}", if d { "\\" } else { "" })))
                    })
                    .collect();
                v.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))); // folders first
                for (_, s) in v {
                    add(&s, Src::Folder, &mut out);
                }
            }
        }
        out
    }
}

// ------------------------------------------------------------- quick rows

/// Removes a removed pinned app's name from the Run history, so a deleted app
/// does not keep showing up under "最近" in `>`.
pub(crate) fn forget_run_history(name: &str) {
    run::forget(name);
}

/// Instant rows of the search card, shown above the file results: a calculator
/// and Windows tools/settings by name. A row is one string
/// "\u{1}title\u{1}subtitle\u{1}glyph\u{1}action" so it travels in the same
/// list as the file paths.
mod quick {
    pub const TAG: char = '\u{1}';

    pub fn row(title: &str, sub: &str, glyph: &str, act: &str) -> String {
        format!("{TAG}{title}{TAG}{sub}{TAG}{glyph}{TAG}{act}")
    }

    /// (title, subtitle, glyph, action) of an instant row; None for a file path.
    pub fn split(r: &str) -> Option<(&str, &str, &str, &str)> {
        let mut it = r.strip_prefix(TAG)?.splitn(4, TAG);
        Some((it.next()?, it.next()?, it.next()?, it.next()?))
    }

    pub fn answers(q: &str) -> Vec<String> {
        let q = q.trim();
        let ql = q.to_lowercase();
        let mut v = vec![];
        if let Some(x) = calc(q) {
            let s = num(x);
            v.push(row(
                &format!("= {s}"),
                "计算器  ·  ↵ 复制",
                "\u{E8EF}",
                &format!("copy:{s}"),
            ));
        }
        if ql.chars().count() < 3 {
            return v;
        }
        let known = super::run::KNOWN
            .iter()
            .filter(|k| k.1.to_lowercase().contains(&ql) || k.0.to_lowercase().starts_with(&ql));
        for k in known.take(3) {
            v.push(row(k.1, k.0, "\u{E756}", &format!("run:{}", k.0)));
        }
        v
    }

    /// The text as arithmetic (+ - * / % ^, parentheses, decimal point or
    /// comma), when it has at least one operator.
    pub fn calc(s: &str) -> Option<f64> {
        let t: Vec<char> = s
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| match c {
                ',' => '.',
                '×' | 'x' => '*',
                '÷' => '/',
                c => c,
            })
            .collect();
        let ops = t.iter().skip(1).any(|c| "+-*/%^".contains(*c));
        if !ops || !t.iter().any(char::is_ascii_digit) || !t.iter().all(|c| c.is_ascii_digit() || "+-*/%^().".contains(*c)) {
            return None;
        }
        let mut p = Parser { t: &t, i: 0 };
        let v = p.sum()?;
        (p.i == t.len() && v.is_finite()).then_some(v)
    }

    struct Parser<'a> {
        t: &'a [char],
        i: usize,
    }

    impl Parser<'_> {
        fn peek(&self) -> Option<char> {
            self.t.get(self.i).copied()
        }
        fn sum(&mut self) -> Option<f64> {
            let mut v = self.product()?;
            while let Some(c @ ('+' | '-')) = self.peek() {
                self.i += 1;
                let r = self.product()?;
                v = if c == '+' { v + r } else { v - r };
            }
            Some(v)
        }
        fn product(&mut self) -> Option<f64> {
            let mut v = self.power()?;
            while let Some(c @ ('*' | '/' | '%')) = self.peek() {
                self.i += 1;
                let r = self.power()?;
                v = match c {
                    '*' => v * r,
                    '/' => v / r,
                    _ => v % r,
                };
            }
            Some(v)
        }
        fn power(&mut self) -> Option<f64> {
            let b = self.unary()?;
            if self.peek() == Some('^') {
                self.i += 1;
                return Some(b.powf(self.power()?)); // right-associative
            }
            Some(b)
        }
        fn unary(&mut self) -> Option<f64> {
            match self.peek()? {
                '-' => {
                    self.i += 1;
                    Some(-self.unary()?)
                }
                '+' => {
                    self.i += 1;
                    self.unary()
                }
                '(' => {
                    self.i += 1;
                    let v = self.sum()?;
                    (self.peek() == Some(')')).then(|| self.i += 1)?;
                    Some(v)
                }
                _ => {
                    let st = self.i;
                    while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.') {
                        self.i += 1;
                    }
                    self.t[st..self.i].iter().collect::<String>().parse().ok()
                }
            }
        }
    }

    /// 4 → "4", 0.1+0.2 → "0.3": at most 10 decimals, trailing zeros dropped.
    fn num(x: f64) -> String {
        let s = format!("{x:.10}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" { "0".into() } else { s.into() }
    }
}

// ----------------------------------------------------------- search history

/// The last ten searches, persisted in %APPDATA%\Nock\search_history.txt.
struct SearchHistory {
    entries: Vec<String>,
    file: Option<PathBuf>,
    /// Whether the next opened card prefills the newest search. Cleared when
    /// the search bar is emptied or the card closes in Run mode; persisted as
    /// a leading empty line in the history file.
    prefill: bool,
}

const HISTORY_LIMIT: usize = 10;

impl SearchHistory {
    fn load() -> Self {
        Self::from_file(Some(store::data_dir().join("search_history.txt")))
    }

    fn from_file(file: Option<PathBuf>) -> Self {
        let text = file.as_ref().and_then(|path| std::fs::read_to_string(path).ok()).unwrap_or_default();
        let text = text.trim_start_matches('\u{feff}');
        let prefill = !(text.starts_with('\n') || text.starts_with("\r\n"));
        let mut history = Self { entries: Vec::new(), file, prefill };
        for query in text.lines().rev() {
            history.insert(query);
        }
        history
    }

    fn entries(&self) -> &[String] {
        &self.entries
    }

    fn insert(&mut self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() || self.entries.first().is_some_and(|first| first == query) {
            return false;
        }
        let folded = query.to_lowercase();
        self.entries.retain(|entry| entry.to_lowercase() != folded);
        self.entries.insert(0, query.to_owned());
        self.entries.truncate(HISTORY_LIMIT);
        true
    }

    fn remember(&mut self, query: &str) {
        if query.trim().is_empty() {
            return;
        }
        let changed = self.insert(query);
        let was_off = !self.prefill;
        self.prefill = true;
        if changed || was_off {
            self.persist();
        }
    }

    fn set_prefill(&mut self, on: bool) {
        if self.prefill != on {
            self.prefill = on;
            self.persist();
        }
    }

    fn remove(&mut self, row: usize) {
        if row < self.entries.len() {
            self.entries.remove(row);
            self.persist();
        }
    }

    fn persist(&self) {
        let Some(path) = &self.file else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let body = if self.prefill {
            self.entries.join("\n")
        } else {
            format!("\n{}", self.entries.join("\n"))
        };
        let result = std::fs::write(&temp, body).and_then(|_| std::fs::rename(&temp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(temp);
        }
    }
}

// ------------------------------------------------------------------- card

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Button {
    Preview,
    History,
    Clear,
    Fullscreen,
}

fn button_rect(b: Button, run: bool, w: f32) -> Rect {
    let last = w - HEADER_RIGHT - HEADER_BTN;
    let step = HEADER_BTN + HEADER_GAP;
    let x = match b {
        Button::Fullscreen => last,
        Button::Preview => if run { last } else { last - step },
        Button::History => if run { last - step } else { last - 2.0 * step },
        Button::Clear => if run { last - 2.0 * step } else { last - 3.0 * step },
    };
    Rect::new(x, 16.0, HEADER_BTN, HEADER_BTN)
}

fn button_at(x: f32, y: f32, run: bool, w: f32) -> Option<Button> {
    [Button::Clear, Button::History, Button::Preview, Button::Fullscreen]
        .into_iter()
        .filter(|b| !(run && matches!(b, Button::Preview)))
        .find(|b| button_rect(*b, run, w).contains(x, y))
}

fn input_area(run: bool, w: f32) -> Rect {
    let buttons = if run { 3.0 } else { 4.0 };
    let right = w - HEADER_RIGHT - (buttons * HEADER_BTN + (buttons - 1.0) * HEADER_GAP) - 8.0;
    Rect::new(58.0, INPUT_H / 2.0 - 18.0, (right - 58.0).max(80.0), 36.0)
}

fn history_row_rect(row: usize, w: f32) -> Rect {
    Rect::new(PAD + 8.0, INPUT_H + PAD + row as f32 * HISTORY_ROW_H, w - 2.0 * (PAD + 8.0), HISTORY_ROW_H)
}

fn history_delete_rect(row: Rect) -> Rect {
    Rect::new(row.x + row.w - 36.0, row.y + 2.0, 30.0, row.h - 4.0)
}

/// Results scrollbar track, thumb and maximum first-row index; None when all
/// result rows fit.
fn result_scrollbar(
    col_w: f32,
    rows_top: f32,
    rows: usize,
    total: usize,
    top: usize,
) -> Option<(Rect, Rect, usize)> {
    if total <= rows || rows == 0 {
        return None;
    }
    let track = Rect::new(
        col_w - PAD - 4.0,
        rows_top + 4.0,
        4.0,
        (rows as f32 * ROW_H - 8.0).max(8.0),
    );
    let max_top = total - rows;
    let thumb_h = (track.h * rows as f32 / total as f32).max(18.0).min(track.h);
    let t = top.min(max_top) as f32 / max_top as f32;
    let thumb = Rect::new(track.x, track.y + (track.h - thumb_h) * t, track.w, thumb_h);
    Some((track, thumb, max_top))
}

fn result_top_from_y(track: Rect, thumb_h: f32, grab: f32, y: f32, max_top: usize) -> usize {
    let travel = (track.h - thumb_h).max(0.0);
    if travel <= 0.0 || max_top == 0 {
        return 0;
    }
    let t = ((y - grab - track.y) / travel).clamp(0.0, 1.0);
    (t * max_top as f32).round() as usize
}

/// Scrolls the visible results to `top`, keeping the selected row on screen.
fn set_result_top(l: &mut Launcher, top: usize, rows: usize) {
    let max_top = l.results.len().saturating_sub(rows);
    l.top = top.min(max_top);
    l.viewport_scrolled = true;
    l.sel_f = l.sel as f32 - l.top as f32;
    l.row_clicks.cancel();
    l.press_row = None;
    l.press_pos = None;
}

fn is_app(path: &str) -> bool {
    let l = path.to_lowercase();
    l.ends_with(".lnk") && l.contains("\\start menu\\programs\\")
}

/// (title, subtitle) for a search result row.
fn labels(path: &str) -> (String, String) {
    if let Some((a, b, ..)) = quick::split(path) {
        return (a.into(), b.into());
    }
    let (dir, file) = path.rsplit_once('\\').unwrap_or(("", path));
    if is_app(path) {
        (file.trim_end_matches(".lnk").trim_end_matches(".LNK").to_string(), "应用".into())
    } else {
        (file.to_string(), dir.to_string())
    }
}

/// (title, subtitle) for a Run mode row.
fn run_labels(line: &str, src: Option<run::Src>, apps: &[store::AppEntry]) -> (String, String) {
    let desc = |i: usize| run::KNOWN[i].1;
    let known = run::describe(line).map(desc); // a typed or recent command we know gets its description too
    match src {
        Some(run::Src::Typed) => (line.to_string(), known.unwrap_or("运行").into()),
        Some(run::Src::Folder) => {
            let (dir, name) = line.trim_end_matches('\\').rsplit_once('\\').unwrap_or(("", line));
            (format!("{name}{}", if line.ends_with('\\') { "\\" } else { "" }), dir.to_string())
        }
        Some(run::Src::Known(i)) => (line.to_string(), desc(i).into()),
        Some(run::Src::Program) => (line.to_string(), "程序".into()),
        Some(run::Src::App(i)) => {
            let target = apps.get(i).map_or("", |a| a.target.as_str());
            let sub = if target.is_empty() { "应用".to_string() } else { format!("应用  ·  {target}") };
            (line.to_string(), sub)
        }
        _ => (
            line.to_string(),
            known.map_or("最近".into(), |d| format!("最近  ·  {d}")),
        ),
    }
}

fn launcher_activatable(hwnd: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let flag = WS_EX_NOACTIVATE.0 as isize;
        let new = if on { ex & !flag } else { ex | flag };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new);
    }
}

fn icon_path(p: &str) -> String {
    let e = run::expand(p);
    if e.contains(['\\', '/', ':']) {
        return e;
    }
    if let Some(paths) = std::env::var_os("PATH") {
        let names = [format!("{e}.exe"), e.clone()];
        for dir in std::env::split_paths(&paths) {
            for n in &names {
                let cand = dir.join(n);
                if cand.is_file() {
                    return cand.to_string_lossy().into_owned();
                }
            }
        }
    }
    e
}

/// Where a result row's icon comes from.
#[cfg(test)]
#[allow(dead_code)]
enum IconRequest {
    /// A file, folder, shortcut or program path (expanded and looked up on PATH).
    File(String),
    /// A shell parse name such as `shell:AppsFolder\...` (Start-menu and Store apps).
    Shell(String),
    /// No bitmap of its own: drawn as a letter badge (websites, `ms-settings:` ...).
    Badge,
    /// No bitmap of its own: drawn as a keyboard glyph (`hotkey:` apps).
    Hotkey,
}

/// How a pinned app's target should be turned into an icon, mirroring the Apps page.
#[cfg(test)]
fn app_icon_request(target: &str) -> IconRequest {
    let t = target.trim();
    if t.is_empty() {
        return IconRequest::Badge;
    }
    if crate::hotkey::Hotkey::is_target(t) {
        return IconRequest::Hotkey;
    }
    if t.starts_with("shell:") {
        return IconRequest::Shell(t.to_string());
    }
    match sys::resolve_path(&run::expand(t)) {
        Some(path) => IconRequest::File(path.to_string_lossy().into_owned()),
        None => IconRequest::Badge,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct LaunchRequest {
    file: String,
    args: String,
    directory: PathBuf,
    admin: bool,
}
impl LaunchRequest {
    fn command(line: &str, admin: bool) -> Self {
        let (file, args) = run::split_cmd(&run::expand(line), |p| std::path::Path::new(p).exists());
        let (file, args) = run::control_applet(file, args);
        Self { file, args, directory: std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default(), admin }
    }
    fn app(file: &str, args: &str, admin: bool) -> Self {
        let mut request = Self { file: file.into(), args: args.into(), directory: std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default(), admin };
        let path = std::path::Path::new(file);
        if path.is_absolute() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            if let Some(parent) = path.parent() { request.directory = parent.into(); }
        }
        request
    }
    fn can_elevate(&self) -> bool {
        let protocol = self.file.split_once(':').is_some_and(|(prefix, _)| prefix.len() > 1 && prefix.chars().all(|c| c.is_ascii_alphanumeric() || "-+.".contains(c)));
        if protocol || std::path::Path::new(&self.file).is_dir() {
            return false;
        }
        std::path::Path::new(&self.file).extension().is_none_or(|ext| ["exe", "com", "bat", "cmd", "lnk", "msc"].iter().any(|e| ext.eq_ignore_ascii_case(e)))
    }
}

fn start_cmd(owner: HWND, line: &str, admin: bool) -> bool {
    launch_request(owner, &LaunchRequest::command(line, admin))
}

fn launch_request(owner: HWND, request: &LaunchRequest) -> bool {
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW};
    if request.admin && !request.can_elevate() {
        crate::forms::warn(owner, "此项目不支持以管理员身份运行");
        return false;
    }
    let verb = HSTRING::from(if request.admin { "runas" } else { "open" });
    let file_w = HSTRING::from(request.file.as_str());
    let args_w = HSTRING::from(request.args.as_str());
    let dir = HSTRING::from(request.directory.as_os_str());
    let mut ei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: if request.args.is_empty() { PCWSTR::null() } else { PCWSTR(args_w.as_ptr()) },
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let ok = unsafe { ShellExecuteExW(&mut ei).is_ok() };
    if !ok && unsafe { GetLastError() } != ERROR_CANCELLED {
        let message = if request.admin { format!("无法以管理员身份运行“{}”。请检查程序是否支持此操作。", request.file) } else { format!("Windows 找不到“{}”。请检查名称拼写是否正确，然后重试。", request.file) };
        crate::forms::warn(owner, &message);
    }
    ok
}

type RunWorker = crate::background::Latest<(String, Vec<store::AppEntry>), (Vec<String>, Vec<(String, run::Src)>)>;

struct CardDrag {
    /// Logical offset from the card's top-left to the pointer at press time.
    grab: (f32, f32),
    /// Cursor position at press time (screen physical pixels).
    start: (i32, i32),
    moved: bool,
}

pub struct Launcher {
    pub hwnd: HWND,
    gfx: Option<Gfx>,
    gfx_size: (i32, i32),
    scale: f32,
    open: bool,
    run: bool,
    input: InputText,
    all: bool,
    results: Vec<String>,
    run_src: Vec<run::Src>,
    top: usize,
    viewport_scrolled: bool,
    sel: usize,
    result_focused: bool,
    history: SearchHistory,
    history_hot: Option<usize>,
    history_pending: bool,
    programs: Vec<String>,
    apps: Vec<store::AppEntry>,
    icons: HashMap<String, Option<ID2D1Bitmap>>,
    file_details: HashMap<String, crate::icon_work::Details>,
    icon_pending: HashSet<String>,
    icon_worker: Option<crate::icon_work::Worker>,
    icon_rows: Vec<String>,
    run_worker: Option<RunWorker>,
    run_query: Option<String>,
    preview_worker: Option<crate::background::Latest<String, crate::app::viewer::FileData>>,
    notice: Option<String>,
    // geometry and animation (height/slide in physical pixels)
    x: i32,
    /// Animated horizontal position (physical pixels) and its target, so the
    /// whole card + preview block can glide to stay centred.
    x_f: f32,
    x_to: i32,
    y: i32,
    width_px: i32,
    height: f32,
    target_h: f32,
    alpha: f32,
    alpha_to: f32,
    slide: f32,
    sel_f: f32,
    last: Option<Instant>,
    prev_fg: HWND,
    /// Set when closing hands the foreground back to `prev_fg`, so the
    /// resulting foreground event is not mistaken for the user switching apps.
    restored_fg: Option<HWND>,
    hover_btn: Option<Button>,
    /// Button whose hover tooltip is currently shown.
    tip: Option<Button>,
    press_btn: Option<Button>,
    press_row: Option<usize>,
    row_clicks: RowClicks,
    #[cfg(test)]
    activation_probe: Option<Vec<(String, Activation)>>,
    /// Pointer position (logical, client) where the pressed row went down.
    press_pos: Option<(f32, f32)>,
    /// True while an OLE drag of a result is in flight; auto-close waits for it.
    dragging: bool,
    history_delete_press: Option<usize>,
    /// Pointer drag offset inside the results scrollbar thumb.
    result_scroll_grab: Option<f32>,
    tracking: bool,
    menu_open: bool,
    /// Preview pane shown to the right of the card while enabled.
    preview: Option<Preview>,
    /// Work area and full monitor rectangle of the monitor the card is on
    /// (physical pixels).
    work: RECT,
    monitor: RECT,
    /// Stable device id of `monitor`; empty in tests that fake geometry.
    monitor_id: String,
    /// Windowed position after the user dragged the card; `None` re-centres
    /// on the cursor display each time the card opens.
    free: Option<(i32, i32)>,
    /// In-progress drag of the whole card (card + preview pane).
    card_drag: Option<CardDrag>,
    /// Full-screen card rectangle (physical pixels): a maximized normal-window
    /// area; the notch and top bar either sit above it or overlay it.
    full_rect: RECT,
    /// Full-screen card state, and whether the preview pane is reserved.
    fullscreen: bool,
    preview_pane: bool,
    /// Keep the card at its maximum height while the preview pane is enabled
    /// so editing the query never makes the window grow or shrink.
    fixed_height: bool,
}

impl Launcher {
    /// Whether a result row's popup menu is currently open.
    pub fn menu_open(&self) -> bool {
        self.menu_open
    }

    /// Whether a result is being dragged out of the card.
    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// Reload pinned apps from disk, dropping cached app icons so edits made on
    /// the Apps page (new target or custom icon) show up in Run mode.
    fn reload_apps(&mut self) {
        self.run_query = None;
        self.icon_pending.clear();
        self.icon_rows.clear();
        if let Some(worker) = &mut self.icon_worker { worker.cancel(); }
        self.apps = store::load_apps();
        let names: Vec<String> = self.apps.iter().map(|a| a.name.clone()).collect();
        self.icons.retain(|k, _| !names.contains(k));
    }

    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            gfx: None,
            gfx_size: (0, 0),
            scale: 1.0,
            open: false,
            run: false,
            input: InputText::default(),
            all: false,
            results: Vec::new(),
            run_src: Vec::new(),
            top: 0,
            viewport_scrolled: false,
            sel: 0,
            result_focused: false,
            history: SearchHistory::load(),
            history_hot: None,
            history_pending: false,
            programs: Vec::new(),
            apps: Vec::new(),
            icons: HashMap::new(),
            file_details: HashMap::new(),
            icon_pending: HashSet::new(),
            icon_worker: None,
            icon_rows: Vec::new(),
            run_worker: None,
            run_query: None,
            preview_worker: None,
            notice: None,
            x: 0,
            x_f: 0.0,
            x_to: 0,
            y: 0,
            width_px: 0,
            height: 0.0,
            target_h: 0.0,
            alpha: 0.0,
            alpha_to: 0.0,
            slide: 0.0,
            sel_f: 0.0,
            last: None,
            prev_fg: HWND::default(),
            restored_fg: None,
            hover_btn: None,
            tip: None,
            press_btn: None,
            press_row: None,
            row_clicks: RowClicks::default(),
            #[cfg(test)]
            activation_probe: None,
            press_pos: None,
            dragging: false,
            history_delete_press: None,
            result_scroll_grab: None,
            tracking: false,
            menu_open: false,
            preview: None,
            work: RECT::default(),
            monitor: RECT::default(),
            monitor_id: String::new(),
            free: None,
            card_drag: None,
            full_rect: RECT::default(),
            fullscreen: false,
            preview_pane: false,
            fixed_height: false,
        }
    }

    fn ensure_gfx(&mut self, scale: f32) -> bool {
        let (pw, ph) = if self.fullscreen {
            (
                (self.monitor.right - self.monitor.left).max(1),
                (self.monitor.bottom - self.monitor.top).max(1),
            )
        } else {
            (
                ((W + search_preview::WIDTH) * scale).ceil() as i32 + 2,
                (MAX_H * scale).ceil() as i32 + 2,
            )
        };
        if self.gfx.is_some() && (self.scale - scale).abs() < 0.01 && self.gfx_size == (pw, ph) {
            return true;
        }
        match Gfx::new(pw, ph, scale) {
            Ok(g) => {
                self.gfx = Some(g);
                self.gfx_size = (pw, ph);
                self.scale = scale;
                self.icons.clear();
                self.icon_pending.clear();
                self.preview = None;
                self.tip = None;
                true
            }
            Err(_) => false,
        }
    }

    fn screen_w(&self) -> f32 {
        let r = if self.fullscreen && self.full_rect.right > self.full_rect.left {
            self.full_rect.right - self.full_rect.left
        } else {
            self.monitor.right - self.monitor.left
        };
        (r.max(1) as f32 / self.scale).max(1.0)
    }

    fn screen_h(&self) -> f32 {
        let r = if self.fullscreen && self.full_rect.bottom > self.full_rect.top {
            self.full_rect.bottom - self.full_rect.top
        } else {
            self.monitor.bottom - self.monitor.top
        };
        (r.max(1) as f32 / self.scale).max(1.0)
    }

    /// Left column width in logical pixels: fixed W normally; in full screen it
    /// fills the monitor, or splits with the preview pane when that is enabled.
    fn col_w(&self) -> f32 {
        if !self.fullscreen {
            return W;
        }
        let full_w = self.screen_w();
        if !self.preview_pane {
            return full_w;
        }
        let max_col = (full_w - search_preview::MIN_WIDTH).max(200.0);
        let col = (full_w * 0.42).clamp(W.min(max_col), max_col);
        if full_w - col < search_preview::MIN_WIDTH {
            full_w
        } else {
            col
        }
    }

    fn rows_visible(&self) -> usize {
        if self.fullscreen {
            let h = self.height_logical();
            (((h - INPUT_H - PAD - FOOT_H) / ROW_H).floor().max(1.0) as usize).max(1)
        } else {
            MAX_ROWS
        }
    }

    fn height_logical(&self) -> f32 {
        if self.fullscreen {
            return self.screen_h();
        }
        if self.fixed_height {
            return MAX_H;
        }
        let rows = self.results.len().min(MAX_ROWS).max(1) as f32;
        let base = if self.input.units.is_empty() && self.results.is_empty() {
            INPUT_H
        } else {
            INPUT_H + PAD + rows * ROW_H + if self.results.is_empty() { PAD } else { FOOT_H }
        };
        if self.history_hot.is_some() {
            INPUT_H + PAD * 2.0 + self.history.entries().len().max(1) as f32 * HISTORY_ROW_H
        } else {
            base
        }
    }

    fn target_height(&self) -> f32 {
        self.height_logical() * self.scale
    }
    /// Pane size in logical pixels when it fits to the right of the card.
    fn pane_metrics(&self) -> Option<(f32, f32)> {
        let scale = self.scale;
        if scale <= 0.0 {
            return None;
        }
        let height = (self.height_logical() - 1.0).max(1.0);
        if self.fullscreen {
            let pane_w = self.screen_w() - self.col_w();
            if pane_w < search_preview::MIN_WIDTH {
                return None;
            }
            return Some((pane_w, height));
        }
        if self.work.right <= self.work.left || self.width_px <= 0 {
            return None;
        }
        let margin = 8.0 * scale;
        let work_w = (self.work.right - self.work.left) as f32;
        let avail_w = work_w - 2.0 * margin - self.width_px as f32;
        let pane_w = (search_preview::WIDTH * scale).min(avail_w);
        if pane_w < search_preview::MIN_WIDTH * scale {
            return None;
        }
        Some((pane_w / scale, height))
    }

    fn file_result(&self, row: usize) -> Option<&str> {
        if self.run || self.history_hot.is_some() {
            return None;
        }
        self.results.get(row).map(String::as_str).filter(|path| {
            quick::split(path).is_none() && std::path::Path::new(path).is_absolute()
        })
    }

}

fn row_at(l: &Launcher, y: f32) -> Option<usize> {
    if l.history_hot.is_some() {
        return None;
    }
    let rel = y - (INPUT_H + PAD);
    if rel < 0.0 {
        return None;
    }
    let row = (rel / ROW_H).floor() as usize;
    (row < l.rows_visible() && l.top + row < l.results.len()).then(|| l.top + row)
}

fn history_row_at(l: &Launcher, y: f32) -> Option<usize> {
    let rel = y - (INPUT_H + PAD);
    if rel < 0.0 {
        return None;
    }
    let row = (rel / HISTORY_ROW_H).floor() as usize;
    (row < l.history.entries().len()).then_some(row)
}

fn history_delete_hit(l: &Launcher, row: usize, x: f32, y: f32) -> bool {
    let r = history_row_rect(row, l.col_w());
    let del = history_delete_rect(r);
    del.contains(x, y) && l.history_hot.is_some()
}

/// The file path a result row stands for, when it can be dragged out (search
/// mode only; quick rows and Run rows are not files).
fn draggable_result(run: bool, results: &[String], row: usize) -> Option<String> {
    if run {
        return None;
    }
    results.get(row).filter(|p| quick::split(p).is_none()).cloned()
}

struct RowDraw {
    details: Option<crate::icon_work::Details>,
    name: String,
    sub: String,
    glyph: Option<char>,
    icon: Option<ID2D1Bitmap>,
    fallback: RowFallback,
}

/// What to draw in the icon slot when a row has no bitmap.
#[derive(Clone, Copy)]
enum RowFallback {
    /// Generic document glyph (file rows without an icon).
    Generic,
    /// App icon still loading: leave the slot empty to avoid a flash.
    Blank,
    /// Accent circle with a keyboard glyph (`hotkey:` apps).
    Hotkey,
    /// Letter badge in a stable color, like the Apps page.
    Badge(char, Color),
}

impl App {
    pub fn is_launcher(&self, hwnd: HWND) -> bool {
        self.launcher.as_ref().is_some_and(|l| l.hwnd == hwnd)
    }

    pub fn launcher_open(&self) -> bool {
        self.launcher.as_ref().is_some_and(|l| l.open)
    }

    /// The card is open, not showing a popup menu, and another window owns the foreground.
    pub(crate) fn launcher_foreground_lost(&self, fg: HWND) -> bool {
        self.launcher.as_ref().is_some_and(|l| l.open && !l.menu_open && !l.dragging && fg != l.hwnd)
    }

    /// Foreground just went back to the app the card was opened over. That
    /// change came from closing the card, not from the user switching apps, so
    /// it must not close a pop or panel that the same click was opening.
    pub(crate) fn take_launcher_restore(&mut self, fg: HWND) -> bool {
        match self.launcher.as_mut().and_then(|l| l.restored_fg.take()) {
            Some(restored) => restored == fg,
            None => false,
        }
    }

    /// Global hotkey entry: open the card in search mode, or close it.
    pub fn toggle_launcher(&mut self, run: bool) {
        let state = self.launcher.as_ref().map(|l| (l.open, l.run));
        match state {
            Some((true, r)) => {
                if r == run {
                    self.close_launcher();
                } else {
                    self.launcher_set_mode(run);
                }
            }
            _ => self.show_launcher(run),
        }
    }

    fn show_launcher(&mut self, run: bool) {
        // The search unit opens on the display under the pointer at trigger
        // time; it is independent from the notch display.
        let target = self.launcher_target_monitor();
        let scale = target.scale;
        let full = target.rect;
        let work = target.work_or_rect();
        let fixed_height = self.cfg.search_preview;
        let fullscreen = self.cfg.search_fullscreen;
        let preview_pane = self.cfg.search_preview;
        let on_notch = full == self.mon;
        let full_rect = self.launcher_full_rect(work, full, scale, on_notch);
        let prev = unsafe { GetForegroundWindow() };
        let Some(l) = self.launcher.as_mut() else { return };
        l.monitor = full;
        l.monitor_id = target.id;
        l.work = work;
        l.free = None;
        l.card_drag = None;
        l.full_rect = full_rect;
        l.fullscreen = fullscreen;
        l.preview_pane = preview_pane;
        if !l.ensure_gfx(scale) {
            return;
        }
        l.run = run;
        l.input = if run || !l.history.prefill {
            InputText::default()
        } else {
            InputText::new(l.history.entries().first().map_or("", String::as_str))
        };
        l.all = !l.input.units.is_empty();
        l.result_focused = false;
        l.history_hot = None;
        l.history_pending = false;
        l.history_delete_press = None;
        l.press_row = None;
        l.row_clicks.cancel();
        l.press_pos = None;
        l.press_btn = None;
        l.hover_btn = None;
        l.result_scroll_grab = None;
        l.notice = None;
        l.menu_open = false;
        l.tracking = false;
        if run {
            l.programs.clear();
            l.reload_apps();
        }
        let (res, src): (Vec<_>, Vec<_>) = if run {
            run::suggest_fast("", &run::history(), &[], &l.apps).into_iter().unzip()
        } else {
            (vec![], vec![])
        };
        l.results = res;
        l.run_src = src;
        l.top = 0;
        l.sel = 0;
        l.sel_f = 0.0;
        l.viewport_scrolled = false;
        l.prev_fg = prev;
        l.restored_fg = None;
        l.work = work;
        l.monitor = full;
        l.fullscreen = fullscreen;
        l.preview_pane = preview_pane;
        l.fixed_height = fixed_height;
        l.preview = None;
        l.tip = None;
        unsafe {
            let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
            let _ = KillTimer(Some(l.hwnd), T_PDF);
            let _ = KillTimer(Some(l.hwnd), T_TIP);
        }
        let target = l.target_height();
        l.target_h = target;
        l.height = target;
        l.alpha = 0.0;
        l.alpha_to = 1.0;
        l.last = None;
        if fullscreen {
            l.slide = 0.0;
            l.width_px = (full_rect.right - full_rect.left).max(1);
            l.x = full_rect.left;
            l.y = full_rect.top;
        } else {
            l.slide = SLIDE * scale;
            l.width_px = (W * scale).round() as i32;
            l.x = work.left + (work.right - work.left - l.width_px) / 2;
            l.y = work.top + (work.bottom - work.top) / 5;
        }
        l.x_f = l.x as f32;
        l.x_to = l.x;
        l.open = true;
        let hwnd = l.hwnd;
        launcher_activatable(hwnd, true);
        self.render_launcher();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(hwnd);
            SetTimer(Some(hwnd), T_ANIM, 15, None);
        }
        self.render_launcher();
        if !run && self.launcher.as_ref().is_some_and(|l| !l.input.units.is_empty()) {
            self.refresh_launcher();
        }
    }

    /// Re-resolve the search unit's display after a display change or DPI
    /// change. Moving the notch does not close or move a search unit that is
    /// already open on another display.
    pub(crate) fn reflow_launcher(&mut self) {
        let Some((open, id, rect)) = self.launcher.as_ref().map(|l| (l.open, l.monitor_id.clone(), l.monitor)) else { return };
        if !open {
            return;
        }
        let target = sys::monitor_list().into_iter().find(|m| !id.is_empty() && m.id == id)
            .or_else(|| sys::monitor_of_rect(&rect))
            .or_else(sys::primary_monitor);
        let Some(t) = target else { return };
        let scale = t.scale;
        let work = t.work_or_rect();
        let on_notch = t.rect == self.mon;
        let full_rect = Self::full_rect(self.cfg.auto_hide, self.cfg.top_bar, work, t.rect, scale, on_notch);
        let (changed, ok) = {
            let Some(l) = self.launcher.as_mut() else { return };
            let changed = l.monitor != t.rect || l.monitor_id != t.id || (l.scale - scale).abs() > 0.01;
            let rect_changed = l.full_rect != full_rect;
            if !changed && !rect_changed {
                return;
            }
            l.monitor = t.rect;
            l.monitor_id = t.id;
            l.work = work;
            l.full_rect = full_rect;
            let mut ok = true;
            if changed {
                l.free = None;
                l.preview = None;
                if l.ensure_gfx(scale) {
                    l.width_px = (W * scale).round() as i32;
                    l.target_h = l.target_height();
                    l.height = l.target_h;
                } else {
                    ok = false;
                }
            }
            if ok {
                if l.fullscreen {
                    l.width_px = (full_rect.right - full_rect.left).max(1);
                    l.target_h = l.target_height();
                    l.height = l.target_h;
                    l.x = full_rect.left;
                    l.y = full_rect.top;
                    l.x_f = l.x as f32;
                    l.x_to = l.x;
                } else if changed || l.free.is_none() {
                    l.x = work.left + (work.right - work.left - l.width_px) / 2;
                    l.y = work.top + (work.bottom - work.top) / 5;
                    l.x_f = l.x as f32;
                    l.x_to = l.x;
                }
            }
            (changed, ok)
        };
        if !ok {
            self.close_launcher();
            return;
        }
        if changed {
            self.sync_launcher_preview(true);
        }
        self.render_launcher();
    }

    /// File path currently eligible for the search preview pane.
    fn launcher_preview_target(&self) -> Option<String> {
        if !self.cfg.search_preview {
            return None;
        }
        let l = self.launcher.as_ref()?;
        if !l.open || l.run || l.history_hot.is_some() || l.input.units.is_empty() {
            return None;
        }
        l.file_result(l.sel).map(str::to_owned)
    }

    fn clear_launcher_preview(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        l.preview = None;
        if let Some(worker) = &mut l.preview_worker { worker.cancel(); }
        unsafe {
            let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
            let _ = KillTimer(Some(l.hwnd), T_PDF);
        }
    }

    fn sync_launcher_preview(&mut self, immediate: bool) {
        let target = self.launcher_preview_target();
        let current = self
            .launcher
            .as_ref()
            .and_then(|l| l.preview.as_ref().map(|p| p.path.clone()));
        match target {
            None => {
                if current.is_some() {
                    self.clear_launcher_preview();
                    self.render_launcher();
                } else if let Some(l) = self.launcher.as_mut() {
                    unsafe {
                        let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
                    }
                }
            }
            Some(path) if Some(&path) == current.as_ref() => {
                if let Some(l) = self.launcher.as_mut() {
                    unsafe {
                        let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
                    }
                }
            }
            Some(_) => {
                if immediate {
                    self.load_launcher_preview();
                } else if let Some(l) = self.launcher.as_mut() {
                    unsafe {
                        SetTimer(Some(l.hwnd), T_PREVIEW, 70, None);
                    }
                }
            }
        }
    }

    fn load_launcher_preview(&mut self) {
        let Some(path) = self.launcher_preview_target() else {
            self.clear_launcher_preview();
            self.render_launcher();
            return;
        };
        let prepared = {
            let Some(l) = self.launcher.as_ref() else { return };
            if l.preview.as_ref().is_some_and(|p| p.path == path) {
                return;
            }
            l.pane_metrics().and_then(|(pw, ph)| {
                let gfx = l.gfx.as_ref()?;
                Some((l.hwnd, Preview::start(&path, gfx, pw, ph, l.scale)))
            })
        };
        let Some((hwnd, preview)) = prepared else {
            self.clear_launcher_preview();
            self.render_launcher();
            return;
        };
        let pending = preview.pending();
        if let Some(l) = self.launcher.as_mut() {
            l.preview = Some(preview);
            if l.preview_worker.is_none() {
                l.preview_worker = crate::background::Latest::new_cancellable(hwnd, WM_PREVIEW_DATA, |path: String,cancellation| crate::app::viewer::FileData::read_cancellable(&path,||cancellation.cancelled()));
            }
            if let Some(worker) = &mut l.preview_worker { worker.submit(path); }
            unsafe {
                if pending {
                    SetTimer(Some(hwnd), T_PDF, 15, None);
                } else {
                    let _ = KillTimer(Some(hwnd), T_PDF);
                }
            }
        }
        self.render_launcher();
    }

    /// Full-screen card bounds, like a maximized ordinary window: the work
    /// area (respecting the taskbar). The top bar's strip is reserved when it
    /// is always shown; with auto-hide or no top bar the card starts at the
    /// monitor top and the topmost notch/bar overlay it.
    fn launcher_full_rect(&self, work: RECT, mon: RECT, scale: f32, on_notch: bool) -> RECT {
        Self::full_rect(self.cfg.auto_hide, self.cfg.top_bar, work, mon, scale, on_notch)
    }

    fn full_rect(auto_hide: bool, top_bar: bool, work: RECT, mon: RECT, scale: f32, on_notch: bool) -> RECT {
        let valid = work.right > work.left && work.bottom > work.top;
        let (l, wt, r, b) = if valid {
            (work.left, work.top, work.right, work.bottom)
        } else {
            (mon.left, mon.top, mon.right, mon.bottom)
        };
        if !on_notch {
            // On another display there is no notch or top bar to reserve:
            // behave like an ordinary maximised window over the work area.
            let top = wt.max(mon.top).min(b - 1);
            return RECT { left: l, top, right: r, bottom: b };
        }
        // Like a maximized normal window: the top bar reserves its strip when
        // it is always shown; with auto-hide the bar and notch are hidden until
        // the pointer reaches the top edge, so the card may use the full area
        // and they overlay it when they pop out.
        let top = if auto_hide {
            mon.top
        } else if top_bar {
            mon.top + (crate::bar::BAR_H * scale).round() as i32
        } else {
            wt.max(mon.top)
        };
        let top = top.min(b - 1);
        RECT { left: l, top, right: r, bottom: b }
    }

    /// Display under the pointer right now, falling back to the notch display.
    fn launcher_target_monitor(&self) -> sys::Monitor {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_ok() {
            if let Some(m) = sys::monitor_at_point(p.x, p.y) {
                return m;
            }
        }
        sys::monitor_of_rect(&self.mon)
            .or_else(sys::primary_monitor)
            .unwrap_or_else(|| sys::Monitor {
                id: self.cfg.monitor_id.clone(),
                rect: self.mon,
                work: self.mon,
                scale: self.scale,
                primary: true,
            })
    }

    fn toggle_launcher_preview(&mut self) {
        self.cfg.search_preview = !self.cfg.search_preview;
        store::save_config(&self.cfg);
        let locked = self.cfg.search_preview;
        if let Some(l) = self.launcher.as_mut() {
            l.preview_pane = locked;
            l.fixed_height = locked;
            l.target_h = l.target_height();
        }
        if locked {
            self.sync_launcher_preview(true);
        } else {
            self.clear_launcher_preview();
        }
        self.start_launcher_anim();
        self.render_launcher();
    }

    fn toggle_launcher_fullscreen(&mut self) {
        self.cfg.search_fullscreen = !self.cfg.search_fullscreen;
        store::save_config(&self.cfg);
        let fullscreen = self.cfg.search_fullscreen;
        let Some((work, mon, scale, open, free)) = self.launcher.as_ref().map(|l| (l.work, l.monitor, l.scale, l.open, l.free)) else { return };
        if !open {
            return;
        }
        let full_rect = self.launcher_full_rect(work, mon, scale, mon == self.mon);
        let Some(l) = self.launcher.as_mut() else { return };
        l.fullscreen = fullscreen;
        l.full_rect = full_rect;
        l.preview = None;
        l.tip = None;
        unsafe {
            let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
            let _ = KillTimer(Some(l.hwnd), T_PDF);
            let _ = KillTimer(Some(l.hwnd), T_TIP);
        }
        if fullscreen {
            l.width_px = (full_rect.right - full_rect.left).max(1);
            l.x = full_rect.left;
            l.y = full_rect.top;
            l.slide = 0.0;
        } else {
            let work = l.work;
            l.width_px = (W * scale).round() as i32;
            if let Some((fx, fy)) = free {
                l.x = fx;
                l.y = fy;
            } else {
                l.x = work.left + (work.right - work.left - l.width_px) / 2;
                l.y = work.top + (work.bottom - work.top) / 5;
            }
            l.slide = 0.0;
        }
        l.x_f = l.x as f32;
        l.x_to = l.x;
        if !l.ensure_gfx(scale) {
            return;
        }
        let target = l.target_height();
        l.target_h = target;
        l.height = target;
        l.last = None;
        self.sync_launcher_preview(true);
        self.start_launcher_anim();
        self.render_launcher();
    }

    /// Close the card at once, without the fade-out, so it cannot show up in a
    /// screen capture taken right after.
    pub fn close_launcher_now(&mut self) {
        self.close_launcher();
        let Some(l) = self.launcher.as_mut() else { return };
        l.run_query = None;
        if let Some(worker) = &mut l.run_worker { worker.cancel(); }
        if let Some(worker) = &mut l.icon_worker { worker.cancel(); }
        if let Some(worker) = &mut l.preview_worker { worker.cancel(); }
        l.open = false;
        l.row_clicks.cancel();
        l.alpha = 0.0;
        l.alpha_to = 0.0;
        l.slide = 0.0;
        l.restored_fg = None;
        l.icons.clear();
        l.icon_pending.clear();
        l.preview = None;
        l.tip = None;
        l.result_scroll_grab = None;
        l.gfx = None;
        let hwnd = l.hwnd;
        unsafe {
            let _ = KillTimer(Some(hwnd), T_ANIM);
            let _ = KillTimer(Some(hwnd), T_PREVIEW);
            let _ = KillTimer(Some(hwnd), T_PDF);
            let _ = KillTimer(Some(hwnd), T_TIP);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub fn close_launcher(&mut self) {
        let Some(l) = self.launcher.as_ref() else { return };
        if !l.open {
            return;
        }
        QUERY_SEQ.fetch_add(1, Ordering::SeqCst);
        let hwnd = l.hwnd;
        let prev = l.prev_fg;
        self.remember_search();
        let Some(l) = self.launcher.as_mut() else { return };
        // Closing with an empty bar or from Run mode leaves the next search empty.
        if l.run || l.input.units.is_empty() {
            l.history.set_prefill(false);
        }
        l.run_query = None;
        if let Some(worker) = &mut l.run_worker { worker.cancel(); }
        if let Some(worker) = &mut l.icon_worker { worker.cancel(); }
        if let Some(worker) = &mut l.preview_worker { worker.cancel(); }
        l.open = false;
        l.alpha_to = 0.0;
        l.row_clicks.cancel();
        l.history_hot = None;
        l.history_delete_press = None;
        l.press_row = None;
        l.press_pos = None;
        l.press_btn = None;
        l.notice = None;
        l.hover_btn = None;
        l.tip = None;
        l.result_scroll_grab = None;
        l.card_drag = None;
        l.last = None;
        l.preview = None;
        launcher_activatable(hwnd, false);
        unsafe {
            let _ = KillTimer(Some(hwnd), T_DEBOUNCE);
            let _ = KillTimer(Some(hwnd), T_NOTICE);
            let _ = KillTimer(Some(hwnd), T_PREVIEW);
            let _ = KillTimer(Some(hwnd), T_PDF);
            let _ = KillTimer(Some(hwnd), T_TIP);
        }
        self.ime.clear(hwnd);
        unsafe {
            // Only hand the foreground back when the card still owns it. If focus
            // already moved to another window (clicked elsewhere, Nock's panel
            // taking focus), restoring `prev` would steal that focus.
            let _ = ReleaseCapture();
            let fg = GetForegroundWindow();
            if fg == hwnd && !prev.0.is_null() && prev != hwnd && IsWindow(Some(prev)).as_bool() {
                if SetForegroundWindow(prev).as_bool() {
                    l.restored_fg = Some(prev);
                }
            }
            SetTimer(Some(hwnd), T_ANIM, 15, None);
        }
    }

    fn launcher_set_mode(&mut self, run: bool) {
        self.remember_search();
        let Some(l) = self.launcher.as_mut() else { return };
        if l.run == run {
            return;
        }
        l.run = run;
        l.input = InputText::default();
        l.row_clicks.cancel();
        l.viewport_scrolled = false;
        l.history.set_prefill(false);
        l.all = false;
        l.result_focused = false;
        l.history_hot = None;
        l.history_pending = false;
        l.notice = None;
        l.history_delete_press = None;
        l.press_row = None;
        l.press_pos = None;
        l.result_scroll_grab = None;
        l.top = 0;
        l.sel = 0;
        l.sel_f = 0.0;
        l.preview = None;
        l.tip = None;
        QUERY_SEQ.fetch_add(1, Ordering::SeqCst);
        unsafe {
            let _ = KillTimer(Some(l.hwnd), T_DEBOUNCE);
            let _ = KillTimer(Some(l.hwnd), T_PREVIEW);
            let _ = KillTimer(Some(l.hwnd), T_PDF);
            let _ = KillTimer(Some(l.hwnd), T_TIP);
        }
        if run {
            l.programs.clear();
            l.reload_apps();
            let (res, src): (Vec<_>, Vec<_>) = run::suggest_fast("", &run::history(), &[], &l.apps).into_iter().unzip();
            l.results = res;
            l.run_src = src;
        } else {
            l.results.clear();
            l.run_src.clear();
        }
        let h = l.target_height();
        l.target_h = h;
        self.start_launcher_anim();
        self.render_launcher();
    }

    fn start_launcher_anim(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        if l.last.is_none() {
            l.last = Some(Instant::now());
        }
        unsafe {
            SetTimer(Some(l.hwnd), T_ANIM, 15, None);
        }
    }

    fn step_launcher(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        let now = Instant::now();
        let dt = l.last.map_or(0.016, |t| (now - t).as_secs_f32()).min(0.05);
        l.last = Some(now);
        let k = 1.0 - (-dt * 20.0).exp();
        let ks = 1.0 - (-dt * 32.0).exp();
        let mut moving = false;
        {
            let ease = |v: &mut f32, target: f32, kk: f32, eps: f32, moving: &mut bool| {
                *v += (target - *v) * kk;
                if (*v - target).abs() < eps {
                    *v = target;
                } else {
                    *moving = true;
                }
            };
            ease(&mut l.alpha, l.alpha_to, k, 0.004, &mut moving);
            ease(&mut l.height, l.target_h, k, 0.6, &mut moving);
            ease(&mut l.slide, 0.0, k, 0.6, &mut moving);
            ease(&mut l.x_f, l.x_to as f32, k, 0.6, &mut moving);
            let want = if l.results.is_empty() || l.history_hot.is_some() {
                0.0
            } else {
                l.sel as f32 - l.top as f32
            };
            ease(&mut l.sel_f, want, ks, 0.01, &mut moving);
        }
        let hwnd = l.hwnd;
        if !l.open && l.alpha == 0.0 {
            // The card is transient: release the drawing surface and icon cache
            // while it is hidden so an idle Nock pays nothing for it.
            l.icons.clear();
            l.file_details.clear();
            l.icon_pending.clear();
            l.gfx = None;
            unsafe {
                let _ = KillTimer(Some(hwnd), T_ANIM);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            return;
        }
        if !moving {
            unsafe {
                let _ = KillTimer(Some(hwnd), T_ANIM);
            }
        }
        self.render_launcher();
    }

    fn remember_search(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        if l.run || !l.open {
            return;
        }
        if !std::mem::take(&mut l.history_pending) {
            return;
        }
        let text = String::from_utf16_lossy(&l.input.units);
        l.history.remember(&text);
    }

    fn refresh_launcher(&mut self) {
        let Some(l) = self.launcher.as_ref() else { return };
        if !l.open || l.run {
            return;
        }
        let q = String::from_utf16_lossy(&l.input.units);
        let hw = l.hwnd.0 as isize;
        let seq = QUERY_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
        if q.trim().is_empty() {
            self.apply_launcher_results(seq, vec![]);
            return;
        }
        search::submit(seq, q, hw);
    }

    fn apply_launcher_results(&mut self, seq: u64, res: Vec<String>) {
        if seq != QUERY_SEQ.load(Ordering::SeqCst) {
            return;
        }
        let Some(l) = self.launcher.as_mut() else { return };
        if !l.open || l.run {
            return;
        }
        // Preserve selected items and the viewport across partial drive replies,
        // but never combine clicks across a potentially reordered result list.
        let selected = (l.result_focused || l.viewport_scrolled).then(|| l.results.get(l.sel).cloned()).flatten();
        let first_visible = l.results.get(l.top).cloned();
        l.row_clicks.cancel();
        l.press_row = None;
        l.press_pos = None;
        l.results = res;
        if let Some(index) = selected.and_then(|value| l.results.iter().position(|row| *row == value)) {
            l.sel = index;
            let visible = l.rows_visible();
            let top = first_visible.and_then(|value| l.results.iter().position(|row| *row == value)).unwrap_or(l.top);
            l.top = top.min(l.results.len().saturating_sub(visible));
            l.sel_f = index as f32 - l.top as f32;
        } else {
            l.top = 0;
            l.sel = 0;
            l.sel_f = 0.0;
            l.result_focused = false;
        }
        let h = l.target_height();
        l.target_h = h;
        self.start_launcher_anim();
        self.render_launcher();
        self.sync_launcher_preview(false);
    }

    fn on_launcher_results(&mut self) {
        let a = ANSWER.lock().unwrap().take();
        if let Some((seq, res)) = a {
            if self.launcher.as_ref().is_some_and(|l| l.open) {
                self.apply_launcher_results(seq, res);
            }
        }
    }

    fn on_launcher_icons(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        let Some(tiles) = l.icon_worker.as_mut().and_then(crate::icon_work::Worker::poll) else { return };
        l.icon_pending.clear();
        if let Some(g) = &l.gfx {
            for (row, tile) in l.icon_rows.iter().zip(tiles) {
                let bitmap = tile.image.as_ref().and_then(|image| g.bitmap_from_raster(image).ok());
                if let Some(details) = tile.details { l.file_details.insert(row.clone(), details); }
                l.icons.insert(row.clone(), bitmap);
            }
        }
        self.render_launcher();
    }
    fn ensure_icons(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        if !l.open { return; }
        if l.icons.len() > 300 { l.icons.clear(); l.file_details.clear(); l.icon_pending.clear(); }
        let mut keys = Vec::new();
        for (index, path) in l.results.iter().enumerate().skip(l.top).take(l.rows_visible()) {
            if quick::split(path).is_some() || l.icons.contains_key(path) { continue; }
            let app = match l.run.then(|| l.run_src.get(index)).flatten() { Some(run::Src::App(i)) => l.apps.get(*i), _ => None };
            let key = if let Some(app) = app { crate::icon_work::Key::app(app) }
                else { crate::icon_work::Key::file(icon_path(path)) };
            keys.push((path.clone(), key));
        }
        let visible: HashSet<_> = keys.iter().map(|(path, _)| path.clone()).collect();
        if visible.is_empty() || visible == l.icon_pending { return; }
        l.icon_pending = visible;
        if l.icon_worker.is_none() { l.icon_worker = crate::icon_work::worker(l.hwnd, WM_ICONS); }
        // Carry each row's identity separately from the target used for extraction.
        // The worker returns tiles in the same order; current request owns this map.
        l.icon_rows = keys.iter().map(|(path, _)| path.clone()).collect();
        if let Some(worker) = &mut l.icon_worker { worker.submit(keys.into_iter().map(|(_, key)| key).collect()); }
    }
    fn ensure_run_suggestions(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        if !l.open || !l.run {
            l.run_query = None;
            if let Some(worker) = &mut l.run_worker { worker.cancel(); }
            return;
        }
        let query = String::from_utf16_lossy(&l.input.units);
        if l.run_query.as_deref() == Some(&query) { return; }
        l.run_query = Some(query.clone());
        if l.run_worker.is_none() {
            let mut cache: Option<(Instant, Vec<String>)> = None;
            l.run_worker = crate::background::Latest::new(l.hwnd, WM_RUN, move |(query, apps): (String, Vec<store::AppEntry>)| {
                if cache.as_ref().is_none_or(|(at, _)| at.elapsed().as_secs() >= 60) { cache = Some((Instant::now(), run::programs())); }
                let programs = &cache.as_ref().unwrap().1;
                (programs.clone(), run::suggest(&query, &run::history(), programs, &apps))
            });
        }
        if let Some(worker) = &mut l.run_worker { worker.submit((query, l.apps.clone())); }
    }
    fn on_run_suggestions(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        let Some((programs, rows)) = l.run_worker.as_mut().and_then(crate::background::Latest::poll) else { return };
        if !l.open || !l.run { return; }
        l.programs = programs;
        let (results, sources): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        if l.results == results && l.run_src == sources { return; }
        let selected = l.result_focused.then(|| l.results.get(l.sel).cloned()).flatten();
        let first = l.results.get(l.top).cloned();
        l.results = results; l.run_src = sources;
        l.sel = selected.and_then(|path| l.results.iter().position(|p| *p == path)).unwrap_or(0);
        l.top = first.and_then(|path| l.results.iter().position(|p| *p == path)).unwrap_or(0).min(l.results.len().saturating_sub(l.rows_visible()));
        l.sel_f = l.sel as f32 - l.top as f32;
        l.row_clicks.cancel(); l.press_row = None; l.press_pos = None;
        l.target_h = l.target_height();
        self.start_launcher_anim(); self.render_launcher();
    }
    fn on_launcher_preview_data(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        let Some(data) = l.preview_worker.as_mut().and_then(crate::background::Latest::poll) else { return };
        let (Some(preview), Some(gfx)) = (&mut l.preview, &l.gfx) else { return };
        if !l.open || preview.path != data.path { return; }
        preview.apply(data, gfx);
        if preview.pending() { unsafe { SetTimer(Some(l.hwnd), T_PDF, 15, None); } }
        self.render_launcher();
    }

    fn launcher_text_changed(&mut self) {
        QUERY_SEQ.fetch_add(1, Ordering::SeqCst);
        self.clear_launcher_preview();
        let Some(l) = self.launcher.as_mut() else { return };
        l.row_clicks.cancel();
        l.viewport_scrolled = false;
        l.all = false;
        l.result_focused = false;
        l.history_delete_press = None;
        l.press_row = None;
        l.press_pos = None;
        l.notice = None;
        l.history_hot = None;
        let text = String::from_utf16_lossy(&l.input.units);
        if !l.run {
            l.history_pending = !l.input.units.is_empty();
            // Typing a search prefills it next time; emptying the bar forgets it.
            l.history.set_prefill(!l.input.units.is_empty());
        }
        if !l.run && text.starts_with('>') {
            let rest = text[1..].trim_start().to_string();
            l.run = true;
            l.input = InputText::new(&rest);
            l.history_pending = false;
            l.history.set_prefill(false);
            l.programs.clear();
            l.reload_apps();
            l.results.clear();
            l.run_src.clear();
            l.top = 0;
            l.sel = 0;
            l.sel_f = 0.0;
        }
        if l.run {
            l.history.set_prefill(false);
            let query = String::from_utf16_lossy(&l.input.units);
            let (res, src): (Vec<_>, Vec<_>) = run::suggest_fast(&query, &run::history(), &l.programs, &l.apps).into_iter().unzip();
            l.results = res;
            l.run_src = src;
            l.top = 0;
            l.sel = 0;
            l.sel_f = 0.0;
            l.result_focused = false;
            let h = l.target_height();
            l.target_h = h;
        } else if l.input.units.is_empty() {
            unsafe {
                let _ = KillTimer(Some(l.hwnd), T_DEBOUNCE);
            }
            l.results.clear();
            l.run_src.clear();
            l.top = 0;
            l.sel = 0;
            l.sel_f = 0.0;
            let h = l.target_height();
            l.target_h = h;
        } else {
            unsafe {
                SetTimer(Some(l.hwnd), T_DEBOUNCE, 70, None);
            }
            let h = l.target_height();
            l.target_h = h;
        }
        self.start_launcher_anim();
        self.render_launcher();
    }

    fn launcher_char(&mut self, c: u16) {
        let Some(l) = self.launcher.as_mut() else { return };
        if c >= 0x20 && c != 0x7f && l.input.type_unit(c, l.all) {
            self.launcher_text_changed();
        }
    }

    pub(crate) fn launcher_paste(&mut self, text: &str) {
        let Some(l) = self.launcher.as_mut() else { return };
        let pasted: Vec<u16> = text
            .lines()
            .next()
            .unwrap_or("")
            .encode_utf16()
            .filter(|&c| c >= 0x20 && c != 0x7f)
            .collect();
        if !pasted.is_empty() && l.input.insert(&pasted, l.all) {
            self.launcher_text_changed();
        }
    }

    fn launcher_erase(&mut self, backwards: bool, word: bool) {
        let Some(l) = self.launcher.as_mut() else { return };
        let all = l.all;
        if l.input.erase(backwards, word, all) {
            self.launcher_text_changed();
        }
    }

    fn launcher_move_sel(&mut self, delta: isize) {
        let Some(l) = self.launcher.as_mut() else { return };
        if l.results.is_empty() {
            return;
        }
        l.row_clicks.cancel();
        l.press_row = None;
        l.press_pos = None;
        l.sel = (l.sel as isize + delta).clamp(0, l.results.len() as isize - 1) as usize;
        l.all = false;
        l.result_focused = true;
        let visible = l.rows_visible();
        if l.sel >= l.top + visible {
            l.top = l.sel + 1 - visible;
        }
        if l.sel < l.top {
            l.top = l.sel;
        }
        self.start_launcher_anim();
        self.render_launcher();
        self.sync_launcher_preview(false);
    }

    fn launcher_key(&mut self, vk: u16, repeat: bool) {
        let Some(l) = self.launcher.as_ref() else { return };
        if !l.open {
            return;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
        let history_open = l.history_hot.is_some();
        if let Some(hot) = l.history_hot {
            match VIRTUAL_KEY(vk) {
                VK_ESCAPE => {
                    self.show_launcher_history(false);
                    return;
                }
                VK_RETURN => {
                    if !repeat {
                        self.launcher_choose_history(hot);
                    }
                    return;
                }
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => {
                    let delta = match VIRTUAL_KEY(vk) {
                        VK_UP => -1,
                        VK_DOWN => 1,
                        VK_PRIOR => -10,
                        _ => 10,
                    };
                    if let Some(l) = self.launcher.as_mut() {
                        if let Some(h) = l.history_hot.as_mut() {
                            let last = l.history.entries().len().saturating_sub(1) as isize;
                            *h = (*h as isize + delta).clamp(0, last) as usize;
                        }
                    }
                    self.render_launcher();
                    return;
                }
                VK_LEFT | VK_RIGHT | VK_HOME | VK_END | VK_BACK | VK_DELETE => self.show_launcher_history(false),
                _ => {}
            }
        }
        match VIRTUAL_KEY(vk) {
            VK_ESCAPE => self.close_launcher(),
            VK_RETURN => {
                if repeat {
                    return;
                }
                let run = self.launcher.as_ref().is_some_and(|l| l.run);
                self.launcher_activate_selected(Activation::keyboard(run, ctrl, shift));
            }
            VK_DOWN => self.launcher_move_sel(1),
            VK_UP => self.launcher_move_sel(-1),
            VK_NEXT => {
                let rows = self.launcher.as_ref().map_or(MAX_ROWS, |l| l.rows_visible()) as isize;
                self.launcher_move_sel(rows);
            }
            VK_PRIOR => {
                let rows = self.launcher.as_ref().map_or(MAX_ROWS, |l| l.rows_visible()) as isize;
                self.launcher_move_sel(-rows);
            }
            VK_LEFT | VK_RIGHT | VK_HOME | VK_END => {
                let Some(l) = self.launcher.as_mut() else { return };
                let at = match VIRTUAL_KEY(vk) {
                    VK_HOME => 0,
                    VK_END => l.input.units.len(),
                    VK_LEFT if l.all => 0,
                    VK_RIGHT if l.all => l.input.units.len(),
                    VK_LEFT => l.input.previous(ctrl),
                    _ => l.input.next(ctrl),
                };
                l.input.set_cursor(at);
                l.all = false;
                l.result_focused = false;
                self.render_launcher();
            }
            VK_BACK => {
                let empty_run = self.launcher.as_ref().is_some_and(|l| l.run && l.input.units.is_empty());
                if empty_run {
                    self.launcher_set_mode(false);
                } else {
                    self.launcher_erase(true, ctrl);
                }
            }
            VK_DELETE => {
                if !self.launcher_forget_selected() {
                    self.launcher_erase(false, ctrl);
                }
            }
            VIRTUAL_KEY(0x41) if ctrl => {
                self.remember_search();
                if let Some(l) = self.launcher.as_mut() {
                    let end = l.input.units.len();
                    l.input.set_cursor(end);
                    l.all = end > 0;
                    l.result_focused = false;
                }
                self.render_launcher();
            }
            VIRTUAL_KEY(0x43) if ctrl => self.launcher_copy(),
            VIRTUAL_KEY(0x58) if ctrl => {
                let text = self.launcher.as_ref().map(|l| String::from_utf16_lossy(&l.input.units)).unwrap_or_default();
                if sys::set_clipboard_text(self.hwnd, &text) {
                    if let Some(l) = self.launcher.as_mut() {
                        l.input = InputText::default();
                    }
                    self.launcher_text_changed();
                }
            }
            VIRTUAL_KEY(0x53) if ctrl => self.launcher_add_shelf(),
            VK_TAB if self.launcher.as_ref().is_some_and(|l| l.run) => {
                let line = self.launcher.as_ref().and_then(|l| l.results.get(l.sel).cloned());
                if let Some(line) = line {
                    if let Some(l) = self.launcher.as_mut() {
                        l.input = InputText::new(&line);
                    }
                    self.launcher_text_changed();
                }
            }
            VK_F4 if !self.launcher.as_ref().is_some_and(|l| l.run) => {
                self.show_launcher_history(!history_open);
            }
            _ => {}
        }
    }

    fn launcher_open_selected(&mut self, reveal: bool) {
        let Some(l) = self.launcher.as_ref() else { return };
        if l.run {
            self.launcher_run_selected(false);
            return;
        }
        if l.history_hot.is_some() {
            return;
        }
        let Some(p) = l.results.get(l.sel).cloned() else { return };
        self.remember_search();
        self.close_launcher();
        if let Some((.., act)) = quick::split(&p) {
            self.launcher_quick_act(act);
            return;
        }
        if reveal {
            sys::reveal(&p, self.cfg.reveal_tc, &self.cfg.tc_path, &self.cfg.tc_args);
        } else if std::path::Path::new(&p).is_dir() {
            sys::open_dir(&p, self.cfg.reveal_tc, &self.cfg.tc_path, &self.cfg.tc_open_args);
        } else {
            sys::open(&p, "");
        }
    }

    fn launcher_activate_selected(&mut self, activation: Activation) {
        #[cfg(test)]
        if let Some(l) = self.launcher.as_mut() {
            if let Some(probe) = l.activation_probe.as_mut() {
                if let Some(target) = l.results.get(l.sel) { probe.push((target.clone(), activation)); }
                return;
            }
        }
        if activation != Activation::Admin {
            self.launcher_open_selected(activation == Activation::Reveal);
            return;
        }
        let Some(l) = self.launcher.as_ref() else { return };
        if l.run {
            self.launcher_run_selected(true);
            return;
        }
        if l.history_hot.is_some() { return; }
        let Some(target) = l.results.get(l.sel).cloned() else { return };
        let request = if let Some((.., act)) = quick::split(&target) {
            let Some(command) = act.strip_prefix("run:") else {
                self.launcher_notice("此项目不支持以管理员身份运行");
                return;
            };
            LaunchRequest::command(command, true)
        } else {
            LaunchRequest::app(&target, "", true)
        };
        if !request.can_elevate() {
            self.launcher_notice("此项目不支持以管理员身份运行");
            return;
        }
        self.remember_search();
        self.close_launcher();
        launch_request(self.hwnd, &request);
    }

    fn launcher_quick_act(&mut self, act: &str) {
        if let Some(text) = act.strip_prefix("copy:") {
            sys::set_clipboard_text(self.hwnd, text);
        } else if let Some(cmd) = act.strip_prefix("run:") {
            let cmd = cmd.to_string();
            start_cmd(self.hwnd, &cmd, false);
        }
    }

    fn launcher_run_selected(&mut self, admin: bool) {
        let Some(l) = self.launcher.as_ref() else { return };
        let Some(line) = l.results.get(l.sel).cloned() else { return };
        let src = l.run_src.get(l.sel).copied();
        // Pinned apps run the way the Apps tab does: target + arguments, or a `hotkey:` target.
        let app = match src {
            Some(run::Src::App(i)) => l.apps.get(i).cloned(),
            _ => l.apps.iter().find(|a| a.name.eq_ignore_ascii_case(line.trim())).cloned(),
        };
        if let Some(app) = app {
            if crate::hotkey::Hotkey::is_target(&app.target) {
                if admin {
                    self.launcher_notice("快捷键项目不支持以管理员身份运行");
                    return;
                }
                let Some(hotkey) = crate::hotkey::Hotkey::from_target(&app.target) else {
                    self.launcher_notice("快捷键格式无效");
                    return;
                };
                self.close_launcher();
                self.launch_app_hotkey(hotkey);
            } else {
                let request = LaunchRequest::app(&app.target, &app.args, admin);
                if admin && !request.can_elevate() {
                    self.launcher_notice("此项目不支持以管理员身份运行");
                    return;
                }
                self.close_launcher();
                if admin { launch_request(self.hwnd, &request); }
                else { sys::open_app(&app.target, &app.args); }
            }
            // Pinned apps are always listed; keep the run history for typed commands.
            return;
        }
        self.close_launcher();
        if start_cmd(self.hwnd, &line, admin) {
            run::remember(&line);
        }
    }

    fn launcher_notice(&mut self, text: &str) {
        let Some(l) = self.launcher.as_mut() else { return };
        l.notice = Some(text.to_string());
        unsafe {
            SetTimer(Some(l.hwnd), T_NOTICE, 1800, None);
        }
        self.render_launcher();
    }

    fn launcher_copy(&mut self) {
        let Some(l) = self.launcher.as_ref() else { return };
        let file = if l.result_focused && l.history_hot.is_none() {
            l.file_result(l.sel).map(str::to_owned)
        } else {
            None
        };
        if let Some(file) = file {
            if crate::shelf::copy_files(&[file]) {
                self.launcher_notice("已复制文件");
            } else {
                let _ = unsafe { MessageBeep(MB_ICONWARNING) };
            }
        } else {
            let text = String::from_utf16_lossy(&l.input.units);
            if !text.is_empty() && sys::set_clipboard_text(self.hwnd, &text) {
                self.launcher_notice("已复制");
            }
        }
    }

    fn launcher_add_shelf(&mut self) {
        let Some(l) = self.launcher.as_ref() else { return };
        if l.history_hot.is_some() {
            return;
        }
        let Some(path) = l.file_result(l.sel).map(str::to_owned) else { return };
        let before = self.shelf.len();
        let added = self.shelf_add(vec![path]);
        if self.expanded {
            self.render();
        }
        if added {
            self.launcher_notice("已添加到暂存区");
        } else if self.shelf.len() == before {
            self.launcher_notice("已在暂存区中");
        }
    }

    fn show_launcher_history(&mut self, open: bool) {
        if open {
            self.remember_search();
        }
        let Some(l) = self.launcher.as_mut() else { return };
        if l.run {
            return;
        }
        l.history_hot = open.then_some(0);
        l.row_clicks.cancel();
        l.history_delete_press = None;
        l.press_row = None;
        let h = l.target_height();
        l.target_h = h;
        self.start_launcher_anim();
        if open {
            self.clear_launcher_preview();
        }
        self.render_launcher();
        if !open {
            self.sync_launcher_preview(false);
        }
    }

    fn launcher_choose_history(&mut self, row: usize) {
        let Some(l) = self.launcher.as_mut() else { return };
        let Some(query) = l.history.entries().get(row).cloned() else { return };
        l.input = InputText::new(&query);
        l.all = true;
        l.history_hot = None;
        l.history_delete_press = None;
        l.results.clear();
        l.run_src.clear();
        l.top = 0;
        l.sel = 0;
        l.sel_f = 0.0;
        l.history.remember(&query);
        self.launcher_text_changed();
        if let Some(l) = self.launcher.as_mut() {
            l.all = true;
        }
        self.render_launcher();
    }

    fn launcher_delete_history(&mut self, row: usize) {
        let Some(l) = self.launcher.as_mut() else { return };
        l.history.remove(row);
        if let Some(hot) = l.history_hot {
            let previous = hot - usize::from(row < hot);
            l.history_hot = Some(previous.min(l.history.entries().len().saturating_sub(1)));
        }
        let h = l.target_height();
        l.target_h = h;
        self.start_launcher_anim();
        self.render_launcher();
    }

    fn launcher_clear(&mut self) {
        if let Some(l) = self.launcher.as_mut() {
            l.input = InputText::default();
            l.all = false;
        }
        self.launcher_text_changed();
    }

    /// In Run mode with an empty input, Delete drops the selected history entry.
    fn launcher_forget_selected(&mut self) -> bool {
        let Some(l) = self.launcher.as_mut() else { return false };
        if !l.run || !l.input.units.is_empty() {
            return false;
        }
        if !matches!(l.run_src.get(l.sel), Some(run::Src::History)) {
            return false;
        }
        let Some(line) = l.results.get(l.sel).cloned() else { return false };
        l.row_clicks.cancel();
        l.press_row = None;
        l.press_pos = None;
        run::forget(&line);
        let (res, src): (Vec<_>, Vec<_>) = run::suggest_fast("", &run::history(), &l.programs, &l.apps).into_iter().unzip();
        l.results = res;
        l.run_src = src;
        l.sel = l.sel.min(l.results.len().saturating_sub(1));
        l.top = l.top.min(l.sel);
        let visible = l.rows_visible();
        if l.sel >= l.top + visible {
            l.top = l.sel + 1 - visible;
        }
        l.sel_f = l.sel as f32 - l.top as f32;
        let h = l.target_height();
        l.target_h = h;
        self.start_launcher_anim();
        self.render_launcher();
        true
    }

    fn launcher_mouse_move(&mut self, hwnd: HWND, lp: LPARAM) {
        let Some(l) = self.launcher.as_ref() else { return };
        if !l.open {
            return;
        }
        if l.card_drag.is_some() {
            self.launcher_card_drag_move(hwnd);
            return;
        }
        let scale = l.scale;
        let col_w = l.col_w();
        let (x, y) = (crate::lo(lp) as f32 / scale, crate::hi(lp) as f32 / scale);
        unsafe {
            let cursor = if Self::launcher_input_hover(l, x, y) {
                IDC_IBEAM
            } else if Self::launcher_drag_hover(l, x, y) {
                IDC_SIZEALL
            } else {
                IDC_ARROW
            };
            if let Ok(c) = LoadCursorW(None, cursor) {
                SetCursor(Some(c));
            }
        }
        if self
            .launcher
            .as_ref()
            .is_some_and(|l| l.result_scroll_grab.is_some())
        {
            let Some(l) = self.launcher.as_mut() else { return };
            let rows = l.rows_visible();
            let Some((track, thumb, max_top)) =
                result_scrollbar(l.col_w(), INPUT_H + PAD, rows, l.results.len(), l.top)
            else {
                return;
            };
            if let Some(grab) = l.result_scroll_grab {
                let top = result_top_from_y(track, thumb.h, grab, y, max_top);
                if top != l.top {
                    set_result_top(l, top, rows);
                    self.render_launcher();
                }
            }
            return;
        }
        // Dragging a zoomed picture or the preview scrollbar owns the pointer
        // until release, so the card's hover/drag logic must stay out of it.
        if self
            .launcher
            .as_ref()
            .is_some_and(|l| l.preview.as_ref().is_some_and(|p| p.dragging()))
        {
            let Some((pane_w, pane_h)) = self.launcher.as_ref().and_then(|l| l.pane_metrics()) else {
                return;
            };
            let moved = self
                .launcher
                .as_mut()
                .and_then(|l| l.preview.as_mut())
                .is_some_and(|p| p.pointer_move(pane_w, pane_h, x - col_w, y - 0.5));
            if moved {
                self.render_launcher();
            }
            return;
        }
        // Pressing a file result and moving past a small threshold drags it out
        // (CF_HDROP) into Explorer, another app or the desktop.
        let drag_path = {
            let Some(l) = self.launcher.as_mut() else { return };
            match (l.press_row, l.press_pos) {
                (Some(row), Some((px, py))) if (x - px).hypot(y - py) > 6.0 => {
                    l.row_clicks.cancel();
                    let path = draggable_result(l.run, &l.results, row);
                    if path.is_none() {
                        l.press_row = None;
                        l.press_pos = None;
                    }
                    path
                }
                _ => None,
            }
        };
        if let Some(path) = drag_path {
            if let Some(l) = self.launcher.as_mut() {
                l.press_row = None;
                l.press_pos = None;
                l.dragging = true;
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            // Dragging over the notch counts as a normal file drop, so a search
            // result can be dropped onto the notch/panel to add it to the Shelf
            // (or the Apps page for .exe files). The full-screen card leaves
            // the notch strip uncovered, so the card stays visible meanwhile.
            let _ = crate::shelf::drag_out_effect(hwnd, &[path]);
            if let Some(l) = self.launcher.as_mut() {
                l.dragging = false;
            }
            // Like any other app window, the search card stays open after a
            // file is dragged out; only the drop target (Shelf / Apps / other
            // apps) reacts to it.
            if self.launcher.as_ref().is_some_and(|l| l.open) {
                self.render_launcher();
            }
            return;
        }
        let mut changed = false;
        let mut need_track = false;
        {
            let Some(l) = self.launcher.as_mut() else { return };
            if !l.tracking {
                need_track = true;
            }
            let hover = if x <= col_w && (0.0..INPUT_H).contains(&y) { button_at(x, y, l.run, col_w) } else { None };
            if hover != l.hover_btn {
                l.hover_btn = hover;
                l.tip = None;
                unsafe {
                    let _ = KillTimer(Some(l.hwnd), T_TIP);
                    if hover.is_some() {
                        SetTimer(Some(l.hwnd), T_TIP, 450, None);
                    }
                }
                changed = true;
            }
        }
        if need_track {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                if TrackMouseEvent(&mut t).is_ok() {
                    if let Some(l) = self.launcher.as_mut() {
                        l.tracking = true;
                    }
                }
            }
        }
        if changed {
            self.start_launcher_anim();
            self.render_launcher();
        }
    }

    /// The blank strip above the header (and the preview pane's top strip):
    /// pressing here starts a drag immediately without focusing the input.
    fn launcher_drag_strip(l: &Launcher, x: f32, y: f32) -> bool {
        if l.fullscreen || x < 0.0 || !(0.0..DRAG_STRIP).contains(&y) {
            return false;
        }
        let pane_w = if l.preview.is_some() { l.pane_metrics().map_or(0.0, |(w, _)| w) } else { 0.0 };
        x <= l.col_w() + pane_w
    }

    /// Whether a logical client point in the card column (left of the preview
    /// pane) can be grabbed to move the whole search unit. The keyword input,
    /// header buttons and an existing result/history list stay interactive.
    fn launcher_drag_zone(l: &Launcher, x: f32, y: f32) -> bool {
        if l.fullscreen || x < 0.0 || x > l.col_w() || y < 0.0 {
            return false;
        }
        if y < DRAG_STRIP {
            return true;
        }
        if y < INPUT_H {
            return button_at(x, y, l.run, l.col_w()).is_none()
                && !input_area(l.run, l.col_w()).contains(x, y);
        }
        if l.history_hot.is_some() {
            return false;
        }
        if !l.results.is_empty() {
            let top = INPUT_H + PAD;
            let rows = l.rows_visible().min(l.results.len().saturating_sub(l.top));
            let bottom = top + rows as f32 * ROW_H;
            if y >= top && y < bottom {
                return false;
            }
        }
        true
    }

    /// Cursor feedback: top strip, header outside input/buttons, blank body
    /// and the preview pane's top strip can be dragged.
    fn launcher_drag_hover(l: &Launcher, x: f32, y: f32) -> bool {
        Self::launcher_drag_strip(l, x, y) || Self::launcher_drag_zone(l, x, y)
    }

    /// Whether the pointer is over the keyword text box (I-beam cursor).
    fn launcher_input_hover(l: &Launcher, x: f32, y: f32) -> bool {
        !l.fullscreen
            && (0.0..INPUT_H).contains(&y)
            && input_area(l.run, l.col_w()).contains(x, y)
            && button_at(x, y, l.run, l.col_w()).is_none()
    }

    fn launcher_card_drag_start(&mut self, hwnd: HWND) {
        let Some(l) = self.launcher.as_mut() else { return };
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let scale = l.scale;
        let grab = ((pt.x - l.x) as f32 / scale, (pt.y - l.y) as f32 / scale);
        l.card_drag = Some(CardDrag { grab, start: (pt.x, pt.y), moved: false });
        l.row_clicks.cancel();
        l.press_row = None;
        l.press_pos = None;
        l.press_btn = None;
        l.history_delete_press = None;
        l.result_scroll_grab = None;
        l.tip = None;
        l.hover_btn = None;
        unsafe {
            let _ = SetCapture(hwnd);
            let _ = KillTimer(Some(hwnd), T_TIP);
        }
    }

    fn launcher_card_drag_move(&mut self, _hwnd: HWND) {
        let Some(l) = self.launcher.as_ref() else { return };
        let Some(d) = &l.card_drag else { return };
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let (grab, start, was_moved, old_scale) = (d.grab, d.start, d.moved, l.scale);
        let moved = was_moved || (pt.x - start.0).abs() > (3.0 * old_scale) as i32 || (pt.y - start.1).abs() > (3.0 * old_scale) as i32;
        if !moved {
            return;
        }
        let Some(target) = sys::monitor_at_point(pt.x, pt.y) else { return };
        let scale = target.scale;
        let work = target.work_or_rect();
        let on_notch = target.rect == self.mon;
        let full_rect = Self::full_rect(self.cfg.auto_hide, self.cfg.top_bar, work, target.rect, scale, on_notch);
        let Some(l) = self.launcher.as_mut() else { return };
        let changed = l.monitor != target.rect || l.monitor_id != target.id || (l.scale - scale).abs() > 0.01;
        if let Some(d) = l.card_drag.as_mut() {
            d.moved = true;
        }
        if changed {
            l.monitor = target.rect;
            l.monitor_id = target.id.clone();
            l.work = work;
            l.full_rect = full_rect;
            if !l.ensure_gfx(scale) {
                return;
            }
            l.width_px = (W * scale).round() as i32;
            l.target_h = l.target_height();
            l.height = l.target_h;
        }
        let x = pt.x - (grab.0 * scale).round() as i32;
        let y = pt.y - (grab.1 * scale).round() as i32;
        l.x = x;
        l.x_f = x as f32;
        l.x_to = x;
        l.y = y;
        l.free = Some((x, y));
        if changed {
            self.sync_launcher_preview(true);
        }
        self.render_launcher();
    }

    fn launcher_card_drag_end(&mut self) {
        let Some(l) = self.launcher.as_mut() else { return };
        let Some(d) = l.card_drag.take() else { return };
        unsafe {
            let _ = ReleaseCapture();
        }
        if d.moved {
            let pane_w = if l.preview.is_some() { l.pane_metrics().map_or(0.0, |(w, _)| w) } else { 0.0 };
            let total_px = ((l.col_w() + pane_w) * l.scale).round() as i32;
            let work = l.work;
            let max_x = (work.right - total_px).max(work.left);
            let max_y = (work.bottom - l.target_h.round() as i32).max(work.top);
            if let Some((fx, fy)) = l.free {
                let nx = fx.clamp(work.left, max_x);
                let ny = fy.clamp(work.top, max_y);
                l.x = nx;
                l.x_f = nx as f32;
                l.x_to = nx;
                l.y = ny;
                l.free = Some((nx, ny));
            }
        }
        self.render_launcher();
    }

    fn launcher_lbutton_down(&mut self, hwnd: HWND, lp: LPARAM, double: bool) {
        let Some((scale, open)) = self.launcher.as_ref().map(|l| (l.scale, l.open)) else { return };
        if !open {
            return;
        }
        if !double {
            if let Some(l) = self.launcher.as_mut() { l.row_clicks.cancel(); }
        }
        let col_w = self.launcher.as_ref().map_or(W, |l| l.col_w());
        let (x, y) = (crate::lo(lp) as f32 / scale, crate::hi(lp) as f32 / scale);
        if x > col_w {
            // The pane's top strip is always a drag handle; otherwise let the
            // preview own zoomed-picture panning / text scrollbar drags, and
            // fall back to moving the whole unit from blank preview space.
            if self.launcher.as_ref().is_some_and(|l| Self::launcher_drag_strip(l, x, y)) {
                self.launcher_card_drag_start(hwnd);
                return;
            }
            let Some((pane_w, pane_h)) = self.launcher.as_ref().and_then(|l| l.pane_metrics()) else {
                return;
            };
            let started = self
                .launcher
                .as_mut()
                .and_then(|l| l.preview.as_mut())
                .is_some_and(|p| p.pointer_down(pane_w, pane_h, x - col_w, y - 0.5));
            if started {
                // Keep receiving moves when the pointer leaves the pane.
                unsafe {
                    let _ = SetCapture(hwnd);
                }
                self.render_launcher();
            } else if self.launcher.as_ref().is_some_and(|l| !l.fullscreen) {
                self.launcher_card_drag_start(hwnd);
            }
            return;
        }
        if self.launcher.as_ref().is_some_and(|l| Self::launcher_drag_strip(l, x, y)) {
            self.launcher_card_drag_start(hwnd);
            return;
        }
        let Some(l) = self.launcher.as_ref() else { return };
        let btn = if (0.0..INPUT_H).contains(&y) { button_at(x, y, l.run, col_w) } else { None };
        let history_open = l.history_hot.is_some();
        let hist_row = if history_open { history_row_at(l, y) } else { None };
        let row = if !history_open { row_at(l, y) } else { None };
        if row.is_none() || history_open || btn.is_some() || x < 0.0 {
            if let Some(l) = self.launcher.as_mut() { l.row_clicks.cancel(); }
        }
        if self.launcher.as_ref().is_some_and(|l| Self::launcher_input_hover(l, x, y)) && btn.is_none() {
            let (text, cursor, area) = {
                let Some(l) = self.launcher.as_ref() else { return };
                (String::from_utf16_lossy(&l.input.units), l.input.cursor, input_area(l.run, col_w))
            };
            let idx = self
                .launcher
                .as_ref()
                .and_then(|l| l.gfx.as_ref())
                .map(|g| g.text_index_at(&text, area, &g.fonts.input, x, cursor));
            let Some(l) = self.launcher.as_mut() else { return };
            l.history_hot = None;
            l.history_delete_press = None;
            l.press_btn = None;
            l.press_row = None;
            l.press_pos = None;
            if let Some(idx) = idx {
                let len = l.input.units.len();
                l.input.set_cursor(idx.min(len));
            }
            l.all = false;
            l.result_focused = false;
            let h = l.target_height();
            l.target_h = h;
            self.start_launcher_anim();
            self.render_launcher();
            return;
        }
        // Everything outside the keyword box, buttons and existing list rows
        // is a window drag handle (click without moving still does nothing).
        if self.launcher.as_ref().is_some_and(|l| Self::launcher_drag_zone(l, x, y)) {
            self.launcher_card_drag_start(hwnd);
            return;
        }
        let Some(l) = self.launcher.as_mut() else { return };
        if btn.is_some() {
            l.press_btn = btn;
            l.press_row = None;
            l.history_delete_press = None;
            l.tip = None;
            unsafe {
                let _ = KillTimer(Some(l.hwnd), T_TIP);
            }
            return;
        }
        if history_open {
            if let Some(r) = hist_row {
                if history_delete_hit(l, r, x, y) {
                    l.history_delete_press = Some(r);
                    l.press_row = None;
                } else {
                    l.history_delete_press = None;
                    l.press_row = Some(r);
                }
            } else {
                l.history_hot = None;
                l.history_delete_press = None;
                l.press_row = None;
                let h = l.target_height();
                l.target_h = h;
                self.start_launcher_anim();
                self.render_launcher();
            }
            return;
        }
        {
            let rows = l.rows_visible();
            if let Some((track, thumb, max_top)) =
                result_scrollbar(l.col_w(), INPUT_H + PAD, rows, l.results.len(), l.top)
            {
                if x >= track.x - 5.0
                    && x <= track.x + track.w + 5.0
                    && y >= track.y - 2.0
                    && y <= track.y + track.h + 2.0
                {
                    let grab = if y >= thumb.y && y <= thumb.y + thumb.h {
                        y - thumb.y
                    } else {
                        thumb.h / 2.0
                    };
                    l.result_scroll_grab = Some(grab);
                    let top = result_top_from_y(track, thumb.h, grab, y, max_top);
                    set_result_top(l, top, rows);
                    l.press_row = None;
                    l.press_pos = None;
                    l.press_btn = None;
                    l.history_delete_press = None;
                    unsafe {
                        let _ = SetCapture(hwnd);
                    }
                    self.render_launcher();
                    return;
                }
            }
        }
        if let Some(r) = row {
            if x < 0.0 { return; }
            l.sel = r;
            l.result_focused = true;
            l.all = false;
            l.press_row = Some(r);
            l.row_clicks.press(&l.results[r], double);
            l.press_pos = Some((x, y));
            l.press_btn = None;
            // Capture so a drag that leaves the card still starts and ends cleanly.
            unsafe {
                let _ = SetCapture(hwnd);
            }
            self.start_launcher_anim();
            self.render_launcher();
            self.sync_launcher_preview(false);
        }
    }

    fn launcher_lbutton_up(&mut self, _hwnd: HWND, lp: LPARAM) {
        let Some((open, scale)) = self.launcher.as_ref().map(|l| (l.open, l.scale)) else { return };
        if !open {
            return;
        }
        if self.launcher.as_ref().is_some_and(|l| l.card_drag.is_some()) {
            self.launcher_card_drag_end();
            return;
        }
        if self
            .launcher
            .as_ref()
            .is_some_and(|l| l.result_scroll_grab.is_some())
        {
            if let Some(l) = self.launcher.as_mut() {
                l.result_scroll_grab = None;
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            self.render_launcher();
            return;
        }
        if self
            .launcher
            .as_ref()
            .is_some_and(|l| l.preview.as_ref().is_some_and(|p| p.dragging()))
        {
            if let Some(p) = self.launcher.as_mut().and_then(|l| l.preview.as_mut()) {
                p.pointer_up();
            }
            unsafe {
                let _ = ReleaseCapture();
            }
            self.render_launcher();
            return;
        }
        let (x, y) = (crate::lo(lp) as f32 / scale, crate::hi(lp) as f32 / scale);
        let Some(l) = self.launcher.as_ref() else { return };
        let press_btn = l.press_btn;
        let press_row = l.press_row;
        let del_press = l.history_delete_press;
        let history_open = l.history_hot.is_some();
        let run = l.run;
        let col_w = self.launcher.as_ref().map_or(W, |l| l.col_w());
        if x < 0.0 || x > col_w {
            if let Some(l) = self.launcher.as_mut() {
                l.row_clicks.cancel();
                l.press_btn = None;
                l.press_row = None;
                l.press_pos = None;
                l.history_delete_press = None;
            }
            return;
        }
        if let Some(b) = press_btn {
            if let Some(l) = self.launcher.as_mut() {
                l.press_btn = None;
            }
            if button_at(x, y, run, col_w) == Some(b) {
                match b {
                    Button::Preview => self.toggle_launcher_preview(),
                    Button::Fullscreen => self.toggle_launcher_fullscreen(),
                    Button::History => {
                        if run {
                            self.launcher_set_mode(false);
                        } else {
                            let open = !self.launcher.as_ref().is_some_and(|l| l.history_hot.is_some());
                            self.show_launcher_history(open);
                        }
                    }
                    Button::Clear => self.launcher_clear(),
                }
            }
            return;
        }
        if let Some(row) = del_press {
            if let Some(l) = self.launcher.as_mut() {
                l.history_delete_press = None;
            }
            let hit = self.launcher.as_ref().is_some_and(|l| history_delete_hit(l, row, x, y));
            if hit {
                self.launcher_delete_history(row);
            }
            return;
        }
        let Some(row) = press_row else { return };
        if let Some(l) = self.launcher.as_mut() {
            l.press_row = None;
            l.press_pos = None;
        }
        if history_open {
            let same = self.launcher.as_ref().is_some_and(|l| history_row_at(l, y) == Some(row));
            if same {
                self.launcher_choose_history(row);
            } else {
                self.show_launcher_history(false);
            }
            return;
        }
        let same = self.launcher.as_ref().is_some_and(|l| row_at(l, y) == Some(row));
        let mut activate = false;
        if same {
            if let Some(l) = self.launcher.as_mut() {
                l.sel = row;
                if let Some(target) = l.results.get(row) { activate = l.row_clicks.release(target); }
            }
        } else if let Some(l) = self.launcher.as_mut() {
            l.row_clicks.cancel();
        }
        if activate {
            let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
            let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
            self.launcher_activate_selected(Activation::pointer(ctrl, shift));
        }
    }

    fn launcher_wheel(&mut self, hwnd: HWND, wp: WPARAM, lp: LPARAM) {
        if let Some(l) = self.launcher.as_mut() {
            l.row_clicks.cancel();
            l.press_row = None;
            l.press_pos = None;
        }
        let up = ((wp.0 >> 16) & 0xffff) as u16 as i16 > 0;
        let mut pt = POINT { x: crate::lo(lp), y: crate::hi(lp) };
        unsafe {
            let _ = ScreenToClient(hwnd, &mut pt);
        }
        let scale = self.launcher.as_ref().map_or(1.0, |l| l.scale);
        let col_w = self.launcher.as_ref().map_or(W, |l| l.col_w());
        if pt.x as f32 / scale > col_w {
            let Some((pane_w, pane_h)) = self.launcher.as_ref().and_then(|l| l.pane_metrics()) else {
                return;
            };
            let lx = pt.x as f32 / scale - col_w;
            let ly = pt.y as f32 / scale - 0.5;
            let (moved, pending) = match self.launcher.as_mut().and_then(|l| l.preview.as_mut()) {
                Some(p) => {
                    let moved = p.wheel(pane_w, pane_h, lx, ly, up);
                    (moved, p.pending())
                }
                None => (false, false),
            };
            if pending {
                if let Some(l) = self.launcher.as_ref() {
                    unsafe {
                        SetTimer(Some(l.hwnd), T_PDF, 15, None);
                    }
                }
            }
            if moved {
                self.render_launcher();
            }
            return;
        }
        let history_open = self.launcher.as_ref().is_some_and(|l| l.history_hot.is_some());
        if !history_open {
            let Some(l) = self.launcher.as_mut() else { return };
            let delta = ((wp.0 >> 16) as u16 as i16).unsigned_abs() as usize;
            if delta == 0 { return; }
            let rows = l.rows_visible();
            let step = delta.div_ceil(120) * 3;
            let top = if up { l.top.saturating_sub(step) } else { l.top.saturating_add(step) };
            set_result_top(l, top, rows);
            self.render_launcher();
        }
    }

    fn launcher_row_menu(&mut self, hwnd: HWND, at: POINT) -> usize {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return 0 };
            let _ = AppendMenuW(menu, MF_STRING, 1, w!("打开"));
            let _ = AppendMenuW(menu, MF_STRING, 2, w!("在文件夹中显示"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, 3, w!("添加到暂存区"));
            let _ = AppendMenuW(menu, MF_STRING, 4, w!("复制文件"));
            if let Some(l) = self.launcher.as_mut() {
                l.menu_open = true;
            }
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                at.x,
                at.y,
                None,
                hwnd,
                None,
            );
            if let Some(l) = self.launcher.as_mut() {
                l.menu_open = false;
            }
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            cmd.0 as usize
        }
    }

    fn launcher_paste_menu(&mut self, hwnd: HWND) {
        let Some(l) = self.launcher.as_ref() else { return };
        let area = input_area(l.run, l.col_w());
        let at = POINT {
            x: l.x + (area.x * l.scale) as i32,
            y: l.y + l.slide.round() as i32 + (INPUT_H * l.scale) as i32,
        };
        let paste = text_input::show_paste_menu(hwnd, at);
        if paste {
            self.paste_editor(hwnd);
        }
        if unsafe { GetForegroundWindow() } != hwnd {
            self.close_launcher();
        }
    }

    fn launcher_rbutton(&mut self, hwnd: HWND, lp: LPARAM) {
        if let Some(l) = self.launcher.as_mut() { l.row_clicks.cancel(); }
        let Some(l) = self.launcher.as_ref() else { return };
        if !l.open {
            return;
        }
        let scale = l.scale;
        let col_w = l.col_w();
        let (x, y) = (crate::lo(lp) as f32 / scale, crate::hi(lp) as f32 / scale);
        if x > col_w {
            return;
        }
        let mut screen = POINT { x: crate::lo(lp), y: crate::hi(lp) };
        unsafe {
            let _ = ClientToScreen(hwnd, &mut screen);
        }
        if (0.0..INPUT_H).contains(&y) && button_at(x, y, l.run, col_w).is_none() {
            let paste = text_input::show_paste_menu(hwnd, screen);
            if paste {
                self.paste_editor(hwnd);
            }
            if unsafe { GetForegroundWindow() } != hwnd {
                self.close_launcher();
            }
            return;
        }
        if self.launcher.as_ref().is_some_and(|l| l.history_hot.is_some()) {
            self.show_launcher_history(false);
            return;
        }
        let Some(row) = self.launcher.as_ref().and_then(|l| row_at(l, y)) else { return };
        let file = self
            .launcher
            .as_ref()
            .and_then(|l| l.file_result(row).map(str::to_owned));
        if let Some(l) = self.launcher.as_mut() {
            l.sel = row;
            l.result_focused = true;
            l.all = false;
        }
        self.start_launcher_anim();
        self.render_launcher();
        self.sync_launcher_preview(false);
        let Some(file) = file else { return };
        match self.launcher_row_menu(hwnd, screen) {
            1 => self.launcher_open_selected(false),
            2 => self.launcher_open_selected(true),
            3 => self.launcher_add_shelf(),
            4 => {
                if crate::shelf::copy_files(&[file]) {
                    self.launcher_notice("已复制文件");
                } else {
                    let _ = unsafe { MessageBeep(MB_ICONWARNING) };
                }
            }
            _ => {}
        }
    }

    pub(crate) fn render_launcher(&mut self) {
        self.ensure_run_suggestions();
        self.ensure_icons();
        let accent = self.theme_color();
        let selected = crate::ui::selection(accent);
        let preview_on = self.cfg.search_preview;
        let Some(l) = self.launcher.as_mut() else { return };
        if l.gfx.is_none() {
            return;
        }
        let scale = l.scale;
        let hwnd = l.hwnd;
        let run = l.run;
        let run_del = run
            && l.input.units.is_empty()
            && matches!(l.run_src.get(l.sel), Some(run::Src::History));
        let input = l.input.clone();
        let all = l.all;
        let results_len = l.results.len();
        let sel_f = l.sel_f;
        let selected_visible = l.sel >= l.top && l.sel < l.top + l.rows_visible();
        let history_open = l.history_hot.is_some();
        let history: Option<(Vec<String>, usize)> = l.history_hot.map(|hot| (l.history.entries().to_vec(), hot));
        let notice = l.notice.clone();
        let hover_btn = l.hover_btn;
        let tip = l.tip;
        let result_top = l.top;
        let result_dragging = l.result_scroll_grab.is_some();
        let alpha = l.alpha;
        let slide = l.slide.round() as i32;
        let height = l.height.max(1.0);
        let fixed_height = l.fixed_height;
        let fullscreen = l.fullscreen;
        let col_w = l.col_w();
        let rows_visible = l.rows_visible();
        let radius = if fullscreen { 0.0 } else { RADIUS };
        let y = l.y;
        let h_logical = if fullscreen {
            height / scale
        } else {
            (height / scale).min(MAX_H)
        };
        let tip_active = tip.is_some_and(|b| hover_btn == Some(b) && !(run && b == Button::Preview));
        // Tooltips normally sit under the header buttons. On a short card (empty
        // query) they hang below the card instead; the layered window temporarily
        // grows by a transparent strip so the tip is not clipped.
        let tip_below = 16.0 + HEADER_BTN + 6.0;
        let tip_y = if tip_below + TIP_H <= h_logical - 4.0 {
            tip_below
        } else {
            h_logical + 4.0
        };
        let tip_extra = if tip_active {
            ((tip_y + TIP_H + 4.0 - h_logical).max(0.0) * scale).ceil() as i32
        } else {
            0
        };
        let ph_card = height.round() as i32;
        let (pane_rect, pw, ph) = if preview_on {
            match l.pane_metrics() {
                Some((pane_w, _)) => {
                    let rect = Rect::new(col_w, 0.5, pane_w, (h_logical - 1.0).max(1.0));
                    let pw_total = ((col_w + pane_w) * scale).round() as i32;
                    (Some(rect), pw_total, ph_card + tip_extra)
                }
                None => (None, l.width_px, ph_card + tip_extra),
            }
        } else {
            (None, l.width_px, ph_card + tip_extra)
        };
        let total_w = pane_rect.map_or(col_w, |r| r.x + r.w);
        let total_px = (total_w * scale).round() as i32;
        let target_x = if fullscreen {
            l.full_rect.left
        } else if let Some((fx, _)) = l.free {
            let max = (l.work.right - total_px).max(l.work.left);
            fx.clamp(l.work.left, max)
        } else if l.work.right > l.work.left {
            l.work.left + (l.work.right - l.work.left - total_px) / 2
        } else {
            l.x_to
        };
        if target_x != l.x_to {
            l.x_to = target_x;
            if l.last.is_none() {
                l.last = Some(Instant::now());
            }
            unsafe {
                SetTimer(Some(hwnd), T_ANIM, 15, None);
            }
        }
        l.x = l.x_f.round() as i32;
        let x = l.x;
        let rows: Vec<RowDraw> = l
            .results
            .iter()
            .enumerate()
            .skip(l.top)
            .take(rows_visible)
            .map(|(i, p)| {
                let (a, b) = if run { run_labels(p, l.run_src.get(i).copied(), &l.apps) } else { labels(p) };
                let glyph = quick::split(p).and_then(|q| q.2.chars().next());
                let loaded = l.icons.get(p);
                let icon = if glyph.is_some() { None } else { loaded.and_then(|o| o.clone()) };
                let app = match (run, l.run_src.get(i)) {
                    (true, Some(run::Src::App(j))) => l.apps.get(*j),
                    _ => None,
                };
                let fallback = if glyph.is_some() || icon.is_some() {
                    RowFallback::Generic
                } else if let Some(app) = app {
                    if loaded.is_none() {
                        RowFallback::Blank
                    } else if crate::hotkey::Hotkey::is_target(&app.target) {
                        RowFallback::Hotkey
                    } else {
                        let ch = app.name.chars().next().and_then(|c| c.to_uppercase().next()).unwrap_or('?');
                        RowFallback::Badge(ch, crate::gfx::name_color(&app.name))
                    }
                } else {
                    RowFallback::Generic
                };
                let details = (!run && l.file_result(i).is_some()).then(|| l.file_details.get(p).cloned().unwrap_or_else(crate::icon_work::Details::unavailable));
                RowDraw { name: a, sub: b, glyph, icon, fallback, details }
            })
            .collect();
        let caret = {
            let g = l.gfx.as_ref().unwrap();
            let card = Rect::new(0.5, 0.5, total_w - 1.0, h_logical - 1.0);
            if g.begin(pw, ph).is_err() {
                return;
            }
            g.fill_rrect(card, radius, BG);
            let preview = l.preview.as_mut();
            g.clipped_rrect(card, radius, || {
                let mid = INPUT_H / 2.0;
                let field = Rect::new(PAD, PAD, col_w - 2. * PAD, INPUT_H - 2. * PAD);
                g.fill_rrect(field, 14., PANEL_SURFACE);
                let glyph = if run { '\u{E756}' } else { '\u{E721}' };
                g.icon(glyph, Rect::new(22.0, mid - 14.0, 30.0, 28.0), &g.fonts.icon18, accent);
                let area = input_area(run, col_w);
                let shown = String::from_utf16_lossy(&input.units);
                if shown.is_empty() {
                    let hint = if run { RUN_HINT } else { SEARCH_HINT };
                    g.text(hint, area, &g.fonts.body, T3, Align::Left);
                } else if all {
                    let w = g.text_width(&shown, &g.fonts.input).min(area.w);
                    g.fill_rrect(Rect::new(area.x, mid - 11.0, w, 22.0), 5.0, accent.fade(0.30));
                }
                g.edit_text_at(&shown, "", area, &g.fonts.input, T1, Some(input.cursor.min(input.units.len())));
                for b in [Button::Clear, Button::History, Button::Preview, Button::Fullscreen] {
                    if matches!(b, Button::Preview) && run {
                        continue;
                    }
                    let r = button_rect(b, run, col_w);
                    let active = match b {
                        Button::History => history_open,
                        Button::Preview => preview_on,
                        Button::Fullscreen => fullscreen,
                        Button::Clear => false,
                    };
                    let bg = if active {
                        selected
                    } else if hover_btn == Some(b) {
                        BTN_HOT
                    } else {
                        BTN
                    };
                    g.fill_rrect(r, 9.0, bg);
                    let glyph = match b {
                        Button::Clear => '\u{E711}',
                        Button::History => {
                            if run {
                                '\u{E721}'
                            } else {
                                '\u{E81C}'
                            }
                        }
                        Button::Preview => '\u{E7B3}',
                        Button::Fullscreen => {
                            if fullscreen {
                                '\u{E73F}'
                            } else {
                                '\u{E740}'
                            }
                        }
                    };
                    let ink = match b {
                        _ if active => accent,
                        Button::Clear if shown.is_empty() => T3,
                        _ => T1,
                    };
                    g.icon(glyph, r, &g.fonts.icon18, ink);
                }
                let rows_top = INPUT_H + PAD;
                if let Some((entries, hot)) = &history {
                    if entries.is_empty() {
                        g.text("暂无搜索历史", history_row_rect(0, col_w), &g.fonts.small, T2, Align::Center);
                    }
                    for (i, entry) in entries.iter().enumerate() {
                        let r = history_row_rect(i, col_w);
                        if i == *hot {
                            g.fill_rrect(r, 8.0, selected);
                        }
                        let del = history_delete_rect(r);
                        g.fill_rrect(del, 6.0, if i == *hot { BTN_HOT } else { BTN });
                        g.icon(
                            '\u{E711}',
                            del,
                            &g.fonts.icon14,
                            if i == *hot { T1 } else { T3 },
                        );
                        g.icon('\u{E81C}', Rect::new(r.x + 9., r.y, 18., r.h), &g.fonts.icon14, if i == *hot { accent } else { T3 });
                        let label = Rect::new(r.x + 35., r.y, r.w - 75., r.h);
                        g.text(entry, label, &g.fonts.tab, T1, Align::Left);
                    }
                } else {
                    let nrows = results_len.min(rows_visible);
                    for i in 0..nrows {
                        let row_y = rows_top + i as f32 * ROW_H;
                        g.fill_rrect(Rect::new(PAD, row_y + 2., col_w - 2. * PAD, ROW_H - 4.), 10., PANEL_ROW);
                    }
                    if nrows > 0 && selected_visible {
                        let sel_y = rows_top + sel_f * ROW_H;
                        g.fill_rrect(Rect::new(PAD, sel_y + 2.0, col_w - 2.0 * PAD, ROW_H - 4.0), 10.0, selected);
                        g.fill_rrect(Rect::new(PAD + 4.0, sel_y + ROW_H / 2.0 - 10.0, 3.0, 20.0), 1.5, accent);
                    }
                    if nrows == 0 {
                        if !shown.is_empty() {
                            g.text("无结果", Rect::new(0.0, rows_top, col_w, ROW_H), &g.fonts.small, T2, Align::Center);
                        }
                    } else {
                        for (i, row) in rows.iter().enumerate() {
                            let y0 = rows_top + i as f32 * ROW_H;
                            let icon_rect = Rect::new(PAD + 16.0, y0 + (ROW_H - 28.0) / 2.0, 28.0, 28.0);
                            if let Some(ch) = row.glyph {
                                g.icon(ch, icon_rect, &g.fonts.icon18, accent);
                            } else if let Some(bmp) = &row.icon {
                                g.draw_bitmap(bmp, icon_rect, 4.0, 1.0);
                            } else {
                                match row.fallback {
                                    RowFallback::Generic => g.icon('\u{E7C3}', icon_rect, &g.fonts.icon18, T3),
                                    RowFallback::Blank => {}
                                    RowFallback::Hotkey => {
                                        g.fill_circle(icon_rect.cx(), icon_rect.cy(), 14.0, accent.fade(0.20));
                                        g.icon('\u{E765}', icon_rect, &g.fonts.icon18, accent);
                                    }
                                    RowFallback::Badge(ch, color) => {
                                        g.fill_circle(icon_rect.cx(), icon_rect.cy(), 14.0, color);
                                        let s = ch.to_string();
                                        g.text(&s, icon_rect, &g.fonts.small, Color(0.0, 0.0, 0.0, 0.75), Align::Center);
                                    }
                                }
                            }
                            let left = PAD + 16.0 + 28.0 + 14.0;
                            let width = col_w - left - (PAD + 14.0);
                            let name_w = if row.details.is_some() { (width - 198.).max(1.) } else { width };
                            g.text(&row.name, Rect::new(left, y0 + 7.0, name_w, 22.0), &g.fonts.body, T1, Align::Left);
                            if let Some(details) = &row.details {
                                g.text(&details.modified, Rect::new(left + name_w + 10., y0 + 7., 112., 22.), &g.fonts.media_meta, T2, Align::Right);
                                g.text(&details.size, Rect::new(left + width - 66., y0 + 7., 66., 22.), &g.fonts.media_meta, T2, Align::Right);
                            }
                            g.text(&row.sub, Rect::new(left, y0 + 29.0, width, 18.0), &g.fonts.small, T2, Align::Left);
                        }
                        if let Some((track, thumb, _)) = result_scrollbar(
                            col_w,
                            rows_top,
                            rows_visible,
                            results_len,
                            result_top,
                        ) {
                            g.fill_rrect(track, 2.0, Color::white(0.06));
                            g.fill_rrect(
                                thumb,
                                2.0,
                                accent.fade(if result_dragging { 1.0 } else { 0.7 }),
                            );
                        }
                        let foot_y = if fixed_height || fullscreen {
                            h_logical - FOOT_H
                        } else {
                            rows_top + nrows as f32 * ROW_H
                        };
                        let (hint, color) = if let Some(n) = &notice {
                            (n.clone(), accent)
                        } else if !selected_visible {
                            ("选中项在可见范围外 · ↑↓ 移动选择 · 单击重新选择".into(), T3)
                        } else if run {
                            let more = if results_len > nrows {
                                format!("   •   共 {results_len} 项")
                            } else {
                                String::new()
                            };
                            let del = if run_del { "     Del 删除记录" } else { "" };
                            (
                                format!("单击选择 · 双击/↵ 运行 · Ctrl+Shift 提权 · Tab 补全{del}{more}"),
                                T3,
                            )
                        } else {
                            let more = if results_len > nrows {
                                format!("   •   共 {results_len} 项")
                            } else {
                                String::new()
                            };
                            (
                                format!("单击选择 · 双击/↵ 打开 · Ctrl+↵ 定位 · Ctrl+Shift 提权{more}"),
                                T3,
                            )
                        };
                        let foot = Rect::new(PAD + 16.0, foot_y + 2.0, col_w - PAD - 14.0 - (PAD + 16.0), FOOT_H - 4.0);
                        g.text(&hint, foot, &g.fonts.small, color, Align::Left);
                    }
                }
                if let Some(rect) = pane_rect {
                    g.fill_rrect(Rect::new(rect.x - 0.5, 10.0, 1.0, (rect.h - 20.0).max(1.0)), 0.0, BORDER);
                    if let Some(p) = preview {
                        p.paint(g, rect, scale, accent);
                    } else {
                        let hint = if run { "运行模式不支持预览" } else { "选择文件以预览" };
                        g.text(hint, rect, &g.fonts.small, T3, Align::Center);
                    }
                }
            });
            g.stroke_rrect(card, radius, BORDER, 1.0);
            if let Some(b) = tip.filter(|_| tip_active) {
                let label = match b {
                    Button::Clear => "清空输入框",
                    Button::History if run => "返回搜索模式",
                    Button::History if history_open => "收起搜索历史 (F4)",
                    Button::History => "搜索历史 (F4)",
                    Button::Preview if preview_on => "关闭预览面板",
                    Button::Preview => "开启预览面板",
                    Button::Fullscreen if fullscreen => "退出全屏",
                    Button::Fullscreen => "全屏显示",
                };
                let r = button_rect(b, run, col_w);
                let tw = (g.text_width(label, &g.fonts.tiny) + 18.0).min(240.0);
                let tx = (r.cx() - tw / 2.0).clamp(PAD, col_w - PAD - tw);
                let tip_rect = Rect::new(tx, tip_y, tw, TIP_H);
                g.fill_rrect(tip_rect, 6.0, TIP_BG);
                g.stroke_rrect(tip_rect, 6.0, BORDER, 1.0);
                g.text(
                    label,
                    Rect::new(tip_rect.x + 8.0, tip_rect.y, tip_rect.w - 16.0, tip_rect.h),
                    &g.fonts.tiny,
                    T1,
                    Align::Center,
                );
            }
            let caret = g.caret_rect();
            let _ = g.end();
            g.set_alpha(hwnd, alpha);
            let _ = g.present(hwnd, x, y + slide, pw, ph);
            caret
        };
        #[cfg(feature = "psd-preview")]
        if l.preview.as_ref().is_some_and(|p|p.psd_pending()) {
            unsafe {SetTimer(Some(hwnd),T_PDF,15,None);}
        }
        self.ime.sync(hwnd, caret, scale);
    }

    pub fn launcher_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let (open, _) = match self.launcher.as_ref().filter(|l| l.hwnd == hwnd) {
            Some(l) => (l.open, l.run),
            None => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        };
        match msg {
            WM_TIMER => {
                match wp.0 {
                    T_DEBOUNCE => {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), T_DEBOUNCE);
                        }
                        self.refresh_launcher();
                    }
                    T_ANIM => self.step_launcher(),
                    T_NOTICE => {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), T_NOTICE);
                        }
                        if let Some(l) = self.launcher.as_mut() {
                            l.notice = None;
                        }
                        self.render_launcher();
                    }
                    T_PREVIEW => {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), T_PREVIEW);
                        }
                        self.load_launcher_preview();
                    }
                    T_TIP => {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), T_TIP);
                        }
                        if let Some(l) = self.launcher.as_mut() {
                            if l.hover_btn.is_some() {
                                l.tip = l.hover_btn;
                            }
                        }
                        self.render_launcher();
                    }
                    T_PDF => {
                        let still = {
                            let Some(l) = self.launcher.as_mut() else { return LRESULT(0) };
                            match (l.gfx.as_ref(), l.preview.as_mut()) {
                                (Some(g), Some(p)) => p.poll(g),
                                _ => false,
                            }
                        };
                        if !still {
                            unsafe {
                                let _ = KillTimer(Some(hwnd), T_PDF);
                            }
                        }
                        self.render_launcher();
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CHAR => {
                if open {
                    self.launcher_char(wp.0 as u16);
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if open {
                    self.launcher_key(wp.0 as u16, lp.0 & (1 << 30) != 0);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if open {
                    self.launcher_mouse_move(hwnd, lp);
                }
                LRESULT(0)
            }
            m if m == WM_MOUSELEAVE => {
                if let Some(l) = self.launcher.as_mut() {
                    l.tracking = false;
                    l.hover_btn = None;
                    l.tip = None;
                    unsafe {
                        let _ = KillTimer(Some(l.hwnd), T_TIP);
                    }
                }
                if open {
                    self.render_launcher();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                if open {
                    self.launcher_lbutton_down(hwnd, lp, msg == WM_LBUTTONDBLCLK);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if open {
                    self.launcher_lbutton_up(hwnd, lp);
                }
                unsafe { let _ = ReleaseCapture(); }
                LRESULT(0)
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                if let Some(l) = self.launcher.as_mut() {
                    l.row_clicks.capture_lost();
                    l.press_row = None;
                    l.press_pos = None;
                    l.press_btn = None;
                    l.history_delete_press = None;
                    l.result_scroll_grab = None;
                    l.card_drag = None;
                    if let Some(preview) = l.preview.as_mut() { preview.pointer_up(); }
                }
                if msg == WM_CANCELMODE { unsafe { let _ = ReleaseCapture(); } }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                if open {
                    self.launcher_wheel(hwnd, wp, lp);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if open {
                    self.launcher_rbutton(hwnd, lp);
                }
                LRESULT(0)
            }
            WM_CONTEXTMENU => {
                if open && lp.0 == -1 {
                    self.launcher_paste_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                let (menu, dragging) = self
                    .launcher
                    .as_ref()
                    .map_or((false, false), |l| (l.menu_open, l.dragging));
                if open && !text_input::menu_open() && !menu && !dragging {
                    self.close_launcher();
                }
                LRESULT(0)
            }
            WM_NULL => {
                // Posted right after a popup menu closes: a kill-focus that
                // arrived while the menu was open was ignored, so check again.
                let (menu, dragging) = self
                    .launcher
                    .as_ref()
                    .map_or((false, false), |l| (l.menu_open, l.dragging));
                if open && !text_input::menu_open() && !menu && !dragging && unsafe { GetForegroundWindow() } != hwnd {
                    self.close_launcher();
                }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
            m if m == WM_RESULTS => {
                self.on_launcher_results();
                LRESULT(0)
            }
            m if m == WM_RUN => { self.on_run_suggestions(); LRESULT(0) }
            m if m == WM_PREVIEW_DATA => { self.on_launcher_preview_data(); LRESULT(0) }
            m if m == WM_ICONS => {
                self.on_launcher_icons();
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn launcher_cards_at_each_scale() {
        use crate::app::panel_layout_tests::{check_pixel, theme_playback};
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.cfg.search_preview = false;
        for scale in [1., 1.25, 1.5, 2.] {
            for run in [false, true] {
                let mut l = Launcher::new(HWND::default());
                l.scale = scale;
                l.run = run;
                l.input = InputText::new(if run { "not" } else { "设计" });
                l.run_query = Some("not".into());
                l.results = if run {
                    l.run_src = vec![run::Src::Typed, run::Src::Program, run::Src::History];
                    vec!["not".into(), "notepad.exe".into(), "notepad.exe README.txt".into()]
                } else {
                    vec![r"D:\设计\项目说明.pdf".into(), r"D:\设计\画册\封面设计.psd".into(),
                        r"D:\设计\交付\这一行有很长的文件名用于检查截断后仍能完整显示修改时间和文件大小.ai".into()]
                };
                for path in &l.results {
                    l.icons.insert(path.clone(), None);
                    l.file_details.insert(path.clone(), crate::icon_work::Details {
                        modified: "2026-12-18 16:08".into(), size: "123.45 MB".into(),
                    });
                }
                l.sel = 1;
                l.sel_f = 1.;
                l.width_px = (W * scale).round() as i32;
                l.height = l.target_height().round();
                let (w, h) = (l.width_px, l.height as i32);
                l.gfx = Some(Gfx::new(w, h, scale).unwrap());
                app.launcher = Some(l);
                app.render_launcher();
                app.launcher.as_mut().unwrap().open = true;
                let cursor = app.launcher.as_ref().unwrap().input.cursor;
                for (cover, playing) in [(Some([40, 200, 130]), true), (None, false), (Some([225, 135, 80]), true)] {
                    theme_playback(&mut app, cover, playing);
                    let l = app.launcher.as_ref().unwrap();
                    assert_eq!(l.input.cursor, cursor);
                    assert_eq!(l.sel, 1);
                    let accent = app.theme_color();
                    assert_eq!(accent == crate::app::DEFAULT_ACCENT, !playing);
                    let g = l.gfx.as_ref().unwrap();
                    let y = INPUT_H + PAD + ROW_H * 1.5;
                    check_pixel(g, scale, PAD + 5.5, y, accent);
                    check_pixel(g, scale, PAD + 10., y, crate::ui::selection(accent));
                }
                app.launcher.as_mut().unwrap().open = false;
                let l = app.launcher.as_ref().unwrap();
                let g = l.gfx.as_ref().unwrap();
                assert_eq!(l.sel, 1);
                assert!(g.text_width("2026-12-18 16:08", &g.fonts.media_meta) <= 112.);
                assert!(g.text_width("123.45 MB", &g.fonts.media_meta) <= 66.);
                crate::app::panel_layout_tests::snapshot_gfx(g, if run { "run" } else { "search" }, scale, w as u32, h as u32);
                let l = app.launcher.as_mut().unwrap();
                l.input = InputText::new(&r"D:\项目文件\设计稿\最终交付\".repeat(8));
                app.render_launcher();
                let l = app.launcher.as_mut().unwrap();
                let caret = l.gfx.as_ref().unwrap().caret_rect().unwrap();
                let area = input_area(run, W);
                assert!(caret.x >= area.x && caret.x + caret.w <= area.x + area.w);
                if !run {
                    l.history = SearchHistory::from_file(None);
                    l.history.insert("项目说明");
                    l.history.insert("封面设计");
                    l.history_hot = Some(0);
                    l.height = l.target_height().round();
                    app.render_launcher();
                    let l = app.launcher.as_ref().unwrap();
                    crate::app::panel_layout_tests::snapshot_gfx(l.gfx.as_ref().unwrap(), "history", scale, w as u32, l.height as u32);
                }
            }
        }
    }

    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; reads temporary file metadata only"]
    fn file_result_details_load_in_background_and_preserve_selection() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let root = PathBuf::from(profile);
        let file = root.join("example.txt"); let folder = root.join("folder");
        std::fs::write(&file, vec![b'x'; 4096]).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let paths: Vec<_> = [file, folder, root.join("missing.txt")].iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let mut launcher = Launcher::new(HWND::default());
        launcher.open = true;
        launcher.input = InputText::new("example");
        launcher.results = paths.clone(); launcher.sel = 1; launcher.result_focused = true;
        launcher.width_px = 580; launcher.height = 400.; launcher.target_h = 400.;
        launcher.gfx = Some(Gfx::new(1100, 600, 1.).unwrap());
        app.launcher = Some(launcher);
        app.ensure_icons();
        assert!(app.launcher.as_ref().unwrap().file_details.is_empty());
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while app.launcher.as_ref().unwrap().icon_worker.as_ref().unwrap().pending() {
            app.on_launcher_icons();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let launcher = app.launcher.as_ref().unwrap();
        let details = &launcher.file_details[&paths[0]];
        assert_eq!(details.size, "4.0 KB");
        assert_eq!(details.modified.len(), 16);
        assert!(details.modified.starts_with('2'));
        assert_eq!(launcher.file_details[&paths[1]].size, "文件夹");
        assert_eq!(launcher.file_details[&paths[2]], crate::icon_work::Details::unavailable());
        assert_eq!((launcher.sel, launcher.top), (1, 0));
        assert_eq!(String::from_utf16_lossy(&launcher.input.units), "example");
        let gfx = launcher.gfx.as_ref().unwrap();
        assert!(gfx.text_width(&details.modified, &gfx.fonts.tiny) <= 112.);
        assert!(gfx.text_width(&details.size, &gfx.fonts.tiny) <= 66.);
    }
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; completion reads only temporary folders"]
    fn async_run_completion_applies_only_latest_query() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let root = PathBuf::from(profile);
        std::fs::create_dir_all(root.join("one")).unwrap();
        std::fs::create_dir_all(root.join("two")).unwrap();
        std::env::set_var("PATH", &root);
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let mut launcher = Launcher::new(HWND::default());
        launcher.open = true; launcher.run = true;
        launcher.input = InputText::new(&format!("{}\\o", root.display()));
        app.launcher = Some(launcher);
        app.ensure_run_suggestions();
        let query = format!("{}\\t", root.display());
        app.launcher.as_mut().unwrap().input = InputText::new(&query);
        app.ensure_run_suggestions();
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while app.launcher.as_ref().unwrap().run_worker.as_ref().unwrap().pending() {
            app.on_run_suggestions();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let launcher = app.launcher.as_ref().unwrap();
        assert_eq!(String::from_utf16_lossy(&launcher.input.units), query);
        assert!(launcher.results.iter().any(|p| p.ends_with("\\two\\")));
        assert!(!launcher.results.iter().any(|p| p.ends_with("\\one\\")));
        let icon = root.join("custom.png");
        std::fs::copy("assets/icon256.png", &icon).unwrap();
        let launcher = app.launcher.as_mut().unwrap();
        launcher.apps = vec![store::AppEntry { name: "固定程序".into(), target: "hotkey:Ctrl+K".into(), args: String::new(), icon: icon.to_string_lossy().into_owned(), tags: Vec::new() }];
        launcher.results = vec!["固定程序".into()];
        launcher.run_src = vec![run::Src::App(0)];
        launcher.gfx = Some(Gfx::new(580, 500, 1.).unwrap());
        launcher.icons.clear(); launcher.icon_pending.clear();
        app.ensure_icons();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while app.launcher.as_ref().unwrap().icon_worker.as_ref().unwrap().pending() {
            app.on_launcher_icons();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.launcher.as_ref().unwrap().icons["固定程序"].is_some());
        drop(app);
    }

    #[test]
    fn administrator_launch_preserves_pinned_paths_arguments_and_working_directory() {
        let target = r"C:\Program Files\Example Player\player.exe";
        let args = r#"--profile "D:\音乐 资料\profile" --safe"#;
        let request = LaunchRequest::app(target, args, true);
        assert_eq!(request.file, target);
        assert_eq!(request.args, args);
        assert_eq!(request.directory, PathBuf::from(r"C:\Program Files\Example Player"));
        assert!(request.admin && request.can_elevate());
        let command = LaunchRequest::command(r#""C:\Program Files\Example Player\player.exe" --profile "D:\音乐 资料\profile" --safe"#, true);
        assert_eq!((command.file, command.args, command.admin), (target.into(), args.into(), true));
        for file in ["cmd", "NOTEPAD.EXE", "tool.cmd", "tool.lnk", "compmgmt.msc"] {
            assert!(LaunchRequest::app(file, "", true).can_elevate(), "{file}");
        }
        for file in ["report.pdf", "image.png", "https://example.com", "mailto:test@example.com", "ms-settings:", r"shell:AppsFolder\Example!App", "hotkey:ctrl+n"] {
            assert!(!LaunchRequest::app(file, "", true).can_elevate(), "{file}");
        }
    }

    #[test]
    #[ignore = "requires isolated APPDATA, a Windows message target and drawing backend; activation is recorded without opening apps or UAC"]
    fn launcher_pointer_navigation_and_activation_messages() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").expect("isolated profile");
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let foreground = unsafe { GetForegroundWindow() };
        let hwnd = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!(""), WS_POPUP,
            0, 0, 580, 500, None, None, None, None).unwrap() };
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) { unsafe { let _ = DestroyWindow(self.0); } }
        }
        let _window = Window(hwnd);
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.cfg.search_preview = false;
        app.cfg.smart = false;
        let point = |x: i32, y: i32| LPARAM(((y as u16 as u32) << 16 | x as u16 as u32) as isize);
        let row_point = point(50, (INPUT_H + PAD + ROW_H * 1.5) as i32);
        let click = |app: &mut App, double: bool| {
            app.launcher_msg(hwnd, if double { WM_LBUTTONDBLCLK } else { WM_LBUTTONDOWN }, WPARAM(0), row_point);
            app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), row_point);
            app.launcher_msg(hwnd, WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
        };
        for run in [false, true] {
            let mut launcher = Launcher::new(hwnd);
            launcher.history = SearchHistory::from_file(None);
            launcher.open = true;
            launcher.run = run;
            launcher.input = InputText::new("abc");
            launcher.input.set_cursor(2);
            launcher.all = true;
            launcher.results = (0..30).map(|i| quick::row(&format!("item{i}"), "test", "x", &format!("copy:{i}"))).collect();
            launcher.sel = 2;
            launcher.activation_probe = Some(Vec::new());
            app.launcher = Some(launcher);
            app.launcher_msg(hwnd, WM_MOUSEMOVE, WPARAM(0), row_point);
            app.launcher_msg(hwnd, WM_MOUSEWHEEL, WPARAM((-120i16 as u16 as usize) << 16), row_point);
            let l = app.launcher.as_mut().unwrap();
            assert_eq!((l.sel, l.input.cursor, l.all, l.result_focused), (2, 2, true, false));
            set_result_top(l, 0, 7);
            click(&mut app, false);
            assert_eq!(app.launcher.as_ref().unwrap().sel, 1);
            assert!(app.launcher.as_ref().unwrap().activation_probe.as_ref().unwrap().is_empty());
            app.launcher_msg(hwnd, WM_MOUSEMOVE, WPARAM(0), point(50, (INPUT_H + PAD + ROW_H * 5.5) as i32));
            assert_eq!(app.launcher.as_ref().unwrap().sel, 1);
            assert_eq!(app.launcher.as_ref().unwrap().input.cursor, 2);
            click(&mut app, true);
            let l = app.launcher.as_ref().unwrap();
            assert_eq!(l.activation_probe.as_ref().unwrap(), &[(l.results[1].clone(), Activation::Open)]);
            app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), row_point);
            assert_eq!(app.launcher.as_ref().unwrap().activation_probe.as_ref().unwrap().len(), 1);

            // Scroll independently; an offscreen selection must not appear as
            // a highlight on the first visible result or alter the input caret.
            app.launcher_msg(hwnd, WM_MOUSEWHEEL, WPARAM((-120i16 as u16 as usize) << 16), row_point);
            let l = app.launcher.as_ref().unwrap();
            assert_eq!((l.sel, l.top, l.sel_f), (1, 3, -2.));
            assert_eq!(l.input.cursor, 2);
            click(&mut app, true);
            assert_eq!(app.launcher.as_ref().unwrap().activation_probe.as_ref().unwrap().len(), 1);
            app.launcher_move_sel(1);
            let l = app.launcher.as_ref().unwrap();
            assert_eq!((l.sel, l.top), (5, 3));
            let l = app.launcher.as_mut().unwrap();
            set_result_top(l, 20, 7);
            assert_eq!((l.sel, l.top), (5, 20));
            set_result_top(l, 0, 7);
            let (track, thumb, max_top) = result_scrollbar(l.col_w(), INPUT_H + PAD, 7, l.results.len(), 0).unwrap();
            let x = track.cx() as i32;
            app.launcher_msg(hwnd, WM_LBUTTONDOWN, WPARAM(0), point(x, thumb.cy() as i32));
            app.launcher_msg(hwnd, WM_MOUSEMOVE, WPARAM(0), point(x, (track.y + track.h) as i32));
            app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), point(x, (track.y + track.h) as i32));
            let l = app.launcher.as_mut().unwrap();
            assert_eq!((l.sel, l.top), (5, max_top));
            set_result_top(l, 0, 7);
            click(&mut app, false);
            app.launcher_msg(hwnd, WM_LBUTTONDBLCLK, WPARAM(0), row_point);
            app.launcher_msg(hwnd, WM_CAPTURECHANGED, WPARAM(0), LPARAM(0));
            app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), row_point);
            assert_eq!(app.launcher.as_ref().unwrap().activation_probe.as_ref().unwrap().len(), 1);

            if !run {
                // A partial reply can reorder rows between either pair of
                // clicks or even between button down/up: neither may execute.
                click(&mut app, false);
                app.launcher_msg(hwnd, WM_LBUTTONDBLCLK, WPARAM(0), row_point);
                let mut next = app.launcher.as_ref().unwrap().results.clone();
                let selected = next[1].clone();
                next.insert(0, quick::row("new", "test", "x", "copy:new"));
                let seq = QUERY_SEQ.fetch_add(1, Ordering::SeqCst) + 1;
                app.apply_launcher_results(seq, next);
                app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), row_point);
                let l = app.launcher.as_ref().unwrap();
                assert_eq!(l.results[l.sel], selected);
                assert_eq!(l.activation_probe.as_ref().unwrap().len(), 1);
            } else {
                // Moving past the drag threshold in Run mode cancels the click
                // instead of executing after releasing over the original row.
                click(&mut app, false);
                app.launcher_msg(hwnd, WM_LBUTTONDBLCLK, WPARAM(0), row_point);
                app.launcher_msg(hwnd, WM_MOUSEMOVE, WPARAM(0), point(70, (INPUT_H + PAD + ROW_H * 1.5) as i32));
                app.launcher_msg(hwnd, WM_LBUTTONUP, WPARAM(0), row_point);
                assert_eq!(app.launcher.as_ref().unwrap().activation_probe.as_ref().unwrap().len(), 1);
            }
        }
        app.launcher = None;
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }

    #[test]
    fn edit_in_the_middle_without_splitting_unicode() {
        let mut input = InputText::new("甲😀丙");
        input.set_cursor(input.previous(false));
        assert_eq!(input.previous(false), 1);
        assert!(input.erase(true, false, false));
        assert!(input.type_unit('乙' as u16, false));
        assert_eq!(String::from_utf16(&input.units).unwrap(), "甲乙丙");
        input.set_cursor(input.previous(false));
        assert!(input.erase(false, false, false));
        assert_eq!(String::from_utf16(&input.units).unwrap(), "甲丙");
    }

    #[test]
    fn word_motion_and_insertion_at_the_limit_preserve_valid_text() {
        let mut input = InputText::new("甲  乙 丙");
        input.set_cursor(0);
        input.set_cursor(input.next(true));
        assert_eq!(input.cursor, 3);
        input.set_cursor(input.previous(true));
        assert_eq!(input.cursor, 0);
        let mut input = InputText::new(&"a".repeat(MAX_INPUT_UNITS - 1));
        let pair: Vec<_> = "😀".encode_utf16().collect();
        assert!(!input.type_unit(pair[0], false));
        assert!(!input.type_unit(pair[1], false));
        assert_eq!(input.units.len(), MAX_INPUT_UNITS - 1);
        assert!(input.insert(&pair, true));
        assert_eq!(String::from_utf16(&input.units).unwrap(), "😀");
    }

    #[test]
    fn calculates() {
        assert_eq!(quick::calc("2+2*2"), Some(6.0));
        assert_eq!(quick::calc("(1+2)^2^1"), Some(9.0));
        assert_eq!(quick::calc("10 / 4"), Some(2.5));
        assert_eq!(quick::calc("1,5*2"), Some(3.0));
        assert_eq!(quick::calc("-3+1"), Some(-2.0));
        assert_eq!(quick::calc("2024"), None, "a plain number is a search, not a sum");
        assert_eq!(quick::calc("report-2024"), None);
        assert_eq!(quick::calc("1/0"), None);
        assert_eq!(quick::calc("(1+2"), None);
    }

    #[test]
    fn quick_rows_carry_calculator_and_known_tools() {
        let r = quick::answers("2+2");
        assert_eq!(quick::split(&r[0]).map(|x| x.3), Some("copy:4"));
        assert!(quick::answers("注册表")
            .iter()
            .any(|r| quick::split(r).is_some_and(|x| x.3 == "run:regedit")));
        assert_eq!(quick::split(r"C:\a.txt"), None);
    }

    #[test]
    fn applets_go_to_control() {
        let c = |f: &str, a: &str| run::control_applet(f.into(), a.into());
        assert_eq!(c("mmsys.cpl", ""), ("control.exe".into(), "mmsys.cpl".into()));
        assert_eq!(c("Firewall.CPL", ""), ("control.exe".into(), "Firewall.CPL".into()));
        assert_eq!(c("main.cpl", ",2"), ("control.exe".into(), "main.cpl ,2".into()));
        assert_eq!(c(r"C:\x\a.cpl", ""), (r"C:\x\a.cpl".into(), "".into()));
        assert_eq!(c("notepad", "a.cpl"), ("notepad".into(), "a.cpl".into()));
        assert_eq!(c(".cpl", ""), (".cpl".into(), "".into()));
    }

    #[test]
    fn splits_like_the_run_box() {
        let none = |_: &str| false;
        assert_eq!(run::split_cmd("notepad file.txt", none), ("notepad".into(), "file.txt".into()));
        assert_eq!(run::split_cmd("  cmd  ", none), ("cmd".into(), "".into()));
        assert_eq!(
            run::split_cmd(r#""C:\Program Files\a b.exe" -x -y"#, none),
            (r"C:\Program Files\a b.exe".into(), "-x -y".into())
        );
        assert_eq!(run::split_cmd("https://example.com/a b", none), ("https://example.com/a b".into(), "".into()));
        assert_eq!(run::split_cmd("ms-settings:display", none), ("ms-settings:display".into(), "".into()));
        assert_eq!(run::split_cmd("shell:startup", none), ("shell:startup".into(), "".into()));
        assert_eq!(run::split_cmd(r"C:\tools\x.exe y", none), (r"C:\tools\x.exe".into(), "y".into()));
        assert_eq!(
            run::split_cmd(r"C:\Program Files", |p| p == r"C:\Program Files"),
            (r"C:\Program Files".into(), "".into())
        );
    }

    #[test]
    fn expands_known_variables_only() {
        let appdata = std::env::var("APPDATA").unwrap();
        assert_eq!(run::expand("%APPDATA%\\Nock"), format!("{appdata}\\Nock"));
        assert_eq!(run::expand("100% %NO_SUCH_VAR_Q% %"), "100% %NO_SUCH_VAR_Q% %");
    }

    #[test]
    fn run_history_moves_to_top_without_duplicates() {
        let mut h = vec!["cmd".to_string(), "notepad".to_string()];
        run::remember_in(&mut h, " NOTEPAD ");
        assert_eq!(h, ["NOTEPAD", "cmd"]);
        for i in 0..60 {
            run::remember_in(&mut h, &i.to_string());
        }
        assert_eq!(h.len(), 50);
        assert_eq!(h[0], "59");
    }

    #[test]
    fn only_file_results_can_be_dragged_out() {
        let results = vec![
            quick::row("= 4", "计算器  ·  ↵ 复制", "x", "copy:4"),
            r"C:\Users\me\报告.pdf".into(),
        ];
        assert_eq!(draggable_result(false, &results, 0), None);
        assert_eq!(draggable_result(false, &results, 1).as_deref(), Some(r"C:\Users\me\报告.pdf"));
        assert_eq!(draggable_result(true, &results, 1), None, "Run rows are not files");
        assert_eq!(draggable_result(false, &results, 9), None);
    }

    #[test]
    fn forget_drops_history_entries_any_case() {
        let mut h = vec!["文件管理".to_string(), "cmd".to_string(), "NOTEPAD".to_string()];
        assert!(run::forget_in(&mut h, " 文件管理 "));
        assert_eq!(h, ["cmd", "NOTEPAD"]);
        assert!(run::forget_in(&mut h, "notepad"));
        assert_eq!(h, ["cmd"]);
        assert!(!run::forget_in(&mut h, "文件管理"));
    }

    #[test]
    fn removed_app_name_can_be_forgotten_from_run_history() {
        let app = store::AppEntry { name: "文件管理".into(), target: "TOTALCMD64.EXE".into(), args: String::new(), icon: String::new(), tags: Vec::new() };
        let mut h = vec!["文件管理".to_string(), "cmd /k ver".to_string()];
        // While pinned, the history line stands for the app; once forgotten it is gone.
        assert_eq!(run::suggest("", &h, &[], &[app])[0], ("文件管理".into(), run::Src::App(0)));
        assert!(run::forget_in(&mut h, "文件管理"));
        let rows = run::suggest("", &h, &[], &[]);
        assert!(!rows.iter().any(|r| r.0 == "文件管理"), "{rows:?}");
    }

    #[test]
    fn app_icons_follow_target_kind() {
        // Store / Start-menu apps resolve through the shell namespace, not as file paths.
        assert!(matches!(app_icon_request(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), IconRequest::Shell(_)));
        // Websites, ms-settings: and other protocol targets have no icon of their own.
        assert!(matches!(app_icon_request("https://zen.yearnx.example/"), IconRequest::Badge));
        assert!(matches!(app_icon_request("ms-settings:"), IconRequest::Badge));
        assert!(matches!(app_icon_request("  "), IconRequest::Badge));
        // Hotkey apps show the keyboard glyph.
        assert!(matches!(app_icon_request("hotkey:ctrl+alt+n"), IconRequest::Hotkey));
        // Real programs and folders still get their file icon.
        let exe = std::env::current_exe().unwrap();
        assert!(matches!(app_icon_request(&exe.to_string_lossy()), IconRequest::File(_)));
        let dir = std::env::temp_dir();
        assert!(matches!(app_icon_request(&dir.to_string_lossy()), IconRequest::File(_)));
    }

    #[test]
    fn run_fast_suggestions_never_enumerate_paths() {
        let path = r"\\unreachable-server\missing\prefix";
        let rows = run::suggest_fast(path, &[], &[], &[]);
        assert!(rows.iter().any(|(name, _)| name == path));
        assert!(rows.iter().all(|(_, src)| !matches!(src, run::Src::Folder)));
    }

    #[test]
    fn suggests_text_history_then_folder() {
        assert_eq!(run::suggest(r"c:\no such dir 9q\x", &[], &[], &[])[0].1, run::Src::Typed);
        let suggest = |t: &str, h: &[String]| run::suggest(t, h, &[], &[]).into_iter().map(|r| r.0).collect::<Vec<_>>();
        let h = vec!["regedit".to_string(), "cmd /k ver".to_string(), "control".to_string()];
        assert_eq!(
            suggest("", &h),
            ["regedit", "cmd /k ver", "control", "cmd", "powershell", "taskmgr", "msconfig", "services.msc", "devmgmt.msc"]
        );
        assert_eq!(suggest("co", &h), ["co", "control", "compmgmt.msc"]);
        assert_eq!(suggest("ed", &h)[..2], ["ed", "regedit"]);
        assert_eq!(suggest("注册表编", &[]), ["注册表编", "regedit"]);
        assert_eq!(suggest("注册表", &[]), ["注册表", "regedit"]);
        assert_eq!(
            run::suggest("chr", &[], &["chrome".into(), "charmap".into()], &[]),
            [("chr".into(), run::Src::Typed), ("chrome".into(), run::Src::Program)]
        );
        assert_eq!(run::describe(" REGEDIT "), Some(2));
        assert!(run::KNOWN.iter().all(|k| k.0 == k.0.to_lowercase()), "prefix matching compares against lowercase");
        let base = std::env::temp_dir().join("nock-run-test-5e2a");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("Beta")).unwrap();
        std::fs::write(base.join("bravo.txt"), "").unwrap();
        std::fs::write(base.join("alpha.txt"), "").unwrap();
        let typed = format!("{}\\b", base.display());
        assert_eq!(
            suggest(&typed, &[]),
            [typed.clone(), format!("{}\\Beta\\", base.display()), format!("{}\\bravo.txt", base.display())]
        );
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn search_history_keeps_ten_recent_searches() {
        let file = std::env::temp_dir().join(format!("nock-search-history-test-{}.txt", std::process::id()));
        let mut history = SearchHistory::from_file(Some(file.clone()));
        for i in 1..=12 {
            history.remember(&format!("报告{i} *.pdf"));
        }
        history.remember(" 报告5 *.PDF ");
        history.remember("  ");
        let loaded = SearchHistory::from_file(Some(file.clone()));
        assert_eq!(loaded.entries().len(), HISTORY_LIMIT);
        assert_eq!(loaded.entries()[0], "报告5 *.PDF");
        assert_eq!(loaded.entries()[1], "报告12 *.pdf");
        assert!(!loaded.entries().iter().any(|entry| entry == "报告5 *.pdf" || entry == "报告2 *.pdf"));
        history.remove(0);
        history.remove(3);
        let loaded = SearchHistory::from_file(Some(file.clone()));
        let _ = std::fs::remove_file(file);
        assert_eq!(loaded.entries(), history.entries());
        assert_eq!(loaded.entries().len(), HISTORY_LIMIT - 2);
        assert_eq!(loaded.entries()[0], "报告12 *.pdf");
        let bom = std::env::temp_dir().join(format!("nock-search-history-bom-{}.txt", std::process::id()));
        std::fs::write(&bom, "\u{feff}报告 *.pdf\n").unwrap();
        assert_eq!(SearchHistory::from_file(Some(bom.clone())).entries(), ["报告 *.pdf"]);
        let _ = std::fs::remove_file(bom);
    }

    #[test]
    fn pipe_names_follow_the_drive_letter() {
        assert_eq!(pipe::pipe_name('C'), "\\\\.\\pipe\\rs-search-C");
        assert!(!pipe::drive_letters().is_empty(), "a system drive is always mounted");
    }

    #[test]
    fn run_lists_and_resolves_pinned_apps() {
        let app = |name: &str, target: &str| store::AppEntry { name: name.into(), target: target.into(), args: String::new(), icon: String::new(), tags: Vec::new() };
        let apps = vec![
            app("记事本", "notepad.exe"),
            app("浏览器", "https://www.google.com"),
            app("设置", "ms-settings:"),
        ];
        let rows = |t: &str, h: &[String]| run::suggest(t, h, &[], &apps);
        // Empty text: the recent history first, then every pinned app, then common commands.
        let h = vec!["cmd /k ver".to_string(), "记事本".to_string()];
        let empty = rows("", &h);
        assert_eq!(empty[0], ("cmd /k ver".into(), run::Src::History));
        assert_eq!(empty[1], ("记事本".into(), run::Src::App(0)));
        assert!(empty.contains(&("浏览器".into(), run::Src::App(1))), "{empty:?}");
        assert!(empty.contains(&("cmd".into(), run::Src::Known(0))), "{empty:?}");
        // Typing an app's name selects the app itself, so Enter launches it like the Apps tab.
        assert_eq!(rows("记事本", &[])[0], ("记事本".into(), run::Src::App(0)));
        assert_eq!(rows("浏览器", &[])[0], ("浏览器".into(), run::Src::App(1)));
        // Name prefixes and targets both match; a name prefix puts the app above the literal text.
        let prefix = rows("记事", &[]);
        assert_eq!(prefix[0], ("记事本".into(), run::Src::App(0)));
        assert!(prefix.contains(&("记事".into(), run::Src::Typed)), "{prefix:?}");
        assert!(rows("notepad", &[]).contains(&("记事本".into(), run::Src::App(0))));
        assert!(rows("google", &[]).contains(&("浏览器".into(), run::Src::App(1))));
        // A target match ranks above generic commands that share the prefix.
        assert_eq!(rows("ms-settings", &[])[1], ("设置".into(), run::Src::App(2)));
        // A history line that names an app still runs the app.
        let h = vec!["浏览器".to_string()];
        assert!(rows("浏览", &h).contains(&("浏览器".into(), run::Src::App(1))));
    }

    #[test]
    fn run_keeps_common_commands_below_many_pinned_apps() {
        let apps: Vec<_> = (0..12)
            .map(|i| store::AppEntry {
                name: format!("应用{i}"),
                target: format!("app{i}.exe"),
                args: String::new(),
                icon: String::new(),
                tags: Vec::new(),
            })
            .collect();
        let rows = run::suggest("", &[], &[], &apps);
        assert!(rows[..12].iter().all(|(_, s)| matches!(s, run::Src::App(_))), "{rows:?}");
        assert!(rows.contains(&("cmd".into(), run::Src::Known(0))), "{rows:?}");
        assert!(rows.contains(&("control".into(), run::Src::Known(4))), "{rows:?}");
    }

    #[test]
    fn search_prefill_is_cleared_until_a_new_search() {
        let file = std::env::temp_dir().join(format!("nock-search-prefill-test-{}.txt", std::process::id()));
        let mut history = SearchHistory::from_file(Some(file.clone()));
        assert!(history.prefill);
        history.remember("alpha");
        history.set_prefill(false);
        let loaded = SearchHistory::from_file(Some(file.clone()));
        assert!(!loaded.prefill);
        assert_eq!(loaded.entries(), ["alpha"]);
        let mut loaded = loaded;
        loaded.remember("beta");
        assert!(loaded.prefill);
        let loaded = SearchHistory::from_file(Some(file.clone()));
        assert!(loaded.prefill);
        assert_eq!(loaded.entries(), ["beta", "alpha"]);
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn result_and_run_row_labels() {
        assert_eq!(
            labels(r"C:\Users\me\报告.pdf"),
            ("报告.pdf".into(), r"C:\Users\me".into())
        );
        assert_eq!(
            labels(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Chrome.lnk"),
            ("Chrome".into(), "应用".into())
        );
        let quick_row = quick::row("= 4", "计算器  ·  ↵ 复制", "\u{E8EF}", "copy:4");
        assert_eq!(labels(&quick_row), ("= 4".into(), "计算器  ·  ↵ 复制".into()));
        let app = store::AppEntry { name: "记事本".into(), target: "notepad.exe".into(), args: String::new(), icon: String::new(), tags: Vec::new() };
        assert_eq!(run_labels("记事本", Some(run::Src::App(0)), &[app.clone()]), ("记事本".into(), "应用  ·  notepad.exe".into()));
        assert_eq!(run_labels("记事本", Some(run::Src::App(1)), &[app]), ("记事本".into(), "应用".into()));
        assert_eq!(run_labels("cmd", Some(run::Src::Known(0)), &[]), ("cmd".into(), "命令提示符".into()));
        assert_eq!(run_labels("C:\\Users\\", Some(run::Src::Folder), &[]), ("Users\\".into(), "C:".into()));
        assert_eq!(run_labels("notepad", Some(run::Src::Program), &[]), ("notepad".into(), "程序".into()));
        assert_eq!(run_labels("cmd", None, &[]), ("cmd".into(), "最近  ·  命令提示符".into()));
    }

    #[test]
    fn header_icon_buttons_follow_input_and_fit_the_card() {
        let clear = button_rect(Button::Clear, false, W);
        let history = button_rect(Button::History, false, W);
        let preview = button_rect(Button::Preview, false, W);
        let full = button_rect(Button::Fullscreen, false, W);
        assert!(clear.x < history.x && history.x < preview.x && preview.x < full.x);
        assert_eq!((clear.w, history.w, preview.w, full.w), (HEADER_BTN, HEADER_BTN, HEADER_BTN, HEADER_BTN));
        assert!(input_area(false, W).x + input_area(false, W).w < clear.x);
        assert!((full.x + full.w - (W - HEADER_RIGHT)).abs() < 0.01);
        assert_eq!(button_at(clear.cx(), clear.cy(), false, W), Some(Button::Clear));
        assert_eq!(button_at(history.cx(), history.cy(), false, W), Some(Button::History));
        assert_eq!(button_at(preview.cx(), preview.cy(), false, W), Some(Button::Preview));
        assert_eq!(button_at(full.cx(), full.cy(), false, W), Some(Button::Fullscreen));
        // In Run mode the rightmost slot is the full-screen button.
        assert_eq!(button_at(full.cx(), full.cy(), true, W), Some(Button::Fullscreen));
        // Run mode hides the preview button and keeps the remaining three right-aligned.
        let run_clear = button_rect(Button::Clear, true, W);
        let run_history = button_rect(Button::History, true, W);
        let run_full = button_rect(Button::Fullscreen, true, W);
        assert!(run_clear.x < run_history.x && run_history.x < run_full.x);
        assert!((run_full.x + run_full.w - (W - HEADER_RIGHT)).abs() < 0.01);
        assert!(input_area(true, W).x + input_area(true, W).w < run_clear.x);
    }

    #[test]
    fn result_scrollbar_maps_drag_to_top() {
        let (track, thumb, max_top) = result_scrollbar(580.0, 72.0, 7, 50, 0).unwrap();
        assert_eq!(max_top, 43);
        assert!(track.x > 560.0 && track.x + track.w < 580.0);
        assert!((thumb.y - track.y).abs() < 0.01);
        let grab = thumb.h / 2.0;
        assert_eq!(result_top_from_y(track, thumb.h, grab, track.y + grab, max_top), 0);
        let bottom = result_top_from_y(
            track,
            thumb.h,
            grab,
            track.y + track.h - thumb.h + grab,
            max_top,
        );
        assert_eq!(bottom, max_top);
        assert!(result_scrollbar(580.0, 72.0, 7, 7, 0).is_none());
    }

    #[test]
    fn full_screen_rect_uses_notch_rules_only_on_the_notch_display() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let work = RECT { left: 0, top: 30, right: 1920, bottom: 1032 };
        // Notch display: the four top-bar/auto-hide combinations still apply.
        assert_eq!(App::full_rect(true, true, work, mon, 1.0, true).top, 0);
        assert_eq!(App::full_rect(true, false, work, mon, 1.0, true).top, 0);
        assert_eq!(App::full_rect(false, true, work, mon, 1.0, true).top, 30);
        assert_eq!(App::full_rect(false, false, work, mon, 1.0, true).top, 30);
        assert_eq!(App::full_rect(false, true, work, mon, 1.5, true).top, 45);
        // Another display: no notch/top bar strip, ordinary maximised window.
        let mon2 = RECT { left: 1920, top: 0, right: 3456, bottom: 960 };
        let work2 = RECT { left: 1920, top: 0, right: 3456, bottom: 912 };
        for (auto_hide, top_bar) in [(true, true), (false, true), (true, false), (false, false)] {
            assert_eq!(App::full_rect(auto_hide, top_bar, work2, mon2, 1.5, false), work2);
        }
    }

    #[test]
    fn card_drag_zone_excludes_input_buttons_and_result_rows() {
        let mut l = Launcher::new(HWND::default());
        l.scale = 1.0;
        l.width_px = (W * l.scale) as i32;
        let input = input_area(false, W);
        // Keyword box is I-beam and never a drag handle.
        assert!(App::launcher_input_hover(&l, input.cx(), input.cy()));
        assert!(!App::launcher_drag_hover(&l, input.cx(), input.cy()));
        assert!(!App::launcher_drag_zone(&l, input.cx(), input.cy()));
        // Header outside the input (top strip, icon area, gaps) is draggable.
        assert!(App::launcher_drag_hover(&l, 30.0, 32.0));
        assert!(App::launcher_drag_hover(&l, 100.0, 4.0));
        assert!(!App::launcher_drag_strip(&l, 30.0, 32.0));
        // Header buttons are not drag handles.
        let b = button_rect(Button::Fullscreen, false, W);
        assert!(!App::launcher_drag_hover(&l, b.cx(), b.cy()));
        // Empty card body is draggable.
        assert!(App::launcher_drag_zone(&l, 100.0, 120.0));
        // With a result list, rows stay interactive but the footer/blank area drags.
        l.results = vec!["C:////Windows////win.ini".into()];
        l.top = 0;
        let row_y = INPUT_H + PAD + ROW_H * 0.5;
        assert!(!App::launcher_drag_hover(&l, 100.0, row_y));
        assert!(App::launcher_drag_hover(&l, 100.0, INPUT_H + PAD + ROW_H + 10.0));
        // Fullscreen never drags.
        l.fullscreen = true;
        assert!(!App::launcher_drag_hover(&l, 100.0, 4.0));
        assert!(!App::launcher_drag_zone(&l, 100.0, 120.0));
    }
}
