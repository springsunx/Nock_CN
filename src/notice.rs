//! Notch notices: bounded priority queue, coalescing, expiry and suspension.
//! Presentation never owns the clock/media state it temporarily covers.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub mod audio;
pub mod indicators;
pub mod sources;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Quiet,
    Feedback,
    Important,
    Reminder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Volume,
    Brightness,
    Microphone,
    MicrophoneUse,
    CapsLock,
    NumLock,
    ScrollLock,
    Clipboard,
    Screenshot,
    Battery,
    Break,
    Water,
    Eyes,
    Focus,
    Meeting(i64),
    Error,
    Preview,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open(String),
    Reveal(String),
    Focus,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub key: Key,
    pub title: String,
    pub detail: String,
    pub glyph: char,
    pub level: Option<u8>,
    pub muted: bool,
    pub swatch: Option<[f32; 3]>,
    pub action: Option<Action>,
    pub meeting: Option<i64>,
    pub priority: Priority,
    pub duration: Duration,
    pub expires: Instant,
}

impl Notice {
    pub fn new(
        key: Key,
        title: impl Into<String>,
        glyph: char,
        priority: Priority,
        now: Instant,
    ) -> Self {
        let keep = priority >= Priority::Important;
        Self {
            key,
            title: title.into(),
            detail: String::new(),
            glyph,
            level: None,
            muted: false,
            swatch: None,
            action: None,
            meeting: None,
            priority,
            duration: Duration::from_secs(if keep { 8 } else { 2 }),
            expires: now + Duration::from_secs(if keep { 15 * 60 } else { 5 }),
        }
    }
    pub fn keeps(&self) -> bool {
        self.priority >= Priority::Important
    }
    pub fn tall(&self) -> bool {
        self.level.is_none() && (!self.detail.is_empty() || self.meeting.is_some())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub volume: bool,
    pub brightness: bool,
    pub microphone: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
    pub scroll_lock: bool,
    pub pinned: indicators::Preferences,
    pub duration_ms: u16,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: true,
            brightness: true,
            microphone: true,
            caps_lock: true,
            num_lock: false,
            scroll_lock: false,
            pinned: indicators::Preferences::default(),
            duration_ms: 1800,
        }
    }
}

struct Waiting {
    notice: Notice,
    remaining: Duration,
}
pub struct Showing {
    pub notice: Notice,
    pub since: Instant,
    pub until: Instant,
}

#[derive(Default)]
pub struct Queue {
    showing: Option<Showing>,
    waiting: VecDeque<Waiting>,
    held: bool,
    pub revision: u64,
}

const CAPACITY: usize = 16;
impl Queue {
    pub fn current(&self, now: Instant) -> Option<&Showing> {
        self.showing
            .as_ref()
            .filter(|s| s.until > now && s.notice.expires > now)
    }
    fn retain(&mut self, now: Instant) {
        self.waiting
            .retain(|w| w.notice.expires > now && !w.remaining.is_zero());
    }
    fn enqueue(&mut self, entry: Waiting) {
        if self.waiting.len() == CAPACITY {
            let (at, old) = self
                .waiting
                .iter()
                .enumerate()
                .min_by_key(|(_, w)| w.notice.priority)
                .unwrap();
            if old.notice.priority > entry.notice.priority {
                return;
            }
            self.waiting.remove(at);
        }
        self.waiting.push_back(entry);
    }
    pub fn advance(&mut self, now: Instant) {
        self.retain(now);
        if self.showing.is_some() && self.current(now).is_none() {
            self.showing = None;
            self.revision += 1;
        }
        if self.held || self.showing.is_some() || self.waiting.is_empty() {
            return;
        }
        // First of the highest priority: equal-priority reminders stay FIFO.
        let priority = self
            .waiting
            .iter()
            .map(|w| w.notice.priority)
            .max()
            .unwrap();
        let at = self
            .waiting
            .iter()
            .position(|w| w.notice.priority == priority)
            .unwrap();
        let entry = self.waiting.remove(at).unwrap();
        self.showing = Some(Showing {
            until: (now + entry.remaining).min(entry.notice.expires),
            since: now,
            notice: entry.notice,
        });
        self.revision += 1;
    }
    pub fn hold(&mut self, held: bool, now: Instant) {
        self.advance(now);
        if held == self.held {
            return;
        }
        self.held = held;
        if held {
            if let Some(s) = self.showing.take() {
                if s.notice.keeps() {
                    self.enqueue(Waiting {
                        remaining: s.until.saturating_duration_since(now),
                        notice: s.notice,
                    });
                }
                self.revision += 1;
            }
            self.waiting.retain(|w| w.notice.keeps());
        }
        self.advance(now);
    }
    pub fn push(&mut self, notice: Notice, now: Instant) {
        self.advance(now);
        if notice.expires <= now || (self.held && !notice.keeps()) {
            return;
        }
        if let Some(s) = self.showing.as_mut().filter(|s| s.notice.key == notice.key) {
            *s = Showing {
                until: (now + notice.duration).min(notice.expires),
                since: now,
                notice,
            };
            self.revision += 1;
            return;
        }
        if let Some(w) = self.waiting.iter_mut().find(|w| w.notice.key == notice.key) {
            *w = Waiting {
                remaining: notice.duration,
                notice,
            };
            return;
        }
        if self
            .showing
            .as_ref()
            .is_some_and(|s| notice.priority > s.notice.priority)
        {
            let s = self.showing.take().unwrap();
            if s.notice.keeps() {
                self.enqueue(Waiting {
                    remaining: s.until.saturating_duration_since(now),
                    notice: s.notice,
                });
            }
            self.revision += 1;
        }
        self.enqueue(Waiting {
            remaining: notice.duration,
            notice,
        });
        self.advance(now);
    }
    pub fn dismiss(&mut self, now: Instant) -> Option<Notice> {
        // Never execute the action of a new notice the user has not seen yet.
        if self.current(now).is_none() {
            self.advance(now);
            return None;
        }
        let shown = self.showing.take()?;
        self.revision += 1;
        self.advance(now);
        Some(shown.notice)
    }
    pub fn deadline(&self) -> Option<Instant> {
        if self.held {
            return None;
        }
        self.showing.as_ref().map(|s| s.until.min(s.notice.expires))
    }
    pub fn remove_system(&mut self) {
        let system = |k: &Key| {
            matches!(
                k,
                Key::Volume
                    | Key::Brightness
                    | Key::Microphone
                    | Key::MicrophoneUse
                    | Key::CapsLock
                    | Key::NumLock
                    | Key::ScrollLock
            )
        };
        self.waiting.retain(|w| !system(&w.notice.key));
        if self.showing.as_ref().is_some_and(|s| system(&s.notice.key)) {
            self.showing = None;
            self.revision += 1;
        }
    }
    pub fn cancel(&mut self, key: &Key) {
        self.waiting.retain(|w| &w.notice.key != key);
        if self.showing.as_ref().is_some_and(|s| &s.notice.key == key) {
            self.showing = None;
            self.revision += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn notice(key: Key, p: Priority, now: Instant) -> Notice {
        Notice::new(key, "提示", '!', p, now)
    }
    #[test]
    fn volume_bursts_coalesce_and_reminders_preempt_without_losing_actions() {
        let now = Instant::now();
        let mut q = Queue::default();
        for n in 0..100 {
            let mut v = notice(Key::Volume, Priority::Feedback, now);
            v.level = Some(n);
            q.push(v, now);
        }
        assert_eq!(q.current(now).unwrap().notice.level, Some(99));
        assert!(q.waiting.is_empty());
        let mut meeting = notice(Key::Meeting(1), Priority::Reminder, now);
        meeting.action = Some(Action::Open("https://example.com/meeting".into()));
        q.push(meeting, now);
        q.push(notice(Key::Clipboard, Priority::Quiet, now), now);
        assert_eq!(
            q.dismiss(now).unwrap().action,
            Some(Action::Open("https://example.com/meeting".into()))
        );
        assert_eq!(q.current(now).unwrap().notice.key, Key::Clipboard);
    }
    #[test]
    fn distinct_reminders_are_fifo_and_interrupted_important_notices_resume() {
        let now = Instant::now();
        let mut q = Queue::default();
        q.push(notice(Key::Battery, Priority::Important, now), now);
        q.push(
            notice(Key::Meeting(1), Priority::Reminder, now),
            now + Duration::from_secs(1),
        );
        q.push(
            notice(Key::Meeting(2), Priority::Reminder, now),
            now + Duration::from_secs(1),
        );
        assert_eq!(
            q.dismiss(now + Duration::from_secs(2)).unwrap().key,
            Key::Meeting(1)
        );
        assert_eq!(
            q.dismiss(now + Duration::from_secs(2)).unwrap().key,
            Key::Meeting(2)
        );
        assert_eq!(
            q.current(now + Duration::from_secs(2)).unwrap().notice.key,
            Key::Battery
        );
        assert_eq!(q.deadline().unwrap(), now + Duration::from_secs(9));
    }
    #[test]
    fn fullscreen_or_editing_holds_reminders_but_discards_transient_state() {
        let now = Instant::now();
        let mut q = Queue::default();
        q.push(notice(Key::Meeting(2), Priority::Reminder, now), now);
        q.hold(true, now + Duration::from_secs(1));
        q.push(notice(Key::Volume, Priority::Feedback, now), now);
        q.push(
            notice(Key::Meeting(3), Priority::Reminder, now),
            now,
        );
        assert!(q.current(now).is_none());
        assert!(q.deadline().is_none());
        q.hold(false, now + Duration::from_secs(20));
        assert!(q
            .current(now + Duration::from_secs(20))
            .unwrap()
            .notice
            .keeps());
        assert!(q.waiting.iter().all(|w| w.notice.keeps()));
        q.hold(true, now + Duration::from_secs(21));
        q.hold(false, now + Duration::from_secs(2000));
        assert!(q.current(now + Duration::from_secs(2000)).is_none());
    }
    #[test]
    fn delayed_dispatch_drops_stale_feedback_and_queue_is_bounded() {
        let now = Instant::now();
        let mut q = Queue::default();
        q.push(notice(Key::Meeting(1), Priority::Reminder, now), now);
        q.push(notice(Key::Brightness, Priority::Feedback, now), now);
        q.advance(now + Duration::from_secs(30));
        assert!(q.current(now + Duration::from_secs(30)).is_none());
        for id in 0..100 {
            q.push(
                notice(Key::Meeting(id), Priority::Reminder, now),
                now,
            );
        }
        assert!(q.waiting.len() <= CAPACITY);
    }
    #[test]
    fn recovered_conditions_cancel_queued_warnings_and_expired_clicks_do_not_open_new_items() {
        let now = Instant::now();
        let mut q = Queue::default();
        q.push(notice(Key::Meeting(1), Priority::Reminder, now), now);
        q.push(notice(Key::Battery, Priority::Important, now), now);
        q.cancel(&Key::Battery);
        assert!(q.dismiss(now + Duration::from_secs(20)).is_none());
        assert!(q.current(now + Duration::from_secs(20)).is_none());
    }
}
