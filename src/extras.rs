//! Windows panel helpers. Dates use the same local wall-clock epoch as calendar events.
use crate::{
    cal, forms,
    store::{AppEntry, Todo},
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};
use windows::Win32::{
    Foundation::*,
    NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
    UI::Shell::*,
};

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Schedule {
    pub due: i64,
    pub repeat: u8,
    pub notified: bool,
}
const REPEATS: [&str; 4] = ["不重复", "每天", "工作日（周一至周五）", "每周"];
impl Schedule {
    pub fn read(flag: &str) -> Self {
        let mut it = flag.split(',').skip(1);
        let due = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if !(60..=253402300799).contains(&due) {
            return Self::default();
        }
        Self {
            due,
            repeat: it.next().and_then(|s| s.parse().ok()).filter(|n: &u8| *n < 4).unwrap_or(0),
            notified: it.next() == Some("1"),
        }
    }
    pub(crate) fn parse(input: &str, repeat: u8, now: i64) -> Option<Self> {
        if input.is_empty() && repeat == 0 {
            return Some(Self::default());
        }
        let (date, time) = input.split_once(' ').map_or(("", input), |(d, t)| (d, t.trim()));
        let (h, m) = time.split_once(':')?;
        let h = h.parse::<i64>().ok().filter(|v| (0..24).contains(v))?;
        let m = m.parse::<i64>().ok().filter(|v| (0..60).contains(v))?;
        let day = if date.is_empty() {
            now / 86400
        } else {
            let mut parts = date.split('-');
            let y = parts.next()?.parse::<i32>().ok().filter(|v| (1970..=9999).contains(v))?;
            let month = parts.next()?.parse::<u32>().ok().filter(|v| (1..=12).contains(v))?;
            let d =
                parts.next()?.parse::<u32>().ok().filter(|v| (1..=cal::days_in_month(y, month)).contains(v))?;
            if parts.next().is_some() {
                return None;
            }
            cal::days_from_civil(y as i64, month as i64, d as i64)
        };
        let mut due = day * 86400 + h * 3600 + m * 60;
        if date.is_empty() && due <= now {
            due += 86400;
        }
        if repeat == 2 {
            due = business_day(due);
        }
        Some(Self { due, repeat, notified: false })
    }
    pub(crate) fn date(self) -> (i32, u32, u32) {
        let day = self.due / 86400;
        let mut y = 1970 + day / 365;
        while cal::days_from_civil(y, 1, 1) > day {
            y -= 1;
        }
        let mut m = 1;
        while m < 12 && cal::days_from_civil(y, m + 1, 1) <= day {
            m += 1;
        }
        let d = day - cal::days_from_civil(y, m, 1) + 1;
        (y as i32, m as u32, d as u32)
    }
    pub fn datetime(self) -> String {
        if self.due == 0 {
            return String::new();
        }
        let (y, m, d) = self.date();
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", self.due / 3600 % 24, self.due / 60 % 60)
    }
    pub fn label(self) -> String {
        if self.due == 0 {
            return String::new();
        }
        let prefix = ["", "每天 ", "工作日 ", "每周 "][self.repeat as usize];
        format!("{prefix}{}", &self.datetime()[5..])
    }
    fn advance(&mut self, now: i64) {
        let step = if self.repeat == 3 { 7 * 86400 } else { 86400 };
        self.due += ((now - self.due).max(0) / step + 1) * step;
        if self.repeat == 2 {
            self.due = business_day(self.due);
        }
        self.notified = false;
    }
    pub fn tick(&mut self, done: &mut bool, now: i64) -> bool {
        if self.due == 0 || self.due > now {
            return false;
        }
        if self.repeat == 0 {
            if *done || self.notified {
                return false;
            }
            self.notified = true;
        } else {
            *done = false;
            self.advance(now);
        }
        true
    }
    pub fn completed(&mut self, now: i64) {
        if self.repeat != 0 && self.due / 86400 <= now / 86400 {
            self.advance(now);
        }
    }
}
fn business_day(mut due: i64) -> i64 {
    while matches!((due / 86400 + 4) % 7, 0 | 6) {
        due += 86400;
    }
    due
}
pub fn edit_todo(hwnd: HWND, t: &Todo) -> Option<Todo> {
    let pending = std::cell::Cell::new(None);
    let repeat = |v: &str| REPEATS.iter().position(|s| *s == v).unwrap_or_default() as u8;
    let values = forms::edit(
        hwnd,
        if t.text.is_empty() { "新建定时待办" } else { "编辑待办" },
        '\u{E823}',
        vec![
            forms::text("内容", &t.text),
            forms::text("提醒时间", &t.schedule.datetime()).reminder(),
            forms::text("重复", REPEATS[t.schedule.repeat as usize]).choices(REPEATS.map(String::from).into()),
        ],
        "点日历选择日期和时间，也可输入 14:30，表示下一次到达该时间。\n清空时间并选择“不重复”即可关闭提醒。提醒时需运行 Nock。",
        |v| {
            if v[0].is_empty() {
                return Some("请输入待办内容");
            }
            if t.text.is_empty() && v[1].is_empty() {
                return Some("请填写提醒时间");
            }
            let now = cal::now().0;
            let Some(s) = Schedule::parse(&v[1], repeat(&v[2]), now) else {
                return Some("请输入有效的提醒日期和时间。重复任务需要指定时间。");
            };
            if s.due > 0 && s.due <= now && (s.due != t.schedule.due || s.repeat != t.schedule.repeat) {
                return Some("请选择未来的时间");
            }
            pending.set(Some(s));
            None
        },
    )?;
    let mut schedule = pending.get()?;
    if schedule.due == t.schedule.due && schedule.repeat == t.schedule.repeat {
        schedule = t.schedule;
    }
    Some(Todo { text: values[0].clone(), done: t.done && schedule == t.schedule, schedule })
}
pub fn notify(hwnd: HWND, message: &str) {
    let mut n = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    for (slot, c) in n.szInfoTitle.iter_mut().zip("Nock · 待办提醒".encode_utf16()) {
        *slot = c;
    }
    for (slot, c) in n.szInfo[..255].iter_mut().zip(message.encode_utf16()) {
        *slot = c;
    }
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &n);
    }
}

fn is_web(value: &str) -> bool {
    value.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !rest.is_empty()
            && !rest.starts_with('/')
            && !value.contains(['"', '|'])
            && !value.chars().any(char::is_whitespace)
    })
}
fn browsers() -> Vec<String> {
    let mut out = vec!["系统默认".into()];
    for root in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"].iter().filter_map(std::env::var_os) {
        for exe in [
            r"Microsoft\Edge\Application\msedge.exe",
            r"Google\Chrome\Application\chrome.exe",
            r"Mozilla Firefox\firefox.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ] {
            let p = PathBuf::from(&root).join(exe);
            if p.is_file() {
                out.push(p.to_string_lossy().into());
            }
        }
    }
    out
}
pub fn edit_app(hwnd: HWND, old: Option<&AppEntry>) -> Option<AppEntry> {
    let blank = AppEntry { name: String::new(), target: String::new(), args: String::new(), icon: String::new() };
    let e = old.unwrap_or(&blank);
    let via_browser = is_web(e.args.trim_matches('"')) && e.target.to_lowercase().ends_with(".exe");
    let web = old.is_none() || via_browser || (is_web(&e.target) && e.args.is_empty());
    let fields = if web {
        vec![
            forms::text("名称", &e.name),
            forms::text("网址", if via_browser { e.args.trim_matches('"') } else { &e.target }),
            forms::text("浏览器", if via_browser { &e.target } else { "系统默认" }).file().choices(browsers()),
        ]
    } else {
        vec![forms::text("名称", &e.name), forms::text("目标", &e.target).file(), forms::text("启动参数", &e.args)]
    };
    let mut fields = fields;
    fields.push(forms::text("自定义图标", &e.icon).icon_file());
    let v = forms::edit(
        hwnd,
        if old.is_none() { "添加网址" } else { "编辑应用" },
        if web { '\u{E71B}' } else { '\u{ECAA}' },
        fields,
        "支持 ICO、PNG、EXE 和 ICL。相对路径从 Nock.exe 所在目录开始。",
        |v| {
            if v[0].is_empty()
                || v[0].starts_with('#')
                || v[1].is_empty()
                || v[..2].iter().any(|s| s.contains('|'))
            {
                return Some("请填写名称和目标，名称不能以 # 开头，名称与目标不能包含 |");
            }
            if web && !is_web(&v[1]) {
                return Some("请填写以 http:// 或 https:// 开头的完整网址，空格请使用 %20");
            }
            if web
                && v[2] != "系统默认"
                && (!v[2].to_lowercase().ends_with(".exe") || !Path::new(v[2].trim_matches('"')).is_file())
            {
                return Some("请选择已安装的浏览器 EXE 文件");
            }
            if !web
                && crate::hotkey::Hotkey::is_target(&v[1])
                && crate::hotkey::Hotkey::from_target(&v[1]).is_none()
            {
                return Some("请输入有效的快捷键，例如 hotkey:Ctrl+Alt+K");
            }
            crate::icons::Location::validate(&v[3]).err()
        },
    )?;
    let (target, args) = if web && v[2] != "系统默认" {
        (v[2].clone(), v[1].clone())
    } else {
        (v[1].trim_matches('"').into(), if web { String::new() } else { v[2].clone() })
    };
    let icon = crate::icons::Location::parse(&v[3]).map_or_else(String::new, |loc| loc.stored());
    Some(AppEntry { name: v[0].clone(), target, args, icon })
}
pub fn extension(path: &str) -> String {
    Path::new(path).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

#[derive(Default)]
pub struct Traffic {
    last: Option<(Instant, HashMap<u32, (u64, u64)>)>,
    pub rate: Option<(u64, u64)>,
}
impl Traffic {
    /// Take a baseline only once, even when the UI resynchronizes its timers.
    pub fn ensure_started(&mut self) {
        if self.last.is_none() {
            self.sample();
        }
    }

    pub fn sample(&mut self) {
        let mut counters = HashMap::new();
        unsafe {
            let mut ptr = std::ptr::null_mut();
            if GetIfTable2(&mut ptr) != ERROR_SUCCESS || ptr.is_null() {
                *self = Self::default();
                return;
            }
            let rows = std::slice::from_raw_parts(
                std::ptr::addr_of!((*ptr).Table).cast::<MIB_IF_ROW2>(),
                (*ptr).NumEntries as usize,
            );
            for r in rows {
                // HardwareInterface excludes loopback and avoids counting VPN traffic twice.
                if r.OperStatus == IfOperStatusUp && r.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
                    counters.insert(r.InterfaceIndex, (r.InOctets, r.OutOctets));
                }
            }
            FreeMibTable(ptr.cast());
        }
        self.update(Instant::now(), counters);
    }
    fn update(&mut self, now: Instant, counters: HashMap<u32, (u64, u64)>) {
        // Enabling the card just before the shared timer fires can yield a short tick.
        if self.last.as_ref().is_some_and(|(last, _)| now.duration_since(*last).as_millis() < 100) {
            return;
        }
        self.rate = self.last.as_ref().and_then(|(last, prev)| {
            let dt = now.duration_since(*last).as_secs_f64();
            if dt > 5.0 {
                return None;
            }
            let (mut down, mut up) = (0, 0);
            for (id, (rx, tx)) in &counters {
                if let Some((x, y)) = prev.get(id) {
                    down += rx.saturating_sub(*x);
                    up += tx.saturating_sub(*y);
                }
            }
            Some(((down as f64 / dt) as u64, (up as f64 / dt) as u64))
        });
        self.last = Some((now, counters));
    }
}
pub fn speed(b: u64) -> String {
    let mut value = b as f64;
    let mut units = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"].into_iter();
    let mut unit = units.next().unwrap();
    for next in units {
        if value < 1024.0 { break; }
        value /= 1024.0;
        unit = next;
    }
    if value >= 100.0 || value.fract() == 0.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compact_network_units() {
        assert_eq!(speed(0), "0 B/s");
        assert_eq!(speed(86 * 1024), "86 KB/s");
        assert_eq!(speed(1536 * 1024), "1.5 MB/s");
        assert_eq!(speed(1 << 30), "1 GB/s");
    }

    #[test]
    fn schedule_rolls_over_and_never_repeats_one_shot() {
        let friday = Schedule::parse("2026-12-11 08:30", 2, 0).unwrap();
        let mut s = friday;
        let mut done = true;
        assert!(!s.tick(&mut done, friday.due - 1));
        assert!(s.tick(&mut done, friday.due));
        assert!(!done);
        assert_eq!(s.datetime(), "2026-12-14 08:30");
        assert!(s.tick(&mut done, friday.due + 9 * 86400));
        assert_eq!(s.datetime(), "2026-12-21 08:30");
        let mut s = Schedule::parse("2028-02-29 09:00", 3, 0).unwrap();
        let due = s.due;
        assert!(s.tick(&mut done, due));
        assert_eq!(s.datetime(), "2028-03-07 09:00");
        assert!(Schedule::parse("2027-02-29 09:00", 1, 0).is_none());
        assert!(Schedule::parse("24:15", 0, due).is_none());
        let mut single = Schedule::parse("10:00", 0, due).unwrap();
        assert!(single.tick(&mut done, due + 3600));
        assert!(!single.tick(&mut done, due + 7200));
        assert_eq!(Schedule::read(&format!("0,{},0,1", single.due)), single);
        let mut daily = Schedule::parse("18:00", 1, due).unwrap();
        let today = daily.due;
        daily.completed(today - 1000);
        done = true;
        assert!(!daily.tick(&mut done, today));
        assert_eq!(daily.datetime(), "2028-03-01 18:00");
        assert!(daily.tick(&mut done, daily.due));
        assert!(!done);
    }
    #[test]
    fn traffic_ignores_early_ticks_and_restarts_after_sleep() {
        let mut traffic = Traffic::default();
        let start = Instant::now();
        let mut tick = |ms, bytes| {
            traffic.update(start + std::time::Duration::from_millis(ms), [(1, (bytes, 0))].into());
            traffic.rate
        };
        assert_eq!(tick(0, 100), None);
        assert_eq!(tick(1000, 400), Some((300, 0)));
        assert_eq!(tick(1030, 450), Some((300, 0)));
        assert_eq!(tick(2000, 900), Some((500, 0)));
        assert_eq!(tick(9000, 3000), None);
        assert_eq!(tick(10000, 4000), Some((1000, 0)));
    }

    #[test]
    fn rates_ignore_new_or_reset_interfaces() {
        let mut traffic = Traffic::default();
        let t = Instant::now();
        traffic.update(t, [(1, (100, 400))].into());
        traffic.update(t + std::time::Duration::from_secs(2), [(1, (160, 200)), (2, (200, 600))].into());
        assert_eq!(traffic.rate, Some((30, 0)));
        assert!(is_web("http://192.0.2.1:8080/"));
        assert!(!is_web("http://example.org/ --flag"));
        assert!(!is_web("file:///C:/Windows"));
    }
}

pub fn file_info(path: &str) -> String {
    let Ok(meta) = std::fs::metadata(path) else { return format!("暂时不可访问 · {path}") };
    let size = if meta.is_dir() { "文件夹".into() } else { format!("{} 字节", meta.len()) };
    let time = meta
        .modified()
        .ok()
        .and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|v| Schedule { due: v.as_secs() as i64 + cal::now().1, ..Default::default() }.datetime())
        .unwrap_or_default();
    format!("{size} · {time} · {path}")
}
