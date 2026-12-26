//! Correlate capture start/stop with nearby output-level changes. Endpoint
//! callbacks do not identify whether a user or a recording app changed volume.
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(350);
const TRANSITION: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub level: u8,
    pub muted: bool,
}
struct Pending {
    value: Volume,
    deadline: Instant,
}
#[derive(Default)]
pub struct Feedback {
    capture: Option<bool>,
    transition_until: Option<Instant>,
    pending: Option<Pending>,
}
impl Feedback {
    pub fn capturing(&self) -> bool {
        self.capture == Some(true)
    }
    pub fn seed(&mut self, capture: bool) {
        self.capture = Some(capture);
        self.transition_until = None;
        self.pending = None;
    }
    /// Initial observation is a baseline, never a start/stop notice.
    pub fn microphone(&mut self, capture: bool, now: Instant) -> bool {
        let changed = self
            .capture
            .replace(capture)
            .is_some_and(|old| old != capture);
        if changed {
            self.transition_until = Some(now + TRANSITION);
            self.pending = None;
        }
        changed
    }
    pub fn volume(&mut self, value: Volume, now: Instant) {
        if self.transition_until.is_some_and(|until| now < until) {
            return;
        }
        // Coalesce a burst without moving its first deadline indefinitely.
        match self.pending.as_mut() {
            Some(pending) => pending.value = value,
            None => {
                self.pending = Some(Pending {
                    value,
                    deadline: now + SETTLE,
                })
            }
        }
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.deadline)
    }
    pub fn take_due(&mut self, now: Instant) -> Option<Volume> {
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            return self.pending.take().map(|p| p.value);
        }
        None
    }
    pub fn clear_volume(&mut self) {
        self.pending = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn level(level: u8) -> Volume {
        Volume {
            level,
            muted: false,
        }
    }
    #[test]
    fn recording_and_volume_callbacks_can_arrive_in_either_order() {
        let now = Instant::now();
        for volume_first in [true, false] {
            let mut f = Feedback::default();
            f.seed(false);
            if volume_first {
                f.volume(level(20), now);
            }
            assert!(f.microphone(true, now + Duration::from_millis(100)));
            if !volume_first {
                f.volume(level(20), now + Duration::from_millis(150));
            }
            assert_eq!(f.take_due(now + Duration::from_secs(1)), None);
            f.volume(level(80), now + Duration::from_secs(5));
            assert!(f.microphone(false, now + Duration::from_millis(5100)));
            f.volume(level(80), now + Duration::from_millis(5200));
            assert_eq!(f.take_due(now + Duration::from_secs(6)), None);
        }
    }
    #[test]
    fn manual_volume_changes_during_steady_recording_still_show_and_bursts_have_a_deadline() {
        let now = Instant::now();
        let mut f = Feedback::default();
        f.seed(true);
        for ms in [0, 100, 200, 300] {
            f.volume(level((ms / 10) as u8), now + Duration::from_millis(ms));
        }
        assert_eq!(f.take_due(now + Duration::from_millis(349)), None);
        assert_eq!(f.take_due(now + SETTLE), Some(level(30)));
        assert!(f.microphone(false, now + Duration::from_secs(1)));
        f.volume(level(60), now + Duration::from_secs(2));
        assert_eq!(
            f.take_due(now + Duration::from_secs(2) + SETTLE),
            Some(level(60))
        );
    }
    #[test]
    fn baselines_repeated_usage_checks_and_hidden_feedback_do_not_create_notices() {
        let now = Instant::now();
        let mut f = Feedback::default();
        assert!(!f.microphone(true, now));
        assert!(!f.microphone(true, now + Duration::from_secs(1)));
        f.volume(level(40), now);
        f.clear_volume();
        assert_eq!(f.deadline(), None);
        assert_eq!(f.take_due(now + Duration::from_secs(1)), None);
        f.volume(level(50), now);
        f.seed(false);
        assert_eq!(f.deadline(), None);
        assert!(!f.microphone(false, now));
    }
}
