//! The artwork worker owns one timer for the displayed track. Repeated
//! metadata notifications must not push back or restart its deadlines.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Rechecks {
    track: Option<u64>,
    next: Option<Instant>,
    remaining: &'static [u64],
}

impl Rechecks {
    pub fn schedule(&mut self, track: u64, skip: bool, now: Instant) {
        if self.track == Some(track) && !skip {
            return;
        }
        self.track = Some(track);
        self.remaining = if skip {
            &[200, 300, 500, 700, 1000, 1300]
        } else {
            &[700, 1500, 2500, 4000]
        };
        self.advance(now);
    }

    fn advance(&mut self, now: Instant) {
        self.next = self.remaining.split_first().map(|(&ms, rest)| {
            self.remaining = rest;
            now + Duration::from_millis(ms)
        });
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.next.map(|at| at.saturating_duration_since(now))
    }

    pub fn take_due(&mut self, now: Instant) -> Option<u64> {
        if now < self.next? {
            return None;
        }
        self.advance(now);
        self.track
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_replaces_old_deadlines_and_metadata_does_not_restart_them() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut checks = Rechecks::default();
        assert_eq!(checks.wait(t), None);
        checks.schedule(1, false, t);
        checks.schedule(2, false, at(300));
        checks.schedule(2, false, at(500));
        assert_eq!(checks.take_due(at(700)), None);
        for ms in [1000, 2500, 5000, 9000] {
            assert_eq!(checks.take_due(at(ms)), Some(2));
        }
        checks.schedule(2, false, at(9100));
        assert_eq!(checks.wait(at(9200)), None);
    }

    #[test]
    fn skip_checks_start_early_and_stop_following_a_track_change() {
        let now = Instant::now();
        let mut checks = Rechecks::default();
        checks.schedule(4, false, now);
        checks.schedule(4, true, now);
        assert_eq!(checks.wait(now), Some(Duration::from_millis(200)));
        let first = now + Duration::from_millis(200);
        assert_eq!(checks.take_due(first), Some(4));
        checks.schedule(5, false, first);
        assert_eq!(checks.take_due(first + Duration::from_millis(300)), None);
        assert_eq!(checks.take_due(first + Duration::from_millis(700)), Some(5));
    }
}
