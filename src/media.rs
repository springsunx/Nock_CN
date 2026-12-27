//! "Now playing" via the Windows media session API (the same source as the
//! volume flyout). Works for Spotify, browsers, VLC, Apple Music, etc.
//!
//! A single background thread owns the session manager. It is fully event
//! driven: it sleeps until Windows reports a change, updates shared state and
//! posts one window message to the UI thread. No polling.

use std::sync::mpsc::{channel, Receiver, Sender};
#[cfg(feature = "media")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(any(feature = "media", test))]
mod rechecks;
#[cfg(any(feature = "media", test))]
mod sources;

/// Posted to the UI window whenever `MediaState` changed.
pub const WM_MEDIA: u32 = 0x8000 + 1; // WM_APP + 1
const TICKS_PER_SECOND: f64 = 10_000_000.0;

#[derive(Debug, PartialEq, Eq)]
enum PlaybackCheck {
    Wait,
    Retry,
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timeline {
    position: i64,
    stamp: i64,
    start: i64,
    end: i64,
    min_seek: i64,
    max_seek: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudiobookControls {
    pub previous: bool,
    pub next: bool,
}

#[derive(Default, Clone)]
pub struct MediaState {
    pub has_session: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app: String,
    pub source_app_id: String,
    pub source_index: usize,
    pub source_count: usize,
    pub source_gen: u64,
    pub playing: bool,
    // Only the button previews an accepted command. Lyrics, timeline and
    // pause timers always follow the actual playback status.
    pending_play: Option<bool>,
    play_request: u64,
    /// Windows can retain metadata after Stop, which is distinct from Pause.
    pub paused: bool,
    /// Timeline position (100ns ticks) at `pos_stamp` (FILETIME ticks).
    pub pos_ticks: i64,
    pub pos_stamp: i64,
    pub dur_ticks: i64,
    /// timeline origin: some apps do not start at 0, and seeking must add it back
    start_ticks: i64,
    reported_timeline: Option<Timeline>,
    pub track_gen: u64,
    /// the app lets other programs move its playback position (Apple Music does not)
    pub can_seek: bool,
    /// the app currently offers previous / next (greyed out in the panel when not)
    pub can_prev: bool,
    pub can_next: bool,
    pub audiobook: Option<AudiobookControls>,
    pub rate: f64,
    pub art: Option<Arc<Vec<u8>>>,
    /// Bumped whenever `art` changes so the UI knows to re-decode.
    pub art_gen: u64,
}

impl MediaState {
    pub fn button_playing(&self) -> bool {
        self.pending_play.unwrap_or(self.playing)
    }

    fn begin_play_request(&mut self, source: u64, track: u64) -> Option<u64> {
        if !self.has_session || self.source_gen != source || self.track_gen != track {
            return None;
        }
        self.play_request += 1;
        self.pending_play = None;
        Some(self.play_request)
    }

    fn request_current(&self, track: u64, request: u64) -> bool {
        self.track_gen == track && self.play_request == request
    }

    fn confirmed(&self, play: bool) -> bool {
        if play { self.playing } else { self.paused }
    }

    fn check_playback(&mut self, play: bool, accepted: bool, at_ms: u64) -> PlaybackCheck {
        if self.confirmed(play) || at_ms >= 1000 {
            self.pending_play = None;
            return PlaybackCheck::Done;
        }
        self.pending_play = accepted.then_some(play);
        if !accepted && at_ms == 120 { PlaybackCheck::Retry } else { PlaybackCheck::Wait }
    }

    fn accept_art(&mut self, track: u64, bytes: Vec<u8>) -> bool {
        if self.track_gen != track || self.art.as_deref() == Some(&bytes) { return false; }
        self.art = Some(Arc::new(bytes));
        self.art_gen += 1;
        true
    }

    pub fn show_player(&self) -> bool {
        self.has_track() || self.playing || self.source_count > 1
    }

    pub fn has_track(&self) -> bool {
        self.has_session && !(self.title.is_empty() && self.artist.is_empty())
    }

    /// (position, duration) in seconds, extrapolated to `now_ft` while playing.
    pub fn progress(&self, now_ft: i64) -> (f64, f64) {
        let dur = self.dur_ticks as f64 / TICKS_PER_SECOND;
        let mut pos = self.pos_ticks as f64 / TICKS_PER_SECOND;
        if self.playing && self.pos_stamp > 0 && now_ft > self.pos_stamp {
            let rate = if self.rate.is_finite() && self.rate > 0.0 { self.rate } else { 1.0 };
            pos += (now_ft - self.pos_stamp) as f64 / TICKS_PER_SECOND * rate;
        }
        if dur > 0.0 {
            pos = pos.clamp(0.0, dur);
        }
        (pos.max(0.0), dur.max(0.0))
    }

    pub fn seek_position(&self, fraction: f32) -> Option<i64> {
        if !self.can_seek || self.dur_ticks <= 0 { return None; }
        let mut position = (fraction.clamp(0.0, 1.0) as f64 * self.dur_ticks as f64).round() as i64;
        if let Some(timeline) = self.reported_timeline.filter(|t| t.max_seek > t.min_seek) {
            let lower = timeline.min_seek.saturating_sub(self.start_ticks).clamp(0, self.dur_ticks);
            let upper = timeline.max_seek.saturating_sub(self.start_ticks).clamp(0, self.dur_ticks);
            position = position.clamp(lower, upper);
        }
        Some(position)
    }

    pub fn seconds_at(&self, fraction: f32) -> Option<f64> {
        self.seek_position(fraction).map(|ticks| ticks as f64 / TICKS_PER_SECOND)
    }

    pub fn jumped_from(&self, previous: &Self, now: i64) -> bool {
        self.dur_ticks > 0 && previous.dur_ticks > 0
            && (self.pos_stamp, self.pos_ticks) != (previous.pos_stamp, previous.pos_ticks)
            && (self.progress(now).0 - previous.progress(now).0).abs() > 2.0
    }

    fn sync_timeline(&mut self, sample: Option<Timeline>, playing: bool, rate: f64, now: i64) {
        if let Some(sample) = sample.filter(|sample| Some(*sample) != self.reported_timeline) {
            let end = if sample.end > sample.start { sample.end } else { sample.max_seek };
            self.start_ticks = sample.start;
            self.dur_ticks = end.saturating_sub(sample.start).max(0);
            self.pos_ticks = sample.position.saturating_sub(sample.start).max(0);
            self.pos_stamp = if sample.stamp > 0 && sample.stamp <= now { sample.stamp } else { now };
            self.reported_timeline = Some(sample);
        } else if playing != self.playing || rate != self.rate {
            // Some players change playback state first and keep reporting the previous
            // timeline sample. Anchor at the transition so time spent paused isn't counted.
            self.pos_ticks = (self.progress(now).0 * TICKS_PER_SECOND).round() as i64;
            self.pos_stamp = now;
        }
        self.playing = playing;
        self.rate = rate;
    }
}

pub enum Cmd {
    SwitchSource { forward: bool },
    SetPlaying { play: bool, source_gen: u64, track_gen: u64 },
    Next(u64),
    Prev(u64),
    Jump { forward: bool, track_gen: u64 },
    Chapter { forward: bool, track_gen: u64 },
    #[cfg(feature = "media")]
    DetectAudiobook,
    Seek { fraction: f32, track_gen: u64 },
}

pub struct Handle {
    pub state: Arc<Mutex<MediaState>>,
    pub tx: Sender<Cmd>,
}

impl Handle {
    pub fn detect_audiobook(&self, _source: &str) {
        #[cfg(feature = "media")]
        if crate::audiobookshelf::browser_exe(_source).is_some() {
            let _ = self.tx.send(Cmd::DetectAudiobook);
        }
    }
}

pub fn start(hwnd: isize) -> Handle {
    let state = Arc::new(Mutex::new(MediaState::default()));
    let (tx, rx) = channel();
    let st = state.clone();
    std::thread::Builder::new()
        .name("media".into())
        .spawn(move || imp::run(hwnd, st, rx))
        .ok();
    Handle { state, tx }
}

// ===================================================================== real

#[cfg(feature = "media")]
mod imp {
    use super::*;
    use super::sources::Sources;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Properties,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    struct Ctx {
        hwnd: isize,
        st: Arc<Mutex<MediaState>>,
        mgr: Manager,
        /// Serialises selection, metadata and playback updates from WinRT.
        sessions: Mutex<Sessions>,
        artwork: Sender<ArtEvent>,
        /// A delayed re-check of the play/pause state is already scheduled.
        verifying: AtomicBool,
    }

    pub fn run(hwnd: isize, st: Arc<Mutex<MediaState>>, rx: Receiver<Cmd>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mgr = match Manager::RequestAsync().and_then(|op| op.join()) {
            Ok(m) => m,
            Err(_) => return,
        };
        let (artwork, images) = channel();
        let ctx = Arc::new(Ctx {
            artwork,
            hwnd,
            st,
            mgr: mgr.clone(),
            sessions: Mutex::new(Sessions { sources: Sources::new(), watch: None }),
            verifying: AtomicBool::new(false),
        });

        let c = Arc::downgrade(&ctx);
        std::thread::spawn(move || artwork_worker(c, images));
        let mut books = None;
        let c = Arc::downgrade(&ctx);
        let current = mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            if let Some(c) = c.upgrade() { select_source(&c, None); }
            Ok(())
        })).ok();
        let c = Arc::downgrade(&ctx);
        let changed = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            if let Some(c) = c.upgrade() { select_source(&c, None); }
            Ok(())
        })).ok();
        select_source(&ctx, None);

        // Commands from the UI. Blocks (zero CPU) until the user clicks something.
        while let Ok(cmd) = rx.recv() {
            if let Cmd::SwitchSource { forward } = cmd {
                select_source(&ctx, Some(forward));
                continue;
            }
            let (session, displayed_track) = {
                let sessions = ctx.sessions.lock().unwrap();
                let st = ctx.st.lock().unwrap();
                // Ignore input queued for a player that has since disappeared.
                if let Cmd::Next(gen) | Cmd::Prev(gen) = cmd {
                    if st.source_gen != gen { continue; }
                }
                (sessions.sources.selected().cloned(), st.track_gen)
            };
            let Some(s) = session else { continue };
            match cmd {
                Cmd::SwitchSource { .. } => unreachable!(),
                Cmd::SetPlaying { play, source_gen, track_gen } => {
                    set_playing(&ctx, &s, play, source_gen, track_gen);
                }
                Cmd::Next(_) => {
                    let _ = s.TrySkipNextAsync().and_then(|o| o.join());
                    recheck_after_skip(&ctx, displayed_track);
                }
                Cmd::Prev(gen) => {
                    // A global media key could skip a different player in multi-source mode.
                    let ok = s.TrySkipPreviousAsync().and_then(|o| o.join()).unwrap_or(false);
                    if !ok && can_send_media_key(&ctx, gen) {
                        crate::sys::media_key(0xB1); // VK_MEDIA_PREV_TRACK
                    }
                    recheck_after_skip(&ctx, displayed_track);
                }
                Cmd::Jump { forward, track_gen } => {
                    let allowed = {
                        let st = ctx.st.lock().unwrap();
                        matches_track(&st, &s, track_gen)
                            && st.audiobook.is_some()
                            && if forward { st.can_next } else { st.can_prev }
                    };
                    if allowed {
                        // Audiobook players can map native Next / Previous to their own jump lengths.
                        let action = if forward { s.TrySkipNextAsync() } else { s.TrySkipPreviousAsync() };
                        if action.and_then(|o| o.join()).unwrap_or(false) {
                            verify_later(&ctx);
                        }
                    }
                }
                Cmd::Chapter { forward, track_gen } => {
                    let book = {
                        let st = ctx.st.lock().unwrap();
                        if matches_track(&st, &s, track_gen) && st.audiobook.is_some() {
                            Some((st.source_app_id.clone(), st.title.clone()))
                        } else {
                            None
                        }
                    };
                    if let Some((source, title)) = book {
                        if crate::audiobookshelf::find_player(&source, &title)
                            .is_some_and(|player| player.change_chapter(forward))
                        {
                            recheck_after_skip(&ctx, track_gen);
                        } else {
                            refresh_audiobook(&ctx);
                        }
                    }
                }
                Cmd::DetectAudiobook => {
                    // UI Automation can block for hundreds of milliseconds.
                    // Keep at most one follow-up scan, only for browser users.
                    let worker = books.get_or_insert_with(|| {
                        let (tx, rx) = std::sync::mpsc::sync_channel(1);
                        let c = ctx.clone();
                        std::thread::spawn(move || {
                            unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
                            while rx.recv().is_ok() { refresh_audiobook(&c); }
                        });
                        tx
                    });
                    let _ = worker.try_send(());
                }
                Cmd::Seek { fraction, track_gen } => {
                    let target = {
                        let st = ctx.st.lock().unwrap();
                        matches_track(&st, &s, track_gen)
                            .then(|| st.seek_position(fraction).map(|pos| (pos, st.start_ticks)))
                            .flatten()
                    };
                    let Some((pos, start)) = target else {
                        notify(&ctx);
                        continue;
                    };
                    let ok = s.TryChangePlaybackPositionAsync(start.saturating_add(pos))
                        .and_then(|o| o.join()).unwrap_or(false);
                    if ok {
                        let mut st = ctx.st.lock().unwrap();
                        if st.track_gen == track_gen {
                            st.pos_ticks = pos;
                            st.pos_stamp = filetime_now();
                        }
                        drop(st);
                        notify(&ctx);
                        verify_later(&ctx);
                    } else {
                        crate::sys::log_media("seek was refused by the app");
                        refresh_playback(&ctx);
                    }
                }
            }
        }
        if let Some(token) = current { let _ = mgr.RemoveCurrentSessionChanged(token); }
        if let Some(token) = changed { let _ = mgr.RemoveSessionsChanged(token); }
    }

    fn send_playback(session: &Session, play: bool) -> bool {
        // Some sessions only expose Toggle. Never repeat a toggle, even if
        // Windows reports failure, since the player might already have acted.
        let toggle = session.GetPlaybackInfo().ok().is_some_and(|info| {
            let Ok(controls) = info.Controls() else { return false };
            let direct = if play { controls.IsPlayEnabled() } else { controls.IsPauseEnabled() };
            let playing = info.PlaybackStatus().ok().map(|s| s == Status::Playing);
            direct == Ok(false) && controls.IsPlayPauseToggleEnabled().unwrap_or(false)
                && playing == Some(!play)
        });
        let command = if toggle {
            session.TryTogglePlayPauseAsync()
        } else if play {
            session.TryPlayAsync()
        } else {
            session.TryPauseAsync()
        };
        command.and_then(|op| op.join()).unwrap_or(false)
    }

    fn set_playing(ctx: &Arc<Ctx>, session: &Session, play: bool, source: u64, track: u64) {
        let Some(request) = ctx.st.lock().unwrap().begin_play_request(source, track) else { return };
        let mut accepted = send_playback(session, play);
        let c = ctx.clone();
        std::thread::spawn(move || {
            unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
            let mut elapsed = 0;
            for at in [0, 35, 120, 240, 500, 1000] {
                std::thread::sleep(std::time::Duration::from_millis(at - elapsed));
                elapsed = at;
                let sessions = c.sessions.lock().unwrap();
                let Some(selected) = sessions.sources.selected() else { return };
                let info = read_playback(selected);
                let mut st = c.st.lock().unwrap();
                if !st.request_current(track, request) { return; }
                info(&mut st);
                let check = st.check_playback(play, accepted, at);
                drop(st);
                let retry = if check == PlaybackCheck::Retry {
                    // Queue only a directional command while this selection is
                    // still current. Never hold the state lock while waiting.
                    Some(if play { selected.TryPlayAsync() } else { selected.TryPauseAsync() })
                } else {
                    None
                };
                drop(sessions);
                notify(&c);
                if check == PlaybackCheck::Done { break; }
                if let Some(command) = retry {
                    accepted = command.and_then(|op| op.join()).unwrap_or(false);
                }
            }
        });
    }

    fn can_send_media_key(ctx: &Ctx, gen: u64) -> bool {
        let Ok(current) = ctx.mgr.GetCurrentSession() else { return false };
        let Ok(app) = current.SourceAppUserModelId() else { return false };
        let st = ctx.st.lock().unwrap();
        st.source_gen == gen && st.source_count == 1 && app == st.source_app_id.as_str()
    }

    fn refresh_audiobook(ctx: &Ctx) {
        let (source, title, track_gen) = {
            let st = ctx.st.lock().unwrap();
            (st.source_app_id.clone(), st.title.clone(), st.track_gen)
        };
        let controls = crate::audiobookshelf::find_player(&source, &title)
            .map(|player| player.controls());
        let mut st = ctx.st.lock().unwrap();
        if st.track_gen == track_gen && st.audiobook != controls {
            st.audiobook = controls;
            drop(st);
            notify(ctx);
        }
    }

    fn matches_track(st: &MediaState, session: &Session, track_gen: u64) -> bool {
        st.track_gen == track_gen
            && session.SourceAppUserModelId().is_ok_and(|id| id == st.source_app_id.as_str())
    }

    /// Read the title and artist again and do a full refresh if they differ from what
    /// we show. Right after a track change Windows can still hand out the OLD
    /// properties, and the event that carries the new ones may come seconds later.
    fn recheck_props(ctx: &Arc<Ctx>, track: u64) {
        let session = {
            let sessions = ctx.sessions.lock().unwrap();
            if ctx.st.lock().unwrap().track_gen != track { return; }
            let Some(session) = sessions.sources.selected().cloned() else { return };
            session
        };
        let Some(p) = session.TryGetMediaPropertiesAsync().and_then(|o| o.join()).ok() else {
            return;
        };
        let title = p.Title().map(|s| s.to_string()).unwrap_or_default();
        let artist = p.Artist().map(|s| s.to_string()).unwrap_or_default();
        let st = ctx.st.lock().unwrap();
        if st.track_gen != track { return; }
        if st.title == title && st.artist == artist {
            let _ = ctx.artwork.send(ArtEvent::Read { props: Some(p), track, stale: None });
        } else {
            drop(st);
            refresh_all(ctx);
        }
    }

    /// After Previous / Next, keep asking for the new title for a few seconds until it
    /// changes, instead of waiting for the player to announce it.
    fn recheck_after_skip(ctx: &Arc<Ctx>, track: u64) {
        verify_later(ctx);
        if ctx.st.lock().unwrap().track_gen == track {
            let _ = ctx.artwork.send(ArtEvent::Skip(track));
        }
    }

    struct Sessions {
        sources: Sources<Session>,
        watch: Option<Watch>,
    }

    // Only the selected session needs to supply metadata and timeline events.
    // Keep the tokens so switching back never duplicates subscriptions.
    struct Watch {
        session: Session,
        metadata: Option<i64>,
        playback: Option<i64>,
        timeline: Option<i64>,
    }

    impl Watch {
        fn new(ctx: &Arc<Ctx>, session: &Session) -> Self {
            let c = Arc::downgrade(ctx);
            let metadata = session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                if let Some(c) = c.upgrade() { refresh_all(&c); }
                Ok(())
            })).ok();
            let c = Arc::downgrade(ctx);
            let playback = session.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                if let Some(c) = c.upgrade() { refresh_playback(&c); }
                Ok(())
            })).ok();
            let c = Arc::downgrade(ctx);
            let timeline = session.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                if let Some(c) = c.upgrade() { refresh_playback(&c); }
                Ok(())
            })).ok();
            Self { session: session.clone(), metadata, playback, timeline }
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            if let Some(t) = self.metadata { let _ = self.session.RemoveMediaPropertiesChanged(t); }
            if let Some(t) = self.playback { let _ = self.session.RemovePlaybackInfoChanged(t); }
            if let Some(t) = self.timeline { let _ = self.session.RemoveTimelinePropertiesChanged(t); }
        }
    }

    fn session_track(session: &Session) -> Option<(windows::core::HSTRING, windows::core::HSTRING)> {
        let p = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
        Some((p.Title().ok()?, p.Artist().ok()?))
    }

    fn select_source(ctx: &Arc<Ctx>, step: Option<bool>) {
        let mut sessions = ctx.sessions.lock().unwrap();
        let sources = &mut sessions.sources;
        let previous = sources.selected().cloned();
        let changed = if let Some(forward) = step {
            sources.step(forward);
            sources.selected() != previous.as_ref()
        } else {
            let Ok(list) = ctx.mgr.GetSessions() else { return };
            let current = ctx.mgr.GetCurrentSession().ok();
            sources.update_by(list.into_iter().collect(), current.as_ref(),
                |s| s.SourceAppUserModelId().ok(), session_track)
        };
        let (index, count) = (sources.index, sources.len());
        if sources.selected() == previous.as_ref() {
            let mut st = ctx.st.lock().unwrap();
            if (st.source_index, st.source_count) != (index, count) {
                st.source_index = index;
                st.source_count = count;
                drop(st);
                notify(ctx);
            }
            return;
        }

        let watch = sources.selected().map(|s| Watch::new(ctx, s));
        let old = std::mem::replace(&mut sessions.watch, watch);
        if let Some(session) = sessions.sources.selected() {
            load_track(ctx, session, Some((index, count, changed)));
        } else {
            let mut st = ctx.st.lock().unwrap();
            *st = MediaState {
                source_gen: st.source_gen + 1,
                track_gen: st.track_gen + 1,
                art_gen: st.art_gen + 1,
                ..Default::default()
            };
            drop(st);
            notify(ctx);
        }
        drop(sessions);
        drop(old);
    }

    fn notify(ctx: &Ctx) {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(ctx.hwnd as *mut _)),
                WM_MEDIA,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    fn refresh_all(ctx: &Arc<Ctx>) {
        let sessions = ctx.sessions.lock().unwrap();
        if let Some(session) = sessions.sources.selected() {
            load_track(ctx, session, None);
        }
    }

    fn load_track(ctx: &Arc<Ctx>, session: &Session, selection: Option<(usize, usize, bool)>) {
        let props = session
            .TryGetMediaPropertiesAsync()
            .and_then(|o| o.join())
            .ok();
        let (title, artist, album) = match &props {
            Some(p) => (
                p.Title().map(|s| s.to_string()).unwrap_or_default(),
                p.Artist().map(|s| s.to_string()).unwrap_or_default(),
                p.AlbumTitle().map(|s| s.to_string()).unwrap_or_default(),
            ),
            None => Default::default(),
        };
        let source_app_id = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
        let app = friendly_app(&source_app_id);

        // The controls and timeline should be usable before the thumbnail arrives.
        let playback = read_playback(session);
        {
            let mut st = ctx.st.lock().unwrap();
            let switched = selection.is_some_and(|(_, _, changed)| changed);
            if let Some((index, count, _)) = selection {
                if switched { st.source_gen += 1; }
                st.source_index = index;
                st.source_count = count;
            }
            let was_same = !switched && st.has_session && st.title == title && st.artist == artist
                && st.album == album && st.source_app_id == source_app_id;
            let stale = if !was_same {
                st.track_gen += 1;
                st.audiobook = None;
                st.reported_timeline = None;
                st.pos_ticks = 0;
                st.pos_stamp = 0;
                st.dur_ticks = 0;
                st.start_ticks = 0;
                st.pending_play = None;
                let old = st.art.take();
                if old.is_some() { st.art_gen += 1; }
                old.filter(|_| !switched && st.album != album)
            } else {
                None
            };
            st.has_session = true;
            st.title = title;
            st.artist = artist;
            st.album = album;
            st.app = app;
            st.source_app_id = source_app_id;
            if props.is_some() || !was_same {
                let _ = ctx.artwork.send(ArtEvent::Read { props, track: st.track_gen, stale });
            }
            playback(&mut st);
        }
        notify(ctx);
        verify_later(ctx);
    }

    enum ArtEvent {
        Read { props: Option<Properties>, track: u64, stale: Option<Arc<Vec<u8>>> },
        Skip(u64),
    }

    fn artwork_worker(ctx: std::sync::Weak<Ctx>, rx: Receiver<ArtEvent>) {
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::Instant;

        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let mut checks = super::rechecks::Rechecks::default();
        loop {
            let now = Instant::now();
            if let Some(track) = checks.take_due(now) {
                let Some(c) = ctx.upgrade() else { break };
                recheck_props(&c, track);
                continue;
            }
            let first = match checks.wait(now) {
                Some(wait) => match rx.recv_timeout(wait) {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(event) => event,
                    Err(_) => break,
                },
            };
            let Some(c) = ctx.upgrade() else { break };
            let mut latest = None;
            for event in std::iter::once(first).chain(rx.try_iter()) {
                let track = match &event {
                    ArtEvent::Read { track, .. } | ArtEvent::Skip(track) => *track,
                };
                if c.st.lock().unwrap().track_gen != track { continue; }
                checks.schedule(track, matches!(event, ArtEvent::Skip(_)), Instant::now());
                if let ArtEvent::Read { props: Some(props), stale, .. } = event {
                    latest = Some((track, props, stale));
                }
            }
            let Some((track, props, stale)) = latest else { continue };
            let Some(bytes) = props.Thumbnail().ok().and_then(|t| read_thumb(&t)) else { continue };
            if stale.as_deref() == Some(&bytes) { continue; }
            if c.st.lock().unwrap().accept_art(track, bytes) { notify(&c); }
        }
    }

    fn refresh_playback(ctx: &Arc<Ctx>) {
        update_playback(ctx);
        verify_later(ctx);
    }

    fn update_playback(ctx: &Ctx) {
        let sessions = ctx.sessions.lock().unwrap();
        if let Some(session) = sessions.sources.selected() {
            let playback = read_playback(session);
            playback(&mut ctx.st.lock().unwrap());
            notify(ctx);
        }
    }

    /// Browsers (YouTube especially) can fire the "playback changed" event a moment
    /// before the new play/pause state is readable, which left the notch showing the
    /// opposite of reality until the next event. So look again shortly afterwards.
    fn verify_later(ctx: &Arc<Ctx>) {
        if ctx.verifying.swap(true, Ordering::AcqRel) {
            return; // a re-check is already pending
        }
        let c = ctx.clone();
        std::thread::spawn(move || {
            let mut waited = 0u64;
            for at in [250u64, 700, 1500] {
                std::thread::sleep(std::time::Duration::from_millis(at - waited));
                waited = at;
                update_playback(&c);
            }
            c.verifying.store(false, Ordering::Release);
        });
    }

    fn read_playback(s: &Session) -> impl FnOnce(&mut MediaState) {
        let mut status = None;
        let mut rate = 1.0f64;
        let (mut can_seek, mut can_prev, mut can_next) = (false, true, true);
        if let Ok(info) = s.GetPlaybackInfo() {
            status = info.PlaybackStatus().ok();
            rate = info.PlaybackRate().and_then(|r| r.Value()).unwrap_or(1.0);
            if let Ok(c) = info.Controls() {
                can_seek = c.IsPlaybackPositionEnabled().unwrap_or(false);
                can_prev = c.IsPreviousEnabled().unwrap_or(true);
                can_next = c.IsNextEnabled().unwrap_or(true);
            }
        }
        let timeline = s.GetTimelineProperties().ok().map(|tl| Timeline {
            start: tl.StartTime().map(|t| t.Duration).unwrap_or(0),
            end: tl.EndTime().map(|t| t.Duration).unwrap_or(0),
            position: tl.Position().map(|t| t.Duration).unwrap_or(0),
            stamp: tl.LastUpdatedTime().map(|t| t.UniversalTime).unwrap_or(0),
            min_seek: tl.MinSeekTime().map(|t| t.Duration).unwrap_or(0),
            max_seek: tl.MaxSeekTime().map(|t| t.Duration).unwrap_or(0),
        });
        move |st| {
            st.paused = status == Some(Status::Paused);
            st.sync_timeline(timeline, status == Some(Status::Playing), rate, filetime_now());
            if st.pending_play.is_some_and(|play| st.confirmed(play)) {
                st.pending_play = None;
            }
            st.can_seek = can_seek;
            st.can_prev = can_prev;
            st.can_next = can_next;
        }
    }

    fn read_thumb(r: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
        let stream = r.OpenReadAsync().ok()?.join().ok()?;
        let size = stream.Size().ok()? as u32;
        if size == 0 || size > 8_000_000 {
            return None;
        }
        let reader = DataReader::CreateDataReader(&stream).ok()?;
        reader.LoadAsync(size).ok()?.join().ok()?;
        let mut buf = vec![0u8; size as usize];
        reader.ReadBytes(&mut buf).ok()?;
        Some(buf)
    }

    fn filetime_now() -> i64 {
        crate::sys::filetime_now()
    }

    /// "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" -> "Spotify"; "chrome.exe" -> "Chrome".
    fn friendly_app(id: &str) -> String {
        let base = id.rsplit('!').next().unwrap_or(id);
        let base = base.rsplit('\\').next().unwrap_or(base);
        let base = base.trim_end_matches(".exe");
        let mut cs = base.chars();
        match cs.next() {
            Some(c) => c.to_uppercase().collect::<String>() + cs.as_str(),
            None => String::new(),
        }
    }
}

// ===================================================================== stub

#[cfg(not(feature = "media"))]
mod imp {
    use super::*;
    pub fn run(_hwnd: isize, _st: Arc<Mutex<MediaState>>, rx: Receiver<Cmd>) {
        while rx.recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(playing: bool) -> MediaState {
        MediaState {
            has_session: true,
            title: "t".into(),
            playing,
            pos_ticks: 30 * 10_000_000,
            pos_stamp: 1_000_000_000,
            dur_ticks: 200 * 10_000_000,
            rate: 1.0,
            ..Default::default()
        }
    }

    #[test]
    fn accepted_pause_previews_only_button_and_expires_without_confirmation() {
        let mut m = st(true);
        for at in [0, 35, 120, 240, 500] {
            assert_eq!(m.check_playback(false, true, at), PlaybackCheck::Wait);
            assert!(!m.button_playing());
            assert!(m.playing && !m.paused);
        }
        assert_eq!(m.check_playback(false, true, 1000), PlaybackCheck::Done);
        assert!(m.button_playing());
    }

    #[test]
    fn refusal_retries_once_and_confirmation_prevents_replay() {
        let mut m = st(true);
        let retries = [0, 35, 120, 240, 500, 1000].into_iter()
            .filter(|&at| m.check_playback(false, false, at) == PlaybackCheck::Retry)
            .count();
        assert_eq!(retries, 1);
        m.playing = false;
        m.paused = true;
        assert_eq!(m.check_playback(false, false, 120), PlaybackCheck::Done);
        assert_eq!(m.check_playback(true, true, 35), PlaybackCheck::Wait);
        assert!(m.button_playing() && !m.playing);
    }

    #[test]
    fn late_pause_or_cover_cannot_cross_requests_tracks_or_sources() {
        let mut m = st(true);
        m.source_gen = 2;
        m.track_gen = 5;
        assert_eq!(m.begin_play_request(1, 5), None);
        assert_eq!(m.begin_play_request(2, 4), None);
        let first = m.begin_play_request(2, 5).unwrap();
        let latest = m.begin_play_request(2, 5).unwrap();
        assert!(!m.request_current(5, first));
        assert!(m.request_current(5, latest));
        m.track_gen += 1;
        assert!(!m.request_current(5, latest));
        assert!(m.accept_art(6, vec![2]));
        assert!(!m.accept_art(5, vec![1]));
        assert!(!m.accept_art(6, vec![2]));
        assert_eq!(m.art_gen, 1);
        assert_eq!(m.art.unwrap().as_slice(), &[2]);
    }

    #[test]
    fn extrapolates_while_playing() {
        let (pos, dur) = st(true).progress(1_000_000_000 + 5 * 10_000_000);
        assert!((pos - 35.0).abs() < 1e-6);
        assert!((dur - 200.0).abs() < 1e-6);
    }

    #[test]
    fn frozen_while_paused() {
        let (pos, _) = st(false).progress(1_000_000_000 + 50 * 10_000_000);
        assert!((pos - 30.0).abs() < 1e-6);
    }

    #[test]
    fn clamps_to_duration() {
        let (pos, dur) = st(true).progress(1_000_000_000 + 9999 * 10_000_000);
        assert_eq!(pos, dur);
    }

    #[test]
    fn honours_playback_rate() {
        let mut s = st(true);
        s.rate = 2.0;
        let (pos, _) = s.progress(1_000_000_000 + 5 * 10_000_000);
        assert!((pos - 40.0).abs() < 1e-6);
    }

    #[test]
    fn track_detection() {
        assert!(st(true).has_track());
        assert!(!MediaState::default().has_track());
    }

    #[test]
    fn timeline_origin_and_seek_bounds_share_the_same_scale() {
        let second = TICKS_PER_SECOND as i64;
        let mut state = MediaState { can_seek: true, ..Default::default() };
        state.sync_timeline(Some(Timeline {
            start: 100 * second,
            end: 200 * second,
            min_seek: 105 * second,
            max_seek: 195 * second,
            position: 125 * second,
            stamp: 100 * second,
        }), false, 1.0, 100 * second);
        assert_eq!(state.progress(100 * second), (25.0, 100.0));
        assert_eq!(state.seconds_at(0.0), Some(5.0));
        assert_eq!(state.seconds_at(0.5), Some(50.0));
        assert_eq!(state.seconds_at(1.0), Some(95.0));
    }

    #[test]
    fn recognises_jumps_in_both_directions_without_a_title_change() {
        let previous = st(true);
        let second = TICKS_PER_SECOND as i64;
        let now = previous.pos_stamp + 3 * second;
        let mut next = previous.clone();
        next.pos_stamp = now;
        next.pos_ticks = 33 * second;
        assert!(!next.jumped_from(&previous, now));
        next.pos_ticks += 10 * second;
        assert!(next.jumped_from(&previous, now));
        next.pos_ticks -= 20 * second;
        assert!(next.jumped_from(&previous, now));
    }

    #[test]
    fn unchanged_timeline_does_not_count_time_spent_paused() {
        let second = TICKS_PER_SECOND as i64;
        let mut state = MediaState::default();
        let sample = Some(Timeline {
            start: 0, end: 100 * second, min_seek: 0, max_seek: 100 * second,
            position: 10 * second, stamp: 100 * second,
        });
        state.sync_timeline(sample, true, 1.0, 100 * second);
        state.sync_timeline(sample, false, 1.0, 105 * second);
        assert_eq!(state.progress(130 * second).0, 15.0);
        state.sync_timeline(sample, true, 1.0, 130 * second);
        state.sync_timeline(sample, true, 1.0, 132 * second);
        assert_eq!(state.progress(132 * second).0, 17.0);
    }
}
