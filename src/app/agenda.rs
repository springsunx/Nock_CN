use super::*;
use crate::extras::Schedule;
use std::time::Duration;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::UI::Input::*;

// The asynchronous audio buffer must stay alive until playback ends.
fn chime() -> &'static [u8] {
    static SOUND_DATA: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    SOUND_DATA.get_or_init(|| {
        let rate = 16000u32;
        let count = rate / 2;
        let mut buf = Vec::with_capacity(44 + count as usize * 2);
        buf.extend(b"RIFF");
        buf.extend((36 + count * 2).to_le_bytes());
        buf.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        buf.extend(rate.to_le_bytes());
        buf.extend((rate * 2).to_le_bytes());
        buf.extend(b"\x02\0\x10\0data");
        buf.extend((count * 2).to_le_bytes());
        for i in 0..count {
            let t = i as f32 / rate as f32;
            let (t, hz) = if t < 0.23 { (t, 740.) } else { (t - 0.23, 988.) };
            let envelope = (t * 100.).min(1.) * (1. - t / 0.22).max(0.).powi(2);
            let value = (t * std::f32::consts::TAU * hz).sin() * envelope * 8000.;
            buf.extend((value as i16).to_le_bytes());
        }
        buf
    })
}

#[derive(Default)]
pub struct Draft {
    pub index: Option<usize>,
    pub scheduled: bool,
    pub schedule: Schedule,
    pub error: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agenda {
    Save,
    Cancel,
    Toggle,
    Date,
    Repeat(u8),
    Day(u8),
    Time(u16),
    Start(u32),
    Custom,
    Field(usize),
    Confirm,
    Back,
    Pause,
    Reset,
    Stop,
}

/// Quick date presets in the todo editor: "1 天后" through "7 天后".
pub const QUICK_DAYS: [u8; 7] = [1, 2, 3, 4, 5, 6, 7];
/// Fixed clock times offered beside the quick dates (minutes since midnight).
pub const FIXED_TIMES: [u16; 5] = [9 * 60, 10 * 60, 12 * 60, 18 * 60, 21 * 60];
const DEFAULT_TIME_MIN: u16 = 10 * 60;

fn local_day(t: i64) -> i64 {
    t.div_euclid(86400)
}

fn local_minute(t: i64) -> i64 {
    t.rem_euclid(86400) / 60
}

/// Date `day_offset` calendar days after today, keeping the current time-of-day
/// (or 10:00 when no reminder time is set yet).
pub(crate) fn quick_due(now: i64, day_offset: u8, current_due: i64) -> i64 {
    let mins = if current_due > 0 { local_minute(current_due) } else { DEFAULT_TIME_MIN as i64 };
    (local_day(now) + day_offset as i64) * 86400 + mins * 60
}

/// Keep the selected date and set a fixed clock time. Without a date yet, start tomorrow.
pub(crate) fn fixed_time_due(now: i64, minutes: u16, current_due: i64) -> i64 {
    let day = if current_due > 0 { local_day(current_due) } else { local_day(now) + 1 };
    day * 86400 + minutes as i64 * 60
}
#[derive(Default)]
pub struct Countdown {
    pub left: Duration,
    pub since: Option<Instant>,
    pub editing: Option<usize>,
    pub fields: [u32; 3],
    pub alarm: Option<Instant>,
    pub(super) dismiss_click: Option<Instant>,
    pub(super) fresh: bool,
    pub(super) registered: bool,
    pub(super) idle_at: u32,
}
impl Countdown {
    pub fn active(&self) -> bool {
        !self.left.is_zero()
    }
    pub fn remaining(&self) -> Duration {
        self.left
            .saturating_sub(self.since.map_or(Duration::ZERO, |t| t.elapsed()))
    }
    pub fn label(&self) -> String {
        let s = self.remaining().as_millis().div_ceil(1000);
        if s >= 3600 {
            format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
        } else {
            format!("{:02}:{:02}", s / 60, s % 60)
        }
    }
    fn seconds(&self) -> u32 {
        self.fields[0] * 3600 + self.fields[1] * 60 + self.fields[2]
    }
    pub fn input(&mut self, c: u16) {
        let Some(i) = self.editing else { return };
        if c == 8 {
            self.fields[i] /= 10;
            self.fresh = false
        }
        if (48..=57).contains(&c) {
            let digit = (c - 48) as u32;
            let next = if self.fresh { digit } else { self.fields[i] * 10 + digit };
            self.fields[i] = if next > if i == 0 { 99 } else { 59 } {
                digit
            } else {
                next
            };
            self.fresh = !self.fresh;
            if self.fresh && i < 2 {
                self.editing = Some(i + 1);
            }
        }
    }
}
fn listen(hwnd: HWND, on: bool) -> bool {
    let devices = [2, 6].map(|usage| RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: usage,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    });
    unsafe { RegisterRawInputDevices(&devices, size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}
fn input_action(raw: &RAWINPUT) -> bool {
    unsafe {
        match raw.header.dwType {
            1 => raw.data.keyboard.Flags & 1 == 0,
            0 => raw.data.mouse.Anonymous.Anonymous.usButtonFlags & 0x0d55 != 0,
            _ => false,
        }
    }
}
pub(super) const CLOCK: usize = 30;
pub(super) const SOUND: usize = 31;
impl App {
    pub(crate) fn alarm_input(&mut self, lp: LPARAM) {
        if self.clock.alarm.is_none() {
            return;
        }
        let mut raw = RAWINPUT::default();
        let mut n = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lp.0 as _),
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast()),
                &mut n,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read != u32::MAX && input_action(&raw) {
            if raw.header.dwType == 0 && unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags & 1 != 0 } {
                self.clock.dismiss_click = Some(Instant::now());
            }
            self.stop_alarm()
        }
    }
    pub(crate) fn stop_alarm(&mut self) {
        if self.clock.alarm.take().is_none() {
            return;
        }
        self.kill_timer(CLOCK);
        self.kill_timer(SOUND);
        if self.cfg.countdown_sound {
            unsafe {
                let _ = PlaySoundW(windows::core::PCWSTR::null(), None, SND_ASYNC);
            }
        }
        if self.clock.registered {
            listen(self.hwnd, false);
            self.clock.registered = false;
        }
        self.retarget();
        self.sync_timers();
        self.on_foreground();
        self.render();
    }
    pub(super) fn clock_tick(&mut self, id: usize) {
        if let Some(at) = self.clock.alarm {
            if at.elapsed() >= Duration::from_secs(60)
                || (!self.clock.registered && sys::idle_secs() < self.clock.idle_at)
            {
                self.stop_alarm();
            } else if id == SOUND {
                self.ring_once()
            }
            return;
        }
        if id == SOUND {
            return;
        }
        if self.clock.since.is_none() {
            self.kill_timer(CLOCK);
            return;
        }
        let duration = self.clock.remaining();
        if duration.is_zero() {
            self.clock.left = Duration::ZERO;
            self.clock.since = None;
            self.clock.alarm = Some(Instant::now());
            self.clock.idle_at = sys::idle_secs();
            self.clock.registered = listen(self.hwnd, true);
            self.set_timer(CLOCK, 250);
            self.set_timer(SOUND, 2000);
            self.ring_once();
            self.retarget();
            self.sync_timers();
            self.on_foreground();
        } else {
            self.set_timer(
                CLOCK,
                ((duration.as_millis().saturating_sub(1) % 1000) + 1).max(15) as u32,
            );
        }
        if !self.expanded || self.page == Page::Todo || self.clock.alarm.is_some() {
            self.render()
        }
    }
    fn ring_once(&self) {
        if self.cfg.countdown_sound {
            unsafe {
                let data = windows::core::PCWSTR(chime().as_ptr().cast());
                if !PlaySoundW(data, None, SND_ASYNC | SND_MEMORY | SND_NODEFAULT).as_bool() {
                    let _ = MessageBeep(MB_ICONASTERISK);
                }
            }
        }
    }
    fn clock_start(&mut self, s: u32) {
        if s == 0 {
            return;
        }
        self.stop_alarm();
        self.clock.editing = None;
        self.clock.left = Duration::from_secs(s as u64);
        self.clock.since = Some(Instant::now());
        self.set_timer(CLOCK, 1000);
        self.retarget();
        self.sync_timers();
    }
    pub(super) fn agenda(&mut self, act: Agenda) {
        use Agenda::*;
        match act {
            Save | Cancel => self.finish_entry(act == Save, true),
            Toggle => {
                self.draft.scheduled = !self.draft.scheduled;
                self.draft.error = None;
                if self.draft.scheduled && self.draft.schedule.due == 0 {
                    // Default to tomorrow at the fixed 10:00 slot, not now + 1 hour.
                    self.draft.schedule.due = quick_due(crate::cal::now().0, 1, 0);
                }
            }
            Repeat(n) => {
                self.draft.schedule.repeat = n;
                self.draft.error = None;
            }
            Day(n) => {
                self.draft.schedule.due = quick_due(crate::cal::now().0, n, self.draft.schedule.due);
                self.draft.error = None;
            }
            Time(minutes) => {
                self.draft.schedule.due = fixed_time_due(crate::cal::now().0, minutes, self.draft.schedule.due);
                self.draft.error = None;
            }
            Date => {
                self.modal_open = true;
                let value = crate::forms::pick_time(self.hwnd, &self.draft.schedule.datetime());
                self.modal_open = false;
                self.mouse_down = false;
                if let Some(s) = value.and_then(|s| Schedule::parse(&s, 0, crate::cal::now().0)) {
                    self.draft.schedule.due = s.due;
                    self.draft.error = None;
                }
                unsafe {
                    let _ = SetForegroundWindow(self.hwnd);
                }
            }
            Start(s) => self.clock_start(s),
            Custom | Field(_) => {
                if !self.is_entering() {
                    self.focus_panel();
                }
                self.clock.editing = Some(if let Field(i) = act { i } else { 1 });
                self.clock.fresh = true;
            }
            Confirm | Back => {
                let s = self.clock.seconds();
                if act == Confirm && s == 0 {
                    return;
                }
                self.clock.editing = None;
                if !self.is_entering() {
                    self.release_panel_focus(false)
                }
                if act == Confirm {
                    self.clock_start(s)
                }
            }
            Pause => {
                if self.clock.since.is_some() {
                    let left = self.clock.remaining();
                    if left.is_zero() {
                        self.clock_tick(CLOCK);
                        return;
                    }
                    self.clock.left = left;
                    self.clock.since = None;
                    self.kill_timer(CLOCK);
                } else if self.clock.active() {
                    self.clock.since = Some(Instant::now());
                    self.clock_tick(CLOCK)
                }
            }
            Reset => {
                self.kill_timer(CLOCK);
                self.clock.since = None;
                self.clock.left = Duration::ZERO;
                self.retarget();
                self.sync_timers();
            }
            Stop => self.stop_alarm(),
        }
        self.render();
    }
    pub(super) fn begin_todo(&mut self, index: Option<usize>, timed: bool) {
        if self.is_entering() {
            return;
        }
        self.clock.editing = None;
        self.start_entry();
        let schedule = index
            .and_then(|i| self.todos.get(i))
            .map(|t| {
                self.entering = Some(t.text.encode_utf16().collect());
                t.schedule
            })
            .unwrap_or_default();
        self.draft = Draft {
            index,
            schedule,
            scheduled: schedule.due > 0,
            error: None,
        };
        if timed && !self.draft.scheduled {
            self.agenda(Agenda::Toggle)
        }
        self.render();
    }
    pub(super) fn save_todo(&mut self) -> bool {
        let text = String::from_utf16_lossy(self.entering.as_deref().unwrap_or_default())
            .trim()
            .to_string();
        let d = &mut self.draft;
        if text.is_empty() {
            d.error = Some("请输入待办内容");
            return false;
        }
        let now = crate::cal::now().0;
        let mut schedule = Schedule::default();
        if d.scheduled {
            let Some(s) = Schedule::parse(&d.schedule.datetime(), d.schedule.repeat, now) else {
                d.error = Some("请选择提醒时间");
                return false;
            };
            let old = d.index.and_then(|i| self.todos.get(i)).map(|t| t.schedule);
            if let Some(prev) = old.filter(|p| p.due == s.due && p.repeat == s.repeat) {
                schedule = prev
            } else if s.due <= now {
                d.error = Some("请选择未来的时间");
                return false;
            } else {
                schedule = s
            }
        }
        if let Some(i) = d.index {
            if let Some(t) = self.todos.get_mut(i) {
                t.done &= t.schedule == schedule;
                t.text = text;
                t.schedule = schedule;
            }
        } else {
            self.todos.push(Todo {
                text,
                schedule,
                done: false,
            });
            self.todo_row = self.todos.iter().filter(|t| !t.done).count().saturating_sub(TODO_ROWS);
        }
        store::save_todos(&self.todos);
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn countdown_fields_and_input() {
        assert_eq!(chime().len(), 16044);
        let mut c = Countdown {
            editing: Some(0),
            fresh: true,
            ..Default::default()
        };
        for b in b"010203" {
            c.input(*b as u16)
        }
        assert_eq!(c.seconds(), 3723);
        c.left = Duration::from_millis(3722010);
        assert_eq!(c.label(), "01:02:03");
        let mut raw = RAWINPUT::default();
        assert!(!input_action(&raw));
        raw.data.mouse.Anonymous.Anonymous.usButtonFlags = 0x400;
        assert!(input_action(&raw));
        raw.header.dwType = 1;
        assert!(input_action(&raw));
    }

    #[test]
    fn quick_days_and_fixed_times_ignore_the_current_clock() {
        let day = |y, m, d| crate::cal::days_from_civil(y, m, d);
        let now = day(2026, 12, 16) * 86400 + 16 * 3600 + 31 * 60;
        let tomorrow = quick_due(now, 1, 0);
        assert_eq!(tomorrow, day(2026, 12, 17) * 86400 + 10 * 3600);
        let week = quick_due(now, 7, tomorrow);
        assert_eq!(week, day(2026, 12, 23) * 86400 + 10 * 3600);
        let morning = fixed_time_due(now, 9 * 60, week);
        assert_eq!(morning, day(2026, 12, 23) * 86400 + 9 * 3600);
        let evening = fixed_time_due(now, 18 * 60, 0);
        assert_eq!(evening, day(2026, 12, 17) * 86400 + 18 * 3600);
    }
}
