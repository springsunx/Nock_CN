//! UI bridge for the notice scheduler. Never captures a saved media/clock view.
use super::*;
use crate::notice::{Action as NoticeAction, Key, Notice, Priority};

pub(super) const TIMER: usize = 36;

impl App {
    pub(crate) fn recording(&self) -> bool {
        self.audio_feedback.capturing()
    }

    pub(crate) fn indicators(&self) -> crate::notice::indicators::Strip {
        // The legacy smart call pill already draws a microphone with its mute state.
        let call_pill = !self.expanded && self.call_since.is_some()
            && !self.timer_running() && !self.clock.active();
        self.cfg.notices.pinned.strip(
            self.notice_sources.as_ref().and_then(|s| s.locks),
            self.has_volume && self.muted,
            self.mic_muted && !call_pill,
            self.audio_feedback.capturing(),
        )
    }

    fn seed_notice_audio(&mut self) {
        self.read_volume();
        self.mic_muted = sys::mic_muted();
        let in_use = self.watches_recording() && sys::mic_in_use();
        self.audio_feedback.seed(in_use);
        self.apply_microphone_usage(in_use, Instant::now());
    }

    pub(super) fn watches_recording(&self) -> bool {
        self.cfg.smart || self.cfg.notices.microphone || self.cfg.notices.pinned.recording
    }

    pub fn notice(&self) -> Option<&crate::notice::Showing> {
        self.notices.current(Instant::now())
    }
    pub(crate) fn sync_notice_sources(&mut self) {
        self.notice_sources = None;
        self.notices.remove_system();
        self.notice_sources = Some(crate::notice::sources::Sources::new(
            self.hwnd,
            self.cfg.notices,
        ));
        // Alarm input shares the process's raw-keyboard registration.
        if self.alarm.registered {
            self.alarm.registered = alarms::listen(self.hwnd, true);
        }
        self.seed_notice_audio();
        self.refresh_notices();
        self.retarget();
    }
    pub(super) fn refresh_notices(&mut self) {
        let before = self.notices.revision;
        let now = Instant::now();
        let held = self.expanded
            || self.hidden
            || self.fade_to == 0.0
            || self.capturing()
            || self.modal_open
            || self.is_entering()
            || self.launcher_open()
            || self.alarm.started.is_some();
        self.notices.hold(held, now);
        self.notices.advance(now);
        if held {
            self.audio_feedback.clear_volume();
        }
        if !self.expanded {
            let height = if self.alarm.started.is_some() || self.notice().is_some_and(|s| s.notice.tall()) {
                TALL_NOTICE_H
            } else {
                self.col_h()
            };
            self.collapsed_height = self.collapsed_height.max(height);
            if self.sh.x <= height + 0.5 {
                self.collapsed_height = height;
            }
        }
        let deadline = self
            .notices
            .deadline()
            .into_iter()
            .chain(self.audio_feedback.deadline())
            .min();
        if let Some(deadline) = deadline {
            self.set_timer(
                TIMER,
                deadline
                    .saturating_duration_since(now)
                    .as_millis()
                    .clamp(1, u32::MAX as u128) as u32,
            );
        } else {
            self.kill_timer(TIMER);
        }
        if before != self.notices.revision {
            self.retarget();
        }
    }
    pub(crate) fn push_notice(&mut self, notice: Notice) {
        self.refresh_notices();
        self.notices.push(notice, Instant::now());
        self.refresh_notices();
        self.retarget();
        self.render();
    }
    pub(super) fn notice_tick(&mut self) {
        self.kill_timer(TIMER);
        if self
            .audio_feedback
            .deadline()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            // Recheck once before presenting: capture and endpoint callbacks can
            // arrive in either order. No polling timer is kept while idle.
            self.update_call();
            self.flush_audio_feedback(Instant::now());
        }
        self.refresh_notices();
        self.retarget();
        self.render();
    }
    pub(super) fn message_notice(&self, msg: &str, secs: u64) -> Notice {
        let now = Instant::now();
        let (key, title, glyph, priority) = match msg {
            "Battery low" => (Key::Battery, "电量低", '\u{E850}', Priority::Important),
            "Take a break" => (Key::Break, "休息一下", '\u{E916}', Priority::Important),
            "Drink water" => (Key::Water, "喝水时间", '\u{E7F5}', Priority::Important),
            "Look away" => (Key::Eyes, "远眺护眼", '\u{E890}', Priority::Important),
            "Link copied" => (Key::Clipboard, "已复制链接", '\u{E71B}', Priority::Quiet),
            "Path copied" => (Key::Clipboard, "已复制路径", '\u{E838}', Priority::Quiet),
            "Colour copied" => (Key::Clipboard, "已复制颜色", '\u{E790}', Priority::Quiet),
            "Code copied" => (Key::Clipboard, "已复制验证码", '\u{E8C8}', Priority::Quiet),
            _ if msg.contains("失败") || msg.contains("未复制") || msg.contains("未发送") => {
                (Key::Error, msg, '\u{E7BA}', Priority::Important)
            }
            _ => (Key::Screenshot, msg, '\u{E722}', Priority::Feedback),
        };
        let mut notice = Notice::new(key, title, glyph, priority, now);
        notice.duration =
            std::time::Duration::from_secs(secs.clamp(1, if notice.keeps() { 12 } else { 5 }));
        if priority == Priority::Feedback {
            notice.expires = now + std::time::Duration::from_secs(6);
        }
        notice
    }
    pub(super) fn activate_notice(&mut self) -> bool {
        let Some(notice) = self.notices.dismiss(Instant::now()) else {
            return false;
        };
        self.refresh_notices();
        self.retarget();
        let Some(action) = notice.action else {
            return false;
        };
        match action {
            NoticeAction::Open(url) => {
                sys::open(&url, "");
                if let Some(start) = notice.meeting {
                    self.cal_seen = Some((start, 2));
                }
            }
            NoticeAction::Reveal(path) => sys::reveal(
                &path,
                self.cfg.reveal_tc,
                &self.cfg.tc_path,
                &self.cfg.tc_args,
            ),
            NoticeAction::Focus => {
                self.select_page(Page::Today);
                self.set_expanded(true);
            }
        }
        true
    }
    pub(crate) fn on_system_notice(&mut self) {
        use crate::notice::sources::Event;
        let Some(source) = self.notice_sources.as_ref() else {
            return;
        };
        let events = source.inbox.take();
        // A volume fade can generate dozens of endpoint callbacks. Only query
        // capture sessions at the start of a burst and again before showing it.
        if !events.is_empty() && (self.audio_feedback.deadline().is_none()
            || events.iter().any(|e| !matches!(e, Event::Volume(..)))) {
            self.update_call();
        }
        for event in events {
            match event {
                Event::Rebind => {
                    if self.expanded && self.page == Page::Controls { self.refresh_control_audio(); }
                    self.audio_feedback.clear_volume();
                    self.notices.cancel(&Key::Volume);
                    self.notices.cancel(&Key::Microphone);
                    if let Some(source) = self.notice_sources.as_mut() {
                        source.rebind();
                    }
                    self.read_volume();
                }
                Event::Volume(level, muted, _) => {
                    self.output_volume_notice(level, muted, Instant::now());
                }
                Event::Microphone(muted, _) => {
                    if self.expanded && self.page == Page::Controls { self.refresh_control_audio(); }
                    self.mic_muted = muted;
                    if self.cfg.notices.microphone {
                        self.notices.cancel(&Key::MicrophoneUse);
                        self.level_notice(
                            Key::Microphone,
                            if muted {
                                "麦克风已静音"
                            } else {
                                "麦克风已取消静音"
                            },
                            '\u{E720}',
                            None,
                            muted,
                        );
                    }
                }
            }
        }
        self.refresh_notices();
        self.retarget();
    }
    pub(crate) fn on_notice_input(&mut self, lp: LPARAM) {
        if let Some((key, on)) = self.notice_sources.as_mut().and_then(|s| s.lock_input(lp)) {
            self.lock_feedback(key, on);
        }
    }
    fn lock_feedback(&mut self, key: Key, on: bool) {
        let cfg = self.cfg.notices;
        let (enabled, title) = match key {
            Key::CapsLock => (cfg.caps_lock, if on { "大写锁定已开启" } else { "大写锁定已关闭" }),
            Key::NumLock => (cfg.num_lock, if on { "数字锁定已开启" } else { "数字锁定已关闭" }),
            Key::ScrollLock => (cfg.scroll_lock, if on { "滚动锁定已开启" } else { "滚动锁定已关闭" }),
            _ => return,
        };
        if enabled {
            self.level_notice(key, title, '\u{E765}', None, !on);
        } else {
            self.retarget();
        }
    }
    pub(crate) fn on_notice_power(&mut self, wp: WPARAM, lp: LPARAM) {
        if let Some(level) = self
            .notice_sources
            .as_mut()
            .and_then(|s| s.power_event(wp, lp))
        {
            self.brightness = Some(level as u32);
            self.level_notice(Key::Brightness, "亮度", '\u{E706}', Some(level), false);
        }
    }
    pub(crate) fn resume_notice_sources(&mut self) {
        self.notices.remove_system();
        if let Some(source) = self.notice_sources.as_mut() {
            source.resume();
        }
        self.seed_notice_audio();
        self.refresh_notices();
        self.retarget();
    }

    pub(super) fn apply_microphone_usage(&mut self, in_use: bool, now: Instant) {
        // Keep the legacy call pill only when the compact indicator is disabled.
        let on = self.cfg.smart && in_use && !self.cfg.notices.pinned.recording;
        let call_changed = on != self.call_since.is_some();
        if call_changed {
            self.call_since = on.then_some(now);
        }
        let changed = self.audio_feedback.microphone(in_use, now);
        if changed {
            // Capture transitions also matter when only the persistent icon is enabled.
            self.notices.cancel(&Key::Volume);
        }
        if changed && self.cfg.notices.microphone {
            self.notices.cancel(&Key::Microphone);
            self.level_notice(
                Key::MicrophoneUse,
                if in_use {
                    if self.mic_muted {
                        "麦克风使用中（已静音）"
                    } else {
                        "麦克风正在使用"
                    }
                } else {
                    "麦克风使用已结束"
                },
                '\u{E720}',
                None,
                self.mic_muted,
            );
        } else if call_changed || (changed && self.cfg.notices.pinned.recording) {
            self.retarget();
            self.render();
        }
    }
    fn output_volume_notice(&mut self, level: u8, muted: bool, now: Instant) {
        let mute_changed = self.muted != muted;
        // Keep actual output controls in sync even when a correlated hint is hidden.
        self.volume = level as f32 / 100.;
        self.muted = muted;
        self.has_volume = true;
        if !self.cfg.notices.volume {
            return;
        }
        if !self.watches_recording() || mute_changed {
            self.audio_feedback.clear_volume();
            self.show_output_volume(crate::notice::audio::Volume { level, muted });
        } else if self.notice().is_some_and(|s| s.notice.key == Key::MicrophoneUse) {
            // A fade can last longer than the short callback correlation window.
            // Never enqueue its tail behind the still-visible capture notice.
            self.audio_feedback.clear_volume();
        } else {
            self.audio_feedback
                .volume(crate::notice::audio::Volume { level, muted }, now);
            self.refresh_notices();
        }
    }
    fn flush_audio_feedback(&mut self, now: Instant) {
        if let Some(value) = self.audio_feedback.take_due(now) {
            self.show_output_volume(value);
        }
    }
    fn show_output_volume(&mut self, value: crate::notice::audio::Volume) {
        self.level_notice(
            Key::Volume,
            "音量",
            if value.muted { '\u{E74F}' } else { '\u{E767}' },
            Some(value.level),
            value.muted,
        );
    }
    fn level_notice(&mut self, key: Key, title: &str, glyph: char, level: Option<u8>, muted: bool) {
        let mut notice = Notice::new(key, title, glyph, Priority::Feedback, Instant::now());
        notice.level = level;
        notice.muted = muted;
        notice.duration = std::time::Duration::from_millis(self.cfg.notices.duration_ms as u64);
        self.push_notice(notice);
    }
    pub(crate) fn preview_notices(&mut self) -> bool {
        let mut notice = Notice::new(
            Key::Preview,
            "动态提示预览",
            '\u{E916}',
            Priority::Feedback,
            Instant::now(),
        );
        notice.detail = "重要提醒不会被普通反馈覆盖".into();
        notice.duration = std::time::Duration::from_millis(self.cfg.notices.duration_ms as u64);
        self.push_notice(notice);
        let shown = self.notice().is_some_and(|s| s.notice.key == Key::Preview);
        if !shown {
            self.notices.cancel(&Key::Preview);
        }
        shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    #[ignore = "requires isolated APPDATA and a hidden Windows drawing surface; uses synthetic capture/volume events without recording or changing devices"]
    fn microphone_usage_feedback_correlates_automatic_volume_changes() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").expect("isolated profile");
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let foreground = unsafe { GetForegroundWindow() };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                640,
                400,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _window = Window(hwnd);
        let mut a = App::new(hwnd, 1.).unwrap();
        a.cfg.smart = false; // The independent microphone notice must still work.
        a.cfg.notices.microphone = true;
        a.cfg.notices.volume = true;
        a.cfg.auto_hide = false;
        a.cfg.fs_hide = false;
        a.hidden = false;
        a.fade_to = 1.;
        a.volume = 0.8;
        a.muted = false;
        a.mic_muted = false;
        let now = Instant::now();
        a.audio_feedback.seed(false);
        a.output_volume_notice(20, false, now);
        assert!(a.notice().is_none());
        a.apply_microphone_usage(true, now + Duration::from_millis(100));
        assert_eq!(a.notice().unwrap().notice.key, Key::MicrophoneUse);
        assert_eq!(a.notice().unwrap().notice.title, "麦克风正在使用");
        assert!(a.call_since.is_none());
        assert!(a.audio_feedback.deadline().is_none());
        a.flush_audio_feedback(now + Duration::from_secs(1));
        assert_eq!(a.notice().unwrap().notice.key, Key::MicrophoneUse);
        assert_eq!(a.volume, 0.2);

        // A delayed step in the automatic fade must not queue a volume bar
        // behind the microphone notice.
        a.output_volume_notice(15, false, now + Duration::from_millis(850));
        a.flush_audio_feedback(now + Duration::from_millis(1250));
        assert_eq!(a.volume, 0.15);
        a.notices.dismiss(Instant::now());
        assert!(a.notice().is_none(), "late volume bar after capture started");

        // A real volume adjustment during steady capture still gets feedback.
        a.output_volume_notice(35, false, now + Duration::from_secs(2));
        a.flush_audio_feedback(now + Duration::from_millis(2350));
        assert_eq!(a.notice().unwrap().notice.key, Key::Volume);
        assert_eq!(a.notice().unwrap().notice.level, Some(35));

        a.notices.cancel(&Key::Volume);
        a.output_volume_notice(80, false, now + Duration::from_secs(5));
        a.mic_muted = true;
        a.apply_microphone_usage(false, now + Duration::from_millis(5100));
        a.flush_audio_feedback(now + Duration::from_secs(6));
        assert_eq!(a.notice().unwrap().notice.key, Key::MicrophoneUse);
        assert_eq!(a.notice().unwrap().notice.title, "麦克风使用已结束");
        assert!(a.mic_muted); // Stopping usage does not mean unmuting the device.
        assert_eq!(a.volume, 0.8);

        a.output_volume_notice(85, false, now + Duration::from_millis(6300));
        a.flush_audio_feedback(now + Duration::from_millis(6700));
        a.notices.dismiss(Instant::now());
        assert!(a.notice().is_none(), "late volume bar after capture stopped");
        assert_eq!(a.volume, 0.85);

        a.audio_feedback.seed(false);
        a.apply_microphone_usage(true, now + Duration::from_secs(7));
        a.output_volume_notice(80, true, now + Duration::from_millis(7100));
        a.notices.dismiss(Instant::now());
        assert_eq!(a.notice().unwrap().notice.key, Key::Volume);
        assert!(a.notice().unwrap().notice.muted); // Output mute is never filtered.

        a.notices.remove_system();
        a.cfg.notices.microphone = false;
        a.output_volume_notice(55, false, now + Duration::from_secs(9));
        assert_eq!(a.notice().unwrap().notice.level, Some(55));
        a.notices.remove_system();
        a.cfg.notices.pinned.recording = true;
        a.output_volume_notice(75, false, now + Duration::from_millis(9100));
        assert!(a.notice().is_none());
        a.apply_microphone_usage(false, now + Duration::from_millis(9200));
        a.output_volume_notice(90, false, now + Duration::from_millis(9950));
        a.flush_audio_feedback(now + Duration::from_millis(10300));
        assert!(a.notice().is_none(), "icon-only mode must also filter automatic restores");
        assert_eq!(a.volume, 0.9);
        a.cfg.notices.microphone = true;
        a.audio_feedback.seed(true);
        a.apply_microphone_usage(true, now + Duration::from_secs(10));
        assert!(a.notice().is_none()); // Startup baseline does not create a notice.
        a.output_volume_notice(60, false, now + Duration::from_secs(11));
        a.expanded = true;
        a.refresh_notices();
        assert!(a.audio_feedback.deadline().is_none());
        a.expanded = false;
        a.refresh_notices();
        assert!(a.notice().is_none());
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA and a hidden Windows drawing surface"]
    fn notice_ui_preserves_editing_and_restores_live_media_and_timers() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").expect("isolated profile");
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let foreground = unsafe { GetForegroundWindow() };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                640,
                400,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        struct Owner(HWND);
        impl Drop for Owner {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _owner = Owner(hwnd);
        let mut a = App::new(hwnd, 1.).unwrap();
        a.cfg.fs_hide = false;
        a.cfg.auto_hide = false;
        a.cfg.smart_hide = false;
        a.cfg.top_bar = false;
        a.cfg.eq_animation = false;
        a.hidden = false;
        a.fade_to = 1.;
        a.mstate = MediaState::default();
        a.mstate.has_session = true;
        a.mstate.title = "旧曲目".into();
        a.mstate.playing = true;
        a.timer_total_s = 600;
        a.timer_left_ms = 600_000;
        a.timer_start = Some(Instant::now());
        let started = a.timer_start;
        let show = |a: &mut App, name: &str| {
            std::thread::sleep(Duration::from_millis(160));
            let (w, h) = a.target_size();
            a.sw = Spring::new(w);
            a.sh = Spring::new(h);
            a.render();
            assert_eq!(a.t_expand(), 0.);
            if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
                let (stride, _, pixels) = a.gfx.snapshot();
                let mut out = Vec::new();
                out.extend((w as u32).to_le_bytes());
                out.extend((h as u32).to_le_bytes());
                for y in 0..h as usize {
                    let at = y * stride as usize * 4;
                    out.extend_from_slice(&pixels[at..at + w as usize * 4]);
                }
                std::fs::write(
                    std::path::Path::new(&dir).join(format!("notice_{name}.raw")),
                    out,
                )
                .unwrap();
            }
        };
        a.level_notice(Key::Volume, "音量", '\u{E767}', Some(42), false);
        show(&mut a, "volume");
        a.notices.dismiss(Instant::now());
        a.level_notice(Key::Microphone, "麦克风已静音", '\u{E720}', None, true);
        show(&mut a, "microphone");
        a.notices.dismiss(Instant::now());
        let mut reminder = Notice::new(
            Key::Meeting(123),
            "设计评审即将开始",
            '\u{E787}',
            Priority::Reminder,
            Instant::now(),
        );
        reminder.detail = "点击查看提醒".into();
        reminder.meeting = Some(crate::cal::now().0 + 120);
        a.push_notice(reminder);
        show(&mut a, "meeting");
        a.level_notice(Key::Volume, "音量", '\u{E767}', Some(60), false);
        assert!(matches!(a.notice().unwrap().notice.key, Key::Meeting(_)));
        a.expanded = true;
        a.entering = Some("未保存的待办".encode_utf16().collect());
        a.entry_cursor = Some(2);
        a.refresh_notices();
        assert!(a.notice().is_none());
        a.level_notice(Key::CapsLock, "大写锁定已开启", '\u{E765}', None, false);
        assert!(!a.preview_notices());
        assert_eq!(
            a.entering.as_ref().unwrap(),
            &"未保存的待办".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(a.entry_cursor, Some(2));
        assert!(a.expanded);
        let mut next = a.mstate.clone();
        next.title = "提示期间切换的新曲目".into();
        a.apply_media_state(next);
        a.expanded = false;
        a.entering = None;
        a.refresh_notices();
        assert!(matches!(a.notice().unwrap().notice.key, Key::Meeting(_)));
        a.notices.advance(Instant::now() + Duration::from_secs(60));
        a.refresh_notices();
        assert!(a.notice().is_none());
        assert_eq!(a.timer_start, started);
        assert_eq!(a.mstate.title, "提示期间切换的新曲目");
        let focused_width = a.target_size().0;
        assert!(focused_width < COL_MEDIA_W && focused_width > a.media_caption().1 + 114.);
        assert_eq!(a.target_size().1, COL_H);
        show(&mut a, "restored");
        // Drive the actual layout and scheduler with synthetic states, without
        // sending key strokes, recording or changing the machine's audio.
        use crate::notice::indicators::{Icon, Locks};
        a.cfg.notices = Default::default();
        a.sync_notice_sources();
        a.muted = false;
        a.mic_muted = false;
        a.audio_feedback.seed(false);
        let normal = Locks { caps: false, num: true, scroll: false };
        let caps = Locks { caps: true, ..normal };
        a.notice_sources.as_mut().unwrap().locks = Some(caps);
        a.lock_feedback(Key::CapsLock, true);
        assert_eq!(a.target_size(), a.base_size());
        a.lock_feedback(Key::CapsLock, false);
        assert_eq!(a.notice().unwrap().notice.title, "大写锁定已关闭");
        a.lock_feedback(Key::CapsLock, true);
        assert_eq!(a.notice().unwrap().notice.title, "大写锁定已开启");
        a.notices.advance(Instant::now() + Duration::from_secs(6));
        assert!(a.notice().is_none());
        assert_eq!(a.target_size().0, focused_width + 20.);
        show(&mut a, "caps");
        a.cfg.notices.caps_lock = false;
        a.notice_sources.as_mut().unwrap().locks = Some(normal);
        a.lock_feedback(Key::CapsLock, false);
        assert!(a.notice().is_none());
        assert_eq!(a.target_size().0, focused_width);
        a.cfg.notices.pinned.num_off = true;
        a.cfg.notices.pinned.scroll = true;
        a.notice_sources.as_mut().unwrap().locks = Some(Locks { caps: true, num: false, scroll: true });
        assert_eq!(a.indicators().icons, [Some(Icon::Caps), Some(Icon::NumOff), Some(Icon::Scroll)]);
        assert_eq!(a.target_size().0, focused_width + 60.);
        show(&mut a, "keycaps");
        a.notice_sources.as_mut().unwrap().locks = Some(normal);
        a.cfg.notices.volume = false;
        a.cfg.notices.microphone = false;
        a.cfg.smart = true;
        a.output_volume_notice(50, true, Instant::now());
        a.apply_microphone_usage(true, Instant::now());
        assert!(a.call_since.is_none() && a.notice().is_none());
        assert_eq!(a.indicators().icons, [Some(Icon::SpeakerMuted), Some(Icon::Recording), None]);
        show(&mut a, "recording");
        let mic = a.rect_of(Act::MicrophoneMute).unwrap();
        assert!(mic.x + mic.w <= a.rect_of(Act::AutoHide).unwrap().x);
        a.mic_muted = true;
        assert_eq!(a.indicators().icons[1], Some(Icon::MicMuted));
        a.notice_sources.as_mut().unwrap().locks = Some(Locks { caps: true, num: false, scroll: true });
        assert_eq!(a.indicators().extra, 2);
        show(&mut a, "overflow");
        assert!(a.rect_of(Act::MicrophoneMute).is_none());
        a.expanded = true;
        a.cfg.hidden_tabs = 0;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(a.page.expanded_height());
        a.snap_tab();
        a.render();
        let mut previous = a.rect_of(Act::Pin).unwrap();
        for page in a.cfg.tab_order.iter().copied() {
            let tab = a.rect_of(Act::Tab(page)).unwrap();
            assert!(tab.x >= previous.x + previous.w - 0.01);
            assert!(tab.w >= crate::ui::tab_label(page).chars().count() as f32 * 12.);
            previous = tab;
        }
        assert!(previous.x + previous.w + 80. <= a.rect_of(Act::Options).unwrap().x);
        a.expanded = false;
        a.resume_notice_sources();
        assert!(a.notice().is_none());
        assert_eq!(a.timer_start, started);
        a.timer_start = None;
        a.timer_left_ms = 0;
        a.cfg.notices.pinned.recording = false;
        a.cfg.notices.pinned.mic_muted = true;
        a.muted = false;
        a.mic_muted = true;
        a.notice_sources.as_mut().unwrap().locks = Some(normal);
        a.apply_microphone_usage(true, Instant::now());
        assert!(a.call_since.is_some());
        assert_eq!(a.indicators().width(), 0.);
        a.apply_microphone_usage(false, Instant::now());
        assert_eq!(a.indicators().icons[0], Some(Icon::MicMuted));
        assert!(a.preview_notices());
        a.notices.cancel(&Key::Preview);
        a.refresh_notices();
        a.cfg.notices = crate::notice::Settings {
            volume: false,
            brightness: true,
            microphone: false,
            caps_lock: true,
            num_lock: true,
            scroll_lock: true,
            pinned: crate::notice::indicators::Preferences {
                caps: false, num_off: true, scroll: true, speaker_muted: false, mic_muted: true, recording: false,
            },
            duration_ms: 4000,
        };
        store::save_config(&a.cfg);
        assert_eq!(store::load_config().notices, a.cfg.notices);
        assert_eq!(unsafe { GetForegroundWindow() }, foreground);
    }
}
