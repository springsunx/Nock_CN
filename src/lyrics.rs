//! Independent, opt-in LRC lyrics. Disk and HTTP work never run on the UI thread.
//! LRCLIB-compatible services provide lyrics, not the player's current line.
use crate::{background::Latest, media::MediaState};
use std::{path::PathBuf, sync::Arc};
use windows::Win32::Foundation::HWND;

pub(crate) mod probe;
mod script;
mod settings;
mod source;
pub(crate) use settings::{
    move_source, parse_sources, serialize_sources, Kind, Source, MAX_SOURCES,
};
pub(crate) const DEFAULT_SERVICE: &str = "https://lrclib.net";
pub(crate) const WM_READY: u32 = 0x8000 + 57;
pub(crate) const TIMER: usize = 72;
const MAX_TEXT: usize = 512 * 1024;
const MAX_LINES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Line {
    pub at_ms: u64,
    pub text: String,
}

fn stamp(s: &str) -> Option<u64> {
    let (minutes, seconds) = s.split_once(':')?;
    let (seconds, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if !digits(minutes)
        || !digits(seconds)
        || seconds.parse::<u64>().ok()? >= 60
        || (s.contains('.') && !digits(fraction))
    {
        return None;
    }
    let fraction: u64 = fraction
        .bytes()
        .take(3)
        .enumerate()
        .map(|(i, c)| u64::from(c - b'0') * [100, 10, 1][i])
        .sum();
    minutes
        .parse::<u64>()
        .ok()?
        .checked_mul(60_000)?
        .checked_add(seconds.parse::<u64>().ok()?.checked_mul(1000)?)?
        .checked_add(fraction)
}

pub(crate) fn parse_lrc(raw: &str) -> Vec<Line> {
    if raw.len() > MAX_TEXT {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut text_bytes = 0usize;
    let mut offset = 0i64;
    for raw in raw.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        if let Some(v) = rest
            .strip_prefix("[offset:")
            .and_then(|s| s.strip_suffix(']'))
        {
            if let Ok(value) = v.trim().parse() {
                offset = value;
            }
            continue;
        }
        let mut stamps = Vec::new();
        while let Some(tail) = rest.strip_prefix('[') {
            let Some((time, after)) = tail.split_once(']') else {
                break;
            };
            let Some(at) = stamp(time) else { break };
            if stamps.len() >= MAX_LINES {
                return Vec::new();
            }
            stamps.push(at);
            rest = after.trim_start();
        }
        // Preserve blank timed lines: they deliberately clear the previous verse.
        let text: String = rest
            .chars()
            .filter(|c| !c.is_control())
            .take(1000)
            .collect();
        text_bytes = text_bytes.saturating_add(text.len().saturating_mul(stamps.len()));
        if text_bytes > MAX_TEXT * 4 {
            return Vec::new();
        }
        for at_ms in stamps {
            if lines.len() >= MAX_LINES {
                return Vec::new();
            }
            lines.push(Line {
                at_ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|l| l.at_ms);
    let mut grouped: Vec<Line> = Vec::new();
    for line in lines {
        if let Some(last) = grouped.last_mut().filter(|l| l.at_ms == line.at_ms) {
            // Some bilingual LRC files put the original and translation at the same stamp.
            if !line.text.is_empty() && !last.text.split(" · ").any(|s| s == line.text) {
                let separator = if last.text.is_empty() { "" } else { " · " };
                if last.text.len() + separator.len() + line.text.len() <= 8000 {
                    last.text.push_str(separator);
                    last.text.push_str(&line.text);
                }
            }
        } else {
            grouped.push(line);
        }
    }
    // Merge translations before clamping: distinct earlier verses clamped to
    // zero must select the last verse, not become translations of each other.
    let mut adjusted: Vec<Line> = Vec::new();
    for mut line in grouped {
        line.at_ms =
            (i128::from(line.at_ms) - i128::from(offset)).clamp(0, i128::from(u64::MAX)) as u64;
        if let Some(previous) = adjusted.last_mut().filter(|l| l.at_ms == line.at_ms) {
            *previous = line;
        } else {
            adjusted.push(line);
        }
    }
    adjusted
}

pub(crate) fn current_line(lines: &[Line], pos_ms: u64) -> Option<&str> {
    lines
        .partition_point(|l| l.at_ms <= pos_ms)
        .checked_sub(1)
        .map(|i| lines[i].text.as_str())
        .filter(|s| !s.is_empty())
}

/// One timer at the next boundary; no frame-rate polling or network timer.
fn next_delay(lines: &[Line], position_ms: u64, playing: bool, rate: f64) -> Option<u32> {
    if !playing {
        return None;
    }
    let next = lines.get(lines.partition_point(|l| l.at_ms <= position_ms))?;
    let rate = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    };
    Some(
        ((next.at_ms - position_ms) as f64 / rate)
            .ceil()
            .clamp(16.0, 60_000.0) as u32,
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Query {
    title: String,
    artist: String,
    album: String,
    duration: u64,
}
impl Query {
    fn from_media(m: &MediaState) -> Option<Self> {
        if !m.has_track()
            || m.title.trim().is_empty()
            || [&m.title, &m.artist, &m.album]
                .iter()
                .any(|s| s.len() > 4096)
        {
            return None;
        }
        Some(Self {
            title: m.title.trim().into(),
            artist: m.artist.trim().into(),
            album: m.album.trim().into(),
            duration: (m.dur_ticks.max(0) as u64 + 5_000_000) / 10_000_000,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Identity {
    query: Query,
    source: String,
    generation: u64,
    sources: Vec<Source>,
    script: u8,
}
#[derive(Default, Clone)]
pub(super) struct Matches {
    items: Vec<Arc<[Line]>>,
    index: usize,
    manual: bool,
}
#[derive(Clone)]
pub(super) struct ChoiceCache {
    dir: PathBuf,
    key: String,
}
pub(super) struct Request {
    query: Query,
    sources: Vec<Source>,
    cache: PathBuf,
    script: u8,
    save: Option<(String, Matches)>,
}
#[derive(Default)]
pub(super) struct Loaded {
    lines: Arc<[Line]>,
    status: &'static str,
    choices: Matches,
    choice_cache: Option<ChoiceCache>,
    saved: bool,
}

#[derive(Default)]
pub(crate) struct Lyrics {
    worker: Option<Latest<Request, Loaded>>,
    identity: Option<Identity>,
    lines: Arc<[Line]>,
    choices: Matches,
    choice_cache: Option<ChoiceCache>,
    script: u8,
    raw_text: String,
    pub text: String,
    pub status: &'static str,
}
impl Lyrics {
    pub fn sync(
        &mut self,
        hwnd: HWND,
        m: &MediaState,
        enabled: bool,
        sources: &[Source],
        script: u8,
    ) -> bool {
        let query = if enabled { Query::from_media(m) } else { None };
        let script = script.min(2);
        match (&self.identity, &query) {
            (None, None) => return false,
            (Some(id), Some(q))
                if id.query == *q
                    && id.source == m.source_app_id
                    && id.generation == m.track_gen
                    && id.script == script
                    && id.sources == sources =>
            {
                return false
            }
            _ => {}
        }
        let identity = query.map(|query| Identity {
            query,
            source: m.source_app_id.clone(),
            generation: m.track_gen,
            sources: sources.to_vec(),
            script,
        });
        self.lines = Arc::default();
        self.choices = Matches::default();
        self.choice_cache = None;
        self.script = script.min(2);
        self.raw_text.clear();
        self.text.clear();
        self.status = "";
        self.identity = identity;
        if let Some(worker) = &mut self.worker {
            worker.cancel();
        }
        let Some(id) = &self.identity else {
            return true;
        };
        if self.worker.is_none() {
            self.worker = Latest::new_cancellable(hwnd, WM_READY, source::load);
        }
        if let Some(worker) = &mut self.worker {
            worker.submit(Request {
                query: id.query.clone(),
                sources: id.sources.clone(),
                // Resolve/create the data directory on the worker as well.
                cache: PathBuf::new(),
                script: id.script,
                save: None,
            });
            self.status = "正在查找歌词…";
        } else {
            self.status = "歌词后台服务不可用";
        }
        true
    }
    pub fn poll(&mut self) {
        if let Some(loaded) = self.worker.as_mut().and_then(Latest::poll) {
            if loaded.saved {
                return;
            }
            self.lines = loaded.lines;
            self.status = loaded.status;
            self.choices = loaded.choices;
            self.choice_cache = loaded.choice_cache;
        }
    }
    pub fn update(&mut self, m: &MediaState, now: i64) -> (bool, Option<u32>) {
        let position = (m.progress(now).0 * 1000.0).max(0.0) as u64;
        let next = current_line(&self.lines, position).unwrap_or("");
        let changed = self.raw_text != next;
        if changed {
            self.raw_text = next.into();
            self.text = script::convert(next, self.script);
        }
        (
            changed,
            next_delay(&self.lines, position, m.playing, m.rate),
        )
    }
    pub fn reload(&mut self) {
        self.identity = None;
    }
    pub fn choice_position(&self) -> Option<(usize, usize)> {
        (self.choices.items.len() > 1).then_some((self.choices.index + 1, self.choices.items.len()))
    }
    pub fn next_choice(&mut self) -> bool {
        if self.choices.items.len() < 2 {
            return false;
        }
        self.choices.index = (self.choices.index + 1) % self.choices.items.len();
        self.choices.manual = true;
        self.lines = self.choices.items[self.choices.index].clone();
        self.raw_text.clear();
        self.text.clear();
        if let (Some(worker), Some(cache), Some(identity)) =
            (&mut self.worker, &self.choice_cache, &self.identity)
        {
            worker.submit(Request {
                query: identity.query.clone(),
                sources: Vec::new(),
                cache: cache.dir.clone(),
                script: self.script,
                save: Some((cache.key.clone(), self.choices.clone())),
            });
        }
        true
    }
    #[cfg(test)]
    pub(crate) fn test_pending(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.pending())
    }
}

pub(crate) fn service_url(raw: &str) -> Option<String> {
    source::service_url(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lyrics_multiple_choices_cycle_and_convert_without_retiming() {
        let first = parse_lrc("[00:01]繁體第一\n[00:02]下一行");
        let second = parse_lrc("[00:01]简体第二\n[00:02]另一行");
        let mut lyrics = Lyrics {
            lines: first.clone().into(),
            choices: Matches {
                items: vec![first.into(), second.into()],
                ..Default::default()
            },
            script: 1,
            ..Default::default()
        };
        let mut m = MediaState::default();
        m.pos_ticks = 15_000_000;
        lyrics.update(&m, 0);
        assert_eq!(lyrics.text, "繁体第一");
        assert_eq!(lyrics.choice_position(), Some((1, 2)));
        assert!(lyrics.next_choice());
        lyrics.update(&m, 0);
        assert_eq!(lyrics.text, "简体第二");
        assert_eq!(lyrics.choice_position(), Some((2, 2)));
        assert!(lyrics.next_choice());
        lyrics.update(&m, 0);
        assert_eq!(lyrics.text, "繁体第一");
        assert_eq!(m.pos_ticks, 15_000_000);
        lyrics.choices.items.truncate(1);
        assert_eq!(lyrics.choice_position(), None);
        assert!(!lyrics.next_choice());
    }
    #[test]
    fn lyrics_lrc_offsets_bilingual_blanks_and_multiple_stamps() {
        let lines = parse_lrc("\u{feff}[ar:test]\n[00:02.5][00:04]original\n[00:02.500]译文\n[offset:+500]\n[00:03]\n[00:00.1]intro");
        assert_eq!(
            lines.iter().map(|l| l.at_ms).collect::<Vec<_>>(),
            [0, 2000, 2500, 3500]
        );
        assert_eq!(current_line(&lines, 1999), Some("intro"));
        assert_eq!(current_line(&lines, 2000), Some("original · 译文"));
        assert_eq!(current_line(&lines, 2500), None);
        assert_eq!(current_line(&lines, 3500), Some("original"));
        assert_eq!(parse_lrc("[offset:-500]\n[00:01]x")[0].at_ms, 1500);
        assert_eq!(current_line(&parse_lrc("[00:10]x"), 9999), None);
        assert_eq!(
            current_line(
                &parse_lrc("[offset:2000]\n[00:01]old\n[00:02]new\n[00:02]译文"),
                0
            ),
            Some("new · 译文")
        );
    }
    #[test]
    fn lyrics_reject_malformed_or_excessive_input() {
        for bad in [
            "[00:60]x",
            "[+1:20]x",
            "[00:01.]x",
            "[00:01.３]x",
            "[999999999999999999:59]x",
            "no timestamps",
        ] {
            assert!(parse_lrc(bad).is_empty(), "{bad}");
        }
        assert!(parse_lrc(&"x".repeat(MAX_TEXT + 1)).is_empty());
        assert!(parse_lrc(&"[00:01]x\n".repeat(MAX_LINES + 1)).is_empty());
    }
    #[test]
    fn lyrics_boundary_timer_pause_seek_and_rate() {
        let lines = parse_lrc("[00:01]one\n[00:02]two\n[00:04]three");
        assert_eq!(next_delay(&lines, 1000, true, 2.), Some(500));
        assert_eq!(next_delay(&lines, 1000, false, 1.), None);
        assert_eq!(next_delay(&lines, 4000, true, 1.), None);
        assert_eq!(current_line(&lines, 3000), Some("two"));
        assert_eq!(current_line(&lines, 1000), Some("one"));
    }
    #[test]
    fn lyrics_controller_rejects_stale_results_and_clears_on_disable() {
        use std::{
            sync::{
                atomic::{AtomicUsize, Ordering},
                mpsc, Arc,
            },
            time::Duration,
        };
        let started = Arc::new(AtomicUsize::new(0));
        let calls = started.clone();
        let (release, wait) = mpsc::channel();
        let worker = Latest::new(HWND::default(), WM_READY, move |_: Request| {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            if index == 0 {
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
            }
            Loaded {
                lines: parse_lrc(if index == 0 {
                    "[00:00]old"
                } else {
                    "[00:00]new"
                })
                .into(),
                status: "test",
                ..Default::default()
            }
        })
        .unwrap();
        let mut lyrics = Lyrics {
            worker: Some(worker),
            ..Default::default()
        };
        let mut m = MediaState::default();
        m.has_session = true;
        m.title = "old".into();
        m.track_gen = 1;
        assert!(lyrics.sync(HWND::default(), &m, true, &[Source::lrclib()], 0));
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while started.load(Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        m.title = "new".into();
        m.track_gen = 2;
        assert!(lyrics.sync(HWND::default(), &m, true, &[Source::lrclib()], 0));
        release.send(()).unwrap();
        while lyrics.status != "test" {
            lyrics.poll();
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        lyrics.update(&m, 0);
        assert_eq!(lyrics.text, "new");
        assert!(!lyrics.sync(HWND::default(), &m, true, &[Source::lrclib()], 0));
        assert!(lyrics.sync(HWND::default(), &m, false, &[Source::lrclib()], 0));
        assert_eq!(lyrics.text, "");
        assert!(lyrics.lines.is_empty());
        m.title = "back".into();
        lyrics.sync(HWND::default(), &m, true, &[Source::lrclib()], 0);
        lyrics.sync(HWND::default(), &m, false, &[Source::lrclib()], 0);
        lyrics.poll();
        assert!(lyrics.lines.is_empty());
    }
}
