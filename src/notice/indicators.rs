//! Persistent states are derived from live inputs, never from queued notices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Caps,
    NumOff,
    Scroll,
    SpeakerMuted,
    MicMuted,
    Recording,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub caps: bool,
    pub num_off: bool,
    pub scroll: bool,
    pub speaker_muted: bool,
    pub mic_muted: bool,
    pub recording: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            caps: true,
            num_off: false,
            scroll: false,
            speaker_muted: true,
            mic_muted: false,
            recording: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Locks {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Strip {
    pub icons: [Option<Icon>; 3],
    pub extra: u8,
}

impl Strip {
    pub const STEP: f32 = 20.;

    pub fn width(self) -> f32 {
        (self.icons.iter().flatten().count() + usize::from(self.extra > 0)) as f32 * Self::STEP
    }
}

impl Preferences {
    pub fn enabled(mut self, icon: Icon) -> bool {
        *self.setting(icon)
    }

    pub fn setting(&mut self, icon: Icon) -> &mut bool {
        match icon {
            Icon::Caps => &mut self.caps,
            Icon::NumOff => &mut self.num_off,
            Icon::Scroll => &mut self.scroll,
            Icon::SpeakerMuted => &mut self.speaker_muted,
            Icon::MicMuted => &mut self.mic_muted,
            Icon::Recording => &mut self.recording,
        }
    }

    pub fn strip(self, locks: Option<Locks>, speaker_muted: bool, mic_muted: bool, recording: bool) -> Strip {
        let active = self.recording && recording;
        let mic = if mic_muted && (self.mic_muted || active) {
            Some(Icon::MicMuted)
        } else {
            active.then_some(Icon::Recording)
        };
        let mut strip = Strip::default();
        let mut slots = strip.icons.iter_mut();
        for icon in [
            (self.caps && locks.is_some_and(|l| l.caps)).then_some(Icon::Caps),
            (self.num_off && locks.is_some_and(|l| !l.num)).then_some(Icon::NumOff),
            (self.scroll && locks.is_some_and(|l| l.scroll)).then_some(Icon::Scroll),
            (self.speaker_muted && speaker_muted).then_some(Icon::SpeakerMuted),
            mic,
        ].into_iter().flatten() {
            if let Some(slot) = slots.next() {
                *slot = Some(icon);
            } else {
                strip.extra += 1;
            }
        }
        strip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOCKED: Locks = Locks { caps: true, num: false, scroll: true };
    #[test]
    fn defaults_and_microphone_share_one_slot() {
        let prefs = Preferences::default();
        assert_eq!(prefs.strip(None, false, true, false).width(), 0.);
        let strip = prefs.strip(Some(LOCKED), true, false, true);
        assert_eq!(strip.icons, [Some(Icon::Caps), Some(Icon::SpeakerMuted), Some(Icon::Recording)]);
        assert_eq!(strip.width(), 60.);
        assert_eq!(prefs.strip(None, false, true, true).icons, [Some(Icon::MicMuted), None, None]);
    }
    #[test]
    fn lock_polarity_order_and_overflow() {
        let prefs = Preferences { num_off: true, scroll: true, mic_muted: true, ..Default::default() };
        let strip = prefs.strip(Some(LOCKED), true, true, true);
        assert_eq!(strip.icons, [Some(Icon::Caps), Some(Icon::NumOff), Some(Icon::Scroll)]);
        assert_eq!(strip.extra, 2);
        assert_eq!(strip.width(), 80.);
        let normal = Locks { caps: false, num: true, scroll: false };
        assert_eq!(prefs.strip(Some(normal), false, false, false), Strip::default());
        assert_eq!(prefs.strip(None, false, true, false).icons, [Some(Icon::MicMuted), None, None]);
    }
}
