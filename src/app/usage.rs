//! Local app totals. Store only calendar days, executable names and seconds.
use super::*;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

pub(super) const T_USAGE: usize = 32;
#[derive(Default)]
pub struct Usage {
    pub period: usize,
    pub paused: bool,
    pub scroll: usize,
    pub total: u64,
    pub previous_day: u64,
    pub rows: Vec<(String, u64, u64)>,
    pub failed: bool,
    days: BTreeMap<(i64, String), [u64; 2]>,
    last: Option<i64>,
    foreground: Option<String>,
    background: HashSet<String>,
    sampled: i64,
    saved: i64,
    dirty: bool,
    enabled: bool,
}

fn process(pid: u32) -> Option<String> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let path = sys::process_image(p);
        let _ = CloseHandle(p);
        let name = Path::new(path.as_deref()?).file_stem()?.to_str()?;
        Some(
            match name.to_lowercase().as_str() {
                "lockapp"
                | "logonui"
                | "dwm"
                | "shellexperiencehost"
                | "searchhost"
                | "startmenuexperiencehost" => return None,
                "explorer" => "文件资源管理器",
                "chrome" => "Chrome",
                "msedge" => "Edge",
                "code" => "VS Code",
                "wechat" | "weixin" => "微信",
                "nock" => "Nock",
                _ => name,
            }
            .to_string(),
        )
    }
}
fn pid(h: HWND) -> u32 {
    let mut id = 0;
    unsafe {
        GetWindowThreadProcessId(h, Some(&mut id));
    }
    id
}
unsafe extern "system" fn collect(h: HWND, param: LPARAM) -> BOOL {
    if IsWindowVisible(h).as_bool()
        && GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOOLWINDOW.0 as isize == 0
        && GetWindowTextLengthW(h) > 0
    {
        let ids = &mut *(param.0 as *mut HashSet<u32>);
        ids.insert(pid(h));
    }
    BOOL(1)
}

impl Usage {
    fn file() -> PathBuf {
        store::data_dir().join("usage.tsv")
    }
    fn read(&mut self, data: &str, today: i64) {
        for line in data.lines() {
            if line == "paused" {
                self.paused = true;
                continue;
            }
            let mut parts = line.split('\t');
            let (Some(d), Some(a), Some(b), Some(name)) = (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let (Ok(day), Ok(fg), Ok(bg)) = (d.parse::<i64>(), a.parse::<u64>(), b.parse::<u64>()) else {
                continue;
            };
            if (today - 29..=today).contains(&day)
                && !name.is_empty()
                && name.len() < 1024
                && fg <= 86400
                && bg <= 86400
            {
                self.days.insert((day, name.to_owned()), [fg, bg]);
            }
        }
    }
    pub fn flush(&mut self) {
        if !self.enabled || !self.dirty {
            return;
        }
        use std::fmt::Write;
        let mut data = if self.paused {
            "paused\n".to_owned()
        } else {
            String::new()
        };
        for ((day, name), [fg, bg]) in &self.days {
            let _ = writeln!(data, "{day}\t{fg}\t{bg}\t{name}");
        }
        let path = Self::file();
        let tmp = path.with_extension("tmp");
        self.failed = fs::write(&tmp, data).and_then(|_| fs::rename(&tmp, path)).is_err();
        self.dirty = self.failed;
    }
    fn account(&mut self, now: i64, idle: u32) {
        let Some(last) = self.last.replace(now) else { return };
        if self.paused || !(1..=12).contains(&(now - last)) {
            return;
        }
        let Some(fg) = &self.foreground else { return };
        // Split the short bounded interval at local midnight; exclude idle time.
        let stop = now - (idle.saturating_sub(300) as i64);
        if stop <= last {
            return;
        }
        let mut start = last;
        while start < stop {
            let day = start / 86400;
            let end = stop.min((day + 1) * 86400);
            let dt = (end - start) as u64;
            self.days.entry((day, fg.clone())).or_default()[0] += dt;
            for name in &self.background {
                if name != fg {
                    self.days.entry((day, name.clone())).or_default()[1] += dt;
                }
            }
            self.dirty = true;
            start = end;
        }
    }
    fn sample(&mut self, now: i64) {
        if !self.enabled || self.paused {
            return;
        }
        let idle = sys::idle_secs();
        self.account(now, idle);
        let h = unsafe { GetForegroundWindow() };
        self.foreground = if idle >= 300 || h.is_invalid() {
            None
        } else {
            process(pid(h))
        };
        if self.foreground.is_some() && (now - self.sampled).abs() >= 10 {
            self.sampled = now;
            let mut ids = HashSet::<u32>::new();
            unsafe {
                let _ = EnumWindows(Some(collect), LPARAM(&mut ids as *mut _ as isize));
            }
            self.background = ids.into_iter().filter_map(process).collect();
        }
        if (now - self.saved).abs() >= 60 {
            self.saved = now;
            let n = self.days.len();
            self.days.retain(|(day, _), _| *day >= now / 86400 - 29);
            self.dirty |= self.days.len() != n;
            self.flush();
        }
    }
    pub fn summary(&mut self, today: i64) {
        let (from, to) = match self.period {
            1 => (today - 1, today - 1),
            2 => (today - 6, today),
            3 => (today - 29, today),
            _ => (today, today),
        };
        let mut result = HashMap::<String, [u64; 2]>::new();
        self.previous_day = 0;
        self.total = 0;
        for ((day, name), [fg, bg]) in &self.days {
            if *day == today - 1 {
                self.previous_day += fg;
            }
            if (from..=to).contains(day) {
                let record = result.entry(name.clone()).or_default();
                record[0] += fg;
                record[1] += bg;
                self.total += fg;
            }
        }
        self.rows = result.into_iter().map(|(name, [fg, bg])| (name, fg, bg)).collect();
        self.rows
            .sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
        self.scroll = self.scroll.min(self.rows.len().saturating_sub(5));
    }
    pub fn finish(&mut self) {
        self.sample(crate::cal::now().0);
        self.flush();
    }
}
impl App {
    pub fn start_usage(&mut self) {
        let now = crate::cal::now().0;
        self.usage
            .read(&fs::read_to_string(Usage::file()).unwrap_or_default(), now / 86400);
        self.usage.enabled = true;
        self.usage.saved = now;
        self.usage.sample(now);
        self.usage.summary(now / 86400);
        if !self.usage.paused {
            self.set_timer(T_USAGE, 5000)
        }
    }
    pub fn usage_foreground(&mut self) {
        self.usage.sample(crate::cal::now().0)
    }
    pub(super) fn update_usage(&mut self) {
        let now = crate::cal::now().0;
        self.usage.sample(now);
        if self.expanded && self.page == Page::Usage {
            self.usage.summary(now / 86400);
            self.render()
        }
    }
    pub(super) fn toggle_usage(&mut self) {
        self.usage_foreground();
        self.usage.paused = !self.usage.paused;
        self.usage.last = None;
        self.usage.dirty = true;
        self.usage.flush();
        if self.usage.paused {
            self.kill_timer(T_USAGE)
        } else {
            self.set_timer(T_USAGE, 5000)
        }
        self.update_usage();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn usage_midnight_idle_pause_resume_and_retention() {
        let mut u = Usage::default();
        u.foreground = Some("A".into());
        u.background = HashSet::from(["A".into(), "B".into()]);
        u.account(86397, 0);
        u.account(86402, 0);
        u.summary(1);
        assert_eq!(u.total, 2);
        assert_eq!(u.rows[0].2, 0);
        assert_eq!(u.rows[1].2, 2);
        u.period = 1;
        u.summary(1);
        assert_eq!(u.total, 3);
        u.account(86407, 303);
        u.account(86412, 310);
        u.account(99000, 0);
        u.paused = true;
        u.account(99005, 0);
        u.period = 2;
        u.summary(1);
        assert_eq!(u.total, 7);
        let mut v = Usage::default();
        v.read("paused\n1\t59\t90\tA\n2\t10\t60\tB\n", 31);
        v.period = 3;
        v.summary(31);
        assert_eq!(v.total, 10);
        assert!(v.paused);
    }
}
