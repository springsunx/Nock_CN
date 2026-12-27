//! Shared due-reminder policy. The countdown clock remains independent so a
//! todo alarm never pauses it or consumes its expiration.
use super::*;
use crate::extras::Schedule;
use std::collections::VecDeque;
use std::time::Duration;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::UI::Input::*;

pub(super) const TICK: usize = 37;
pub(super) const SOUND: usize = 31;
const MAX_TIME: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DueTodo {
    pub title: String,
    pub due: i64,
    pub schedule: Schedule,
}
impl DueTodo {
    fn same_occurrence(&self, other: &Self) -> bool {
        self.title == other.title && self.due == other.due
    }
    fn valid(&self, todos: &[Todo]) -> bool {
        todos
            .iter()
            .any(|todo| !todo.done && todo.text == self.title && todo.schedule == self.schedule)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Event {
    Timer,
    Todos(Vec<DueTodo>),
}
impl Event {
    fn contains(&self, item: &DueTodo) -> bool {
        matches!(self, Self::Todos(items) if items.iter().any(|old| old.same_occurrence(item)))
    }
}

// At most one pending timer and one pending todo batch. New todos cannot reset
// the visible batch's protected time, and they do not create an unbounded queue.
#[derive(Default)]
struct Queue(VecDeque<Event>);
impl Queue {
    fn push(&mut self, event: Event, current: Option<&Event>) {
        match event {
            Event::Timer => {
                if current != Some(&Event::Timer) && !self.0.contains(&Event::Timer) {
                    self.0.push_back(Event::Timer);
                }
            }
            Event::Todos(items) => {
                let mut added = Vec::new();
                for item in items {
                    if !current.is_some_and(|e| e.contains(&item))
                        && !added.iter().any(|old: &DueTodo| old.same_occurrence(&item))
                    {
                        added.push(item);
                    }
                }
                if added.is_empty() {
                    return;
                }
                if let Some(Event::Todos(waiting)) =
                    self.0.iter_mut().find(|e| matches!(e, Event::Todos(_)))
                {
                    for item in added {
                        if !waiting.iter().any(|old| old.same_occurrence(&item)) {
                            waiting.push(item);
                        }
                    }
                    waiting.sort_by_key(|item| item.due);
                } else {
                    added.sort_by_key(|item| item.due);
                    self.0.push_back(Event::Todos(added));
                }
            }
        }
    }
    fn next(&mut self, todos: &[Todo]) -> Option<Event> {
        while let Some(mut event) = self.0.pop_front() {
            if let Event::Todos(items) = &mut event {
                items.retain(|item| item.valid(todos));
                if items.is_empty() {
                    continue;
                }
            }
            return Some(event);
        }
        None
    }
    fn cancel_timer(&mut self) {
        self.0.retain(|event| *event != Event::Timer);
    }
}

#[derive(Default)]
pub struct Alarm {
    pub started: Option<Instant>,
    current: Option<Event>,
    // The active batch is immutable. Only a new event or display scale needs a layout.
    todo_label: Option<(String, f32)>,
    pending: Queue,
    pub(super) dismiss_click: Option<Instant>,
    pub(super) registered: bool,
    started_tick: u32,
    last_second: u64,
    hold_secs: u16,
    pub(super) visuals: Option<crate::alarm_visual::Visuals>,
    visual_started: Option<Instant>,
}
impl Alarm {
    fn set_current(&mut self, event: Option<Event>, gfx: &Gfx) {
        self.current = event;
        self.measure_todo(gfx);
    }

    pub(super) fn measure_todo(&mut self, gfx: &Gfx) {
        self.todo_label = match &self.current {
            Some(Event::Todos(items)) if !items.is_empty() => {
                let title = if items.len() > 1 {
                    format!("{} 项待办到期 · {}", items.len(), items[0].title)
                } else {
                    format!("待办到期 · {}", items[0].title)
                };
                let width = gfx.text_width(&title, &gfx.fonts.title).ceil() + 1.;
                Some((title, width))
            }
            _ => None,
        };
    }

    pub(super) fn notch_width(&self) -> f32 {
        // Reserve enough room for both countdown labels even for a one-letter task.
        let title_w = self.todo_label.as_ref().map_or(0., |(_, width)| *width);
        (ALARM_TEXT_X + title_w + ALARM_TEXT_GAP).clamp(166., NOTICE_MAX_CONTENT_W) + AUTO_HIDE_SPACE
    }

    pub fn is_todo(&self) -> bool {
        matches!(self.current, Some(Event::Todos(_)))
    }

    pub fn min_seconds(&self) -> u64 {
        store::countdown_hold_secs(self.hold_secs).into()
    }
    pub fn can_dismiss(&self) -> bool {
        self.started
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(self.min_seconds()))
    }
    pub fn lock_seconds(&self) -> u64 {
        self.started.map_or(0, |at| {
            Duration::from_secs(self.min_seconds())
                .saturating_sub(at.elapsed())
                .as_millis()
                .div_ceil(1000) as u64
        })
    }
    pub fn todo_text(&self) -> Option<String> {
        match &self.current {
            Some(Event::Todos(items)) => Some(
                items
                    .iter()
                    .map(|item| item.title.as_str())
                    .collect::<Vec<_>>()
                    .join("、"),
            ),
            _ => None,
        }
    }
    pub fn headline(&self) -> &str {
        self.todo_label.as_ref().map_or("计时器结束", |(title, _)| title.as_str())
    }
    pub fn glyph(&self) -> char {
        if self.is_todo() {
            '\u{E73A}'
        } else {
            '\u{E916}'
        }
    }
}
fn input_allowed(elapsed: Duration, started_tick: u32, input_tick: u32, hold_secs: u16) -> bool {
    let minimum = Duration::from_secs(store::countdown_hold_secs(hold_secs).into());
    let since_start = input_tick.wrapping_sub(started_tick);
    elapsed >= minimum
        && since_start >= minimum.as_millis() as u32
        && since_start <= MAX_TIME.as_millis() as u32
}
pub(super) fn listen(hwnd: HWND, on: bool) -> bool {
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
            0 => {
                raw.data.mouse.Anonymous.Anonymous.usButtonFlags & 0x0d55 != 0
                    || raw.data.mouse.lLastX != 0
                    || raw.data.mouse.lLastY != 0
            }
            _ => false,
        }
    }
}

impl App {
    pub(super) fn enqueue_alarm(&mut self, event: Event) {
        self.alarm.pending.push(event, self.alarm.current.as_ref());
        if self.alarm.started.is_none() {
            self.start_next_alarm();
        }
    }
    fn start_next_alarm(&mut self) -> bool {
        let Some(event) = self.alarm.pending.next(&self.todos) else {
            return false;
        };
        if let Some(visuals) = &mut self.alarm.visuals {
            visuals.restart_cursor_tint();
        } else {
            self.alarm.visuals = Some(crate::alarm_visual::Visuals::new());
            self.alarm.visual_started = Some(Instant::now());
        }
        self.alarm.set_current(Some(event), &self.gfx);
        // Each queued reminder receives a fresh protected period after setup.
        self.alarm.started = Some(Instant::now());
        self.alarm.started_tick =
            unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
        self.alarm.last_second = 0;
        self.alarm.hold_secs = store::countdown_hold_secs(self.cfg.countdown_hold_secs);
        if !self.alarm.registered {
            self.alarm.registered = listen(self.hwnd, true);
        }
        self.set_timer(TICK, 33);
        self.set_timer(SOUND, 2000);
        self.ring_once();
        self.retarget();
        self.sync_timers();
        self.on_foreground();
        self.render();
        true
    }
    pub(crate) fn alarm_input(&mut self, lp: LPARAM) {
        if self.alarm.started.is_none() {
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
        if read != u32::MAX
            && read >= size_of::<RAWINPUTHEADER>() as u32
            && input_action(&raw)
            && self.alarm.started.is_some_and(|at| {
                input_allowed(
                    at.elapsed(),
                    self.alarm.started_tick,
                    unsafe { GetMessageTime() } as u32,
                    self.alarm.hold_secs,
                )
            })
        {
            if raw.header.dwType == 0
                && unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags & 1 != 0 }
            {
                self.alarm.dismiss_click = Some(Instant::now());
            }
            self.stop_alarm();
        }
    }
    pub(crate) fn dismiss_alarm(&mut self) {
        if self.alarm.can_dismiss() {
            self.stop_alarm();
        }
    }
    pub(crate) fn alarm_display_changed(&mut self) {
        if let Some(visuals) = &mut self.alarm.visuals {
            visuals.relayout();
        }
    }
    fn release_alarm_effects(&mut self) {
        self.kill_timer(TICK);
        self.kill_timer(SOUND);
        self.alarm.visuals = None;
        self.alarm.visual_started = None;
        unsafe {
            let _ = PlaySoundW(windows::core::PCWSTR::null(), None, SND_ASYNC);
        }
        if self.alarm.registered {
            listen(self.hwnd, false);
            self.alarm.registered = false;
            if let Some(source) = &self.notice_sources {
                source.restore_keyboard();
            }
        }
    }
    pub(crate) fn clear_alarm_effects(&mut self) {
        // Shutdown discards the queue; never starts a new reminder while exiting.
        self.alarm.started = None;
        self.alarm.set_current(None, &self.gfx);
        self.alarm.pending.0.clear();
        self.release_alarm_effects();
    }
    pub(crate) fn stop_alarm(&mut self) {
        if self.alarm.started.take().is_none() {
            return;
        }
        self.alarm.set_current(None, &self.gfx);
        // Consecutive batches keep the edge flow continuous; each gets a fresh
        // cursor recovery timeout and protected period.
        if self.start_next_alarm() {
            return;
        }
        self.release_alarm_effects();
        self.retarget();
        self.sync_timers();
        self.on_foreground();
        self.render();
    }
    pub(super) fn cancel_timer_alarm(&mut self) {
        self.alarm.pending.cancel_timer();
        if self.alarm.current == Some(Event::Timer) {
            self.stop_alarm();
        }
    }
    pub(super) fn alarm_tick(&mut self, id: usize) {
        let Some(at) = self.alarm.started else {
            return;
        };
        let elapsed = at.elapsed();
        if elapsed >= MAX_TIME
            || sys::last_input_tick().is_some_and(|input| {
                input_allowed(
                    elapsed,
                    self.alarm.started_tick,
                    input,
                    self.alarm.hold_secs,
                )
            })
        {
            self.stop_alarm();
            return;
        }
        if let Some(visuals) = &mut self.alarm.visuals {
            visuals.tick(self.alarm.visual_started.map_or(elapsed, |at| at.elapsed()));
        }
        if id == SOUND {
            self.ring_once();
        }
        if elapsed.as_secs() != self.alarm.last_second {
            self.alarm.last_second = elapsed.as_secs();
            self.render();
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
}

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
            let (t, hz) = if t < 0.23 {
                (t, 740.)
            } else {
                (t - 0.23, 988.)
            };
            let envelope = (t * 100.).min(1.) * (1. - t / 0.22).max(0.).powi(2);
            let value = (t * std::f32::consts::TAU * hz).sin() * envelope * 8000.;
            buf.extend((value as i16).to_le_bytes());
        }
        buf
    })
}

#[cfg(test)]
mod tests;
