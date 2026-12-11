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

/// Posted to the UI window whenever `MediaState` changed.
pub const WM_MEDIA: u32 = 0x8000 + 1; // WM_APP + 1
const TICKS_PER_SECOND: f64 = 10_000_000.0;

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
    pub playing: bool,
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
    PlayPause,
    Next,
    Prev,
    Jump { forward: bool, track_gen: u64 },
    Chapter { forward: bool, track_gen: u64 },
    #[cfg(feature = "media")]
    DetectAudiobook(Arc<AtomicBool>),
    Seek { fraction: f32, track_gen: u64 },
}

pub struct Handle {
    pub state: Arc<Mutex<MediaState>>,
    pub tx: Sender<Cmd>,
    #[cfg(feature = "media")]
    detecting_audiobook: Arc<AtomicBool>,
}

impl Handle {
    pub fn detect_audiobook(&self, _source: &str) {
        #[cfg(feature = "media")]
        if crate::audiobookshelf::browser_exe(_source).is_some()
            && !self.detecting_audiobook.swap(true, Ordering::AcqRel)
            && self.tx.send(Cmd::DetectAudiobook(self.detecting_audiobook.clone())).is_err()
        {
            self.detecting_audiobook.store(false, Ordering::Release);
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
    Handle {
        state, tx,
        #[cfg(feature = "media")]
        detecting_audiobook: Arc::new(AtomicBool::new(false)),
    }
}

// ===================================================================== real

#[cfg(feature = "media")]
mod imp {
    use super::*;
    use std::collections::HashSet;
    use windows::core::Interface;
    use windows::Foundation::TypedEventHandler;
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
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
        hooked: Mutex<HashSet<usize>>,
        /// Serialises refreshes coming from different WinRT threads.
        lock: Mutex<()>,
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
        let ctx = Arc::new(Ctx {
            hwnd,
            st,
            mgr: mgr.clone(),
            hooked: Mutex::new(HashSet::new()),
            lock: Mutex::new(()),
            verifying: AtomicBool::new(false),
        });

        hook_sessions(&ctx);
        refresh_all(&ctx);

        let c = ctx.clone();
        let _ = mgr.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
            hook_sessions(&c);
            refresh_all(&c);
            Ok(())
        }));
        let c = ctx.clone();
        let _ = mgr.SessionsChanged(&TypedEventHandler::new(move |_, _| {
            hook_sessions(&c);
            Ok(())
        }));

        // Commands from the UI. Blocks (zero CPU) until the user clicks something.
        while let Ok(cmd) = rx.recv() {
            let Ok(s) = mgr.GetCurrentSession() else {
                if let Cmd::DetectAudiobook(pending) = cmd {
                    pending.store(false, Ordering::Release);
                }
                continue;
            };
            match cmd {
                Cmd::PlayPause => {
                    let _ = s.TryTogglePlayPauseAsync().and_then(|o| o.join());
                }
                Cmd::Next => {
                    let _ = s.TrySkipNextAsync().and_then(|o| o.join());
                    recheck_after_skip(&ctx);
                }
                Cmd::Prev => {
                    // some apps (Apple Music) ignore the session request: press the media key instead
                    let ok = s.TrySkipPreviousAsync().and_then(|o| o.join()).unwrap_or(false);
                    if !ok {
                        crate::sys::media_key(0xB1); // VK_MEDIA_PREV_TRACK
                    }
                    recheck_after_skip(&ctx);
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
                            recheck_after_skip(&ctx);
                        } else {
                            refresh_audiobook(&ctx);
                        }
                    }
                }
                Cmd::DetectAudiobook(pending) => {
                    refresh_audiobook(&ctx);
                    pending.store(false, Ordering::Release);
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
    fn recheck_props(ctx: &Arc<Ctx>) {
        let Ok(session) = ctx.mgr.GetCurrentSession() else {
            return;
        };
        let Some(p) = session.TryGetMediaPropertiesAsync().and_then(|o| o.join()).ok() else {
            return;
        };
        let title = p.Title().map(|s| s.to_string()).unwrap_or_default();
        let artist = p.Artist().map(|s| s.to_string()).unwrap_or_default();
        let same = {
            let st = ctx.st.lock().unwrap();
            st.title == title && st.artist == artist
        };
        if !same {
            refresh_all(ctx);
        }
    }

    /// After Previous / Next, keep asking for the new title for a few seconds until it
    /// changes, instead of waiting for the player to announce it.
    fn recheck_after_skip(ctx: &Arc<Ctx>) {
        verify_later(ctx);
        let before = ctx.st.lock().unwrap().title.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            for ms in [200u64, 300, 500, 700, 1000, 1300] {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                recheck_props(&c);
                if c.st.lock().unwrap().title != before {
                    break;
                }
            }
        });
    }

    /// Subscribe to change events on every session we have not seen yet.
    fn hook_sessions(ctx: &Arc<Ctx>) {
        let Ok(list) = ctx.mgr.GetSessions() else {
            return;
        };
        for s in list {
            let key = s.as_raw() as usize;
            if !ctx.hooked.lock().unwrap().insert(key) {
                continue;
            }
            let c = ctx.clone();
            let _ = s.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                refresh_all(&c);
                Ok(())
            }));
            let c = ctx.clone();
            let _ = s.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                refresh_playback(&c);
                Ok(())
            }));
            let c = ctx.clone();
            let _ = s.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                refresh_playback(&c);
                Ok(())
            }));
        }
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

    /// Track info + artwork + playback.
    fn refresh_all(ctx: &Arc<Ctx>) {
        let _g = ctx.lock.lock().unwrap();
        let session = match ctx.mgr.GetCurrentSession() {
            Ok(s) => s,
            Err(_) => {
                let mut st = ctx.st.lock().unwrap();
                if st.has_session {
                    let gen = st.art_gen + 1;
                    let track_gen = st.track_gen + 1;
                    *st = MediaState::default();
                    st.art_gen = gen;
                    st.track_gen = track_gen;
                }
                drop(st);
                notify(ctx);
                return;
            }
        };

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

        // Always re-read the thumbnail: Apple Music and browsers often publish the
        // new track's title first and its artwork a moment later (browsers even
        // start with their own app icon), and no further "track changed" event
        // follows. Comparing bytes avoids needless redraws.
        let read_art = props
            .as_ref()
            .and_then(|p| p.Thumbnail().ok())
            .and_then(|t| read_thumb(&t))
            .map(Arc::new);

        let changed_track;
        {
            let mut st = ctx.st.lock().unwrap();
            let was_same = st.has_session && st.title == title && st.artist == artist
                && st.album == album && st.source_app_id == source_app_id;
            if !was_same {
                st.track_gen += 1;
                st.audiobook = None;
                st.reported_timeline = None;
                st.pos_ticks = 0;
                st.pos_stamp = 0;
                st.dur_ticks = 0;
                st.start_ticks = 0;
            }
            let album_changed = st.album != album;
            let old = st.art.clone();
            st.has_session = true;
            st.title = title.clone();
            st.artist = artist;
            st.album = album;
            st.app = app;
            st.source_app_id = source_app_id;
            let next = if was_same {
                // keep what we have unless a different image arrived
                read_art.or(old.clone())
            } else {
                // New track. If the image is byte-identical to the previous track's
                // but the album changed, it is the stale old cover: show none until
                // the real one arrives (the delayed re-reads below pick it up).
                let stale = matches!((&old, &read_art), (Some(o), Some(n)) if **o == **n)
                    && album_changed;
                if stale {
                    None
                } else {
                    read_art
                }
            };
            let differs = match (&old, &next) {
                (Some(o), Some(n)) => **o != **n,
                (None, None) => false,
                _ => true,
            };
            st.art = next;
            if differs {
                st.art_gen += 1;
            }
            changed_track = !was_same;
        }
        if changed_track {
            // Artwork often lands a little after the title; look again a few times.
            let c = ctx.clone();
            std::thread::spawn(move || {
                for ms in [700u64, 1500, 2500, 4000] {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    recheck_props(&c); // the title itself can lag too
                    refresh_art(&c, &title);
                }
            });
        }
        fill_playback(ctx, &session);
        notify(ctx);
        drop(_g);
        verify_later(ctx);
    }

    /// Re-read just the artwork for the track called `expect`.
    fn refresh_art(ctx: &Ctx, expect: &str) {
        let _g = ctx.lock.lock().unwrap();
        let Ok(session) = ctx.mgr.GetCurrentSession() else {
            return;
        };
        let Ok(props) = session.TryGetMediaPropertiesAsync().and_then(|o| o.join()) else {
            return;
        };
        if props.Title().map(|s| s.to_string()).unwrap_or_default() != expect {
            return; // the track moved on
        }
        let Some(new) = props
            .Thumbnail()
            .ok()
            .and_then(|t| read_thumb(&t))
        else {
            return;
        };
        let mut st = ctx.st.lock().unwrap();
        if st.art.as_ref().map(|a| **a == new).unwrap_or(false) {
            return;
        }
        st.art = Some(Arc::new(new));
        st.art_gen += 1;
        drop(st);
        notify(ctx);
    }

    fn refresh_playback(ctx: &Arc<Ctx>) {
        {
            let _g = ctx.lock.lock().unwrap();
            if let Ok(session) = ctx.mgr.GetCurrentSession() {
                fill_playback(ctx, &session);
                notify(ctx);
            }
        }
        verify_later(ctx);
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
                let _g = c.lock.lock().unwrap();
                if let Ok(session) = c.mgr.GetCurrentSession() {
                    fill_playback(&c, &session);
                    notify(&c);
                }
            }
            c.verifying.store(false, Ordering::Release);
        });
    }

    fn fill_playback(ctx: &Ctx, s: &Session) {
        let mut playing = false;
        let mut rate = 1.0f64;
        let (mut can_seek, mut can_prev, mut can_next) = (false, true, true);
        if let Ok(info) = s.GetPlaybackInfo() {
            playing = info
                .PlaybackStatus()
                .map(|x| x == Status::Playing)
                .unwrap_or(false);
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
        let mut st = ctx.st.lock().unwrap();
        st.sync_timeline(timeline, playing, rate, filetime_now());
        st.can_seek = can_seek;
        st.can_prev = can_prev;
        st.can_next = can_next;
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
