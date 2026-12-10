//! Player-specific volume controls, including the Chrome Native Messaging host.

use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Controls::{TBM_SETPOS, TB_COMMANDTOINDEX, TB_GETBITMAP, TB_ISBUTTONCHECKED};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::chrome_volume;

pub(crate) const WM_PLAYER_VOLUME: u32 = 0x8000 + 13;
const FOOBAR_VOLUME_CLASS: PCWSTR = w!("Nock.FoobarVolume.v1");
const FOOBAR_READ: u32 = WM_APP + 1;
const FOOBAR_SET_VOLUME: u32 = WM_APP + 2;
const FOOBAR_SET_MUTE: u32 = WM_APP + 3;
const FOOBAR_MUTE_FLAG: i32 = 1 << 17;
const MPC_MUTE_COMMAND: usize = 909;
const MPC_VOLUME_CONTROL: i32 = 11020;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Player {
    Foobar,
    MpcHc,
    Chrome,
}

impl Player {
    pub(crate) fn from_source(source: &str) -> Option<Self> {
        let id = source.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
        let stem = id.strip_suffix(".exe").unwrap_or(&id);
        if stem == "foobar2000" || stem == "foobar2000 application"
            || id.contains("foobar2000_") && id.contains('!')
        {
            Some(Self::Foobar)
        } else if matches!(stem, "mpc-hc" | "mpc-hc64" | "mpc-hc-x64") {
            Some(Self::MpcHc)
        } else if stem == "chrome" {
            Some(Self::Chrome)
        } else {
            None
        }
    }

}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Volume {
    value: f64,
    min: f64,
    max: f64,
    db: bool,
    pub muted: bool,
    chrome_token: Option<i32>,
}

impl Volume {
    fn new(value: f64, min: f64, max: f64, db: bool, muted: bool) -> Option<Self> {
        if !value.is_finite() || !min.is_finite() || !max.is_finite() || !(max - min).is_finite() || min >= max {
            return None;
        }
        Some(Self { value: value.clamp(min, max), min, max, db, muted, chrome_token: None })
    }

    pub(crate) fn chrome_token(self) -> Option<i32> {
        self.chrome_token
    }

    pub(crate) fn fraction(self) -> f32 {
        if self.db {
            let floor = 10f64.powf((self.min - self.max) / 20.0);
            ((10f64.powf((self.value - self.max) / 20.0) - floor) / (1.0 - floor)) as f32
        } else {
            ((self.value - self.min) / (self.max - self.min)) as f32
        }
    }

    pub(crate) fn db(self) -> Option<f64> {
        self.db.then_some(self.value)
    }

    pub(crate) fn with_fraction(mut self, fraction: f32) -> Self {
        let fraction = f64::from(fraction.clamp(0.0, 1.0));
        self.value = if self.db {
            let floor = 10f64.powf((self.min - self.max) / 20.0);
            if fraction == 0.0 {
                self.min
            } else {
                (self.max + 20.0 * (floor + fraction * (1.0 - floor)).log10())
                    .clamp(self.min, self.max)
            }
        } else {
            self.min + fraction * (self.max - self.min)
        };
        self.muted = false;
        self
    }
}

#[derive(Clone, Copy, Default)]
struct Change {
    fraction: Option<f32>,
    muted: Option<bool>,
    chrome_token: Option<i32>,
}

#[derive(Default)]
struct Shared {
    watch: Option<(Player, String)>,
    pending: Change,
    selection: u64,
    revision: u64,
    volume: Option<Volume>,
}

pub(crate) struct Handle {
    wake: SyncSender<()>,
    shared: Arc<Mutex<Shared>>,
}

impl Handle {
    pub(crate) fn start(hwnd: isize) -> Self {
        let (wake, rx) = sync_channel(1);
        let shared = Arc::new(Mutex::new(Shared::default()));
        let worker = shared.clone();
        let _ = std::thread::Builder::new()
            .name("player-volume".into())
            .spawn(move || run(hwnd, &worker, rx));
        Self { wake, shared }
    }

    /// True when a different player has been selected or the media page closed.
    pub(crate) fn watch(&self, source: Option<&str>) -> bool {
        let watch = source.and_then(|id| Some((Player::from_source(id)?, id)));
        let mut state = self.shared.lock().unwrap();
        if state.watch.as_ref().map(|(player, id)| (*player, id.as_str())) == watch {
            return false;
        }
        state.watch = watch.map(|(player, id)| (player, id.to_owned()));
        state.pending = Change::default();
        state.volume = None;
        state.selection += 1;
        state.revision += 1;
        let _ = self.wake.try_send(());
        true
    }

    pub(crate) fn volume(&self) -> Option<Volume> {
        self.shared.lock().unwrap().volume
    }

    pub(crate) fn set_volume(&self, fraction: f32, chrome_token: Option<i32>) {
        self.change(Change { fraction: Some(fraction), muted: Some(false), chrome_token });
    }

    pub(crate) fn set_mute(&self, muted: bool, chrome_token: Option<i32>) {
        self.change(Change { fraction: None, muted: Some(muted), chrome_token });
    }

    fn change(&self, mut change: Change) {
        let mut state = self.shared.lock().unwrap();
        if state.watch.is_some() {
            if change.chrome_token == state.pending.chrome_token {
                change.fraction = change.fraction.or(state.pending.fraction);
                change.muted = change.muted.or(state.pending.muted);
            }
            state.pending = change;
            state.revision += 1;
            let _ = self.wake.try_send(());
        }
    }
}

fn run(hwnd: isize, shared: &Mutex<Shared>, rx: Receiver<()>) {
    loop {
        if shared.lock().unwrap().watch.is_some() {
            if rx.recv_timeout(Duration::from_millis(300)) == Err(RecvTimeoutError::Disconnected) {
                break;
            }
        } else if rx.recv().is_err() {
            break;
        }
        let (watch, selection, revision, change) = {
            let mut state = shared.lock().unwrap();
            (state.watch.clone(), state.selection, state.revision,
                std::mem::take(&mut state.pending))
        };
        let Some((player, source)) = watch else { continue };
        let is_write = change.fraction.is_some() || change.muted.is_some();
        let volume = Target::find(player, &source).and_then(|target| {
            let before = target.read()?;
            if !is_write {
                return Some(before);
            }
            if shared.lock().unwrap().selection == selection && before.chrome_token == change.chrome_token {
                target.write(before, change);
            }
            target.read()
        });
        let mut state = shared.lock().unwrap();
        if state.revision == revision && (state.volume != volume || is_write) {
            state.volume = volume;
            drop(state);
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_PLAYER_VOLUME, WPARAM(0), LPARAM(0));
            }
        }
    }
}


#[derive(Clone, Copy)]
enum Target {
    Foobar(HWND),
    MpcHc { main: HWND, toolbar: HWND, slider: HWND },
    Chrome(HWND),
}

impl Target {
    fn find(player: Player, source: &str) -> Option<Self> {
        match player {
            Player::Foobar => {
                let hwnd = player_window(Some(HWND_MESSAGE), FOOBAR_VOLUME_CLASS, source, &["foobar2000.exe"])?;
                Some(Self::Foobar(hwnd))
            }
            Player::MpcHc => {
                let main = player_window(None, w!("MediaPlayerClassicW"), source,
                    &["mpc-hc.exe", "mpc-hc64.exe", "mpc-hc-x64.exe"])?;
                let mut previous = None;
                while let Ok(toolbar) = unsafe {
                    FindWindowExW(Some(main), previous, w!("ToolbarWindow32"), PCWSTR::null())
                } {
                    previous = Some(toolbar);
                    let Ok(slider) = (unsafe {
                        FindWindowExW(Some(toolbar), None, w!("msctls_trackbar32"), PCWSTR::null())
                    }) else { continue };
                    if unsafe { GetDlgCtrlID(slider) } == MPC_VOLUME_CONTROL
                        && send(toolbar, TB_COMMANDTOINDEX, MPC_MUTE_COMMAND, 0).is_some_and(|i| i >= 0)
                    {
                        return Some(Self::MpcHc { main, toolbar, slider });
                    }
                }
                None
            }
            Player::Chrome => Some(Self::Chrome(chrome_window()?)),
        }
    }

    fn read(self) -> Option<Volume> {
        match self {
            Self::Foobar(hwnd) => decode_foobar_volume(send(hwnd, FOOBAR_READ, 0, 0)? as i32),
            Self::MpcHc { toolbar, slider, .. } => {
                let value = send(slider, WM_USER, 0, 0)?;
                // Recent MPC-HC versions update the icon immediately. MFC can
                // defer the check state while the player's window is inactive.
                let muted = match send(toolbar, TB_GETBITMAP, MPC_MUTE_COMMAND, 0)? {
                    24 => false,
                    25 => true,
                    _ => send(toolbar, TB_ISBUTTONCHECKED, MPC_MUTE_COMMAND, 0)? != 0,
                };
                Volume::new(value as f64, 0.0, 100.0, false, muted)
            }
            Self::Chrome(hwnd) => {
                let token = send(hwnd, chrome_volume::TOKEN, 0, 0)? as i32;
                let word = send(hwnd, chrome_volume::READ, 0, 0)? as usize;
                let value = word & !chrome_volume::MUTE_FLAG;
                if token <= 0 || !(1..=1001).contains(&value)
                    || send(hwnd, chrome_volume::TOKEN, 0, 0)? != token as isize
                {
                    return None;
                }
                let mut volume = Volume::new((value - 1) as f64, 0.0, 1000.0, false,
                    word & chrome_volume::MUTE_FLAG != 0)?;
                volume.chrome_token = Some(token);
                Some(volume)
            }
        }
    }

    fn write(self, before: Volume, change: Change) {
        match self {
            Self::Foobar(hwnd) => {
                if let Some(fraction) = change.fraction {
                    let db = before.with_fraction(fraction).value;
                    let value = ((db + 100.0) * 1000.0).round() as usize;
                    let _ = send(hwnd, FOOBAR_SET_VOLUME, value, 0);
                }
                if let Some(muted) = change.muted {
                    // The minimum is foobar2000's mute value. Don't toggle back to the
                    // previous level when the user has just pulled the slider to zero.
                    if muted || change.fraction.is_none() {
                        let _ = send(hwnd, FOOBAR_SET_MUTE, usize::from(muted), 0);
                    }
                }
            }
            Self::MpcHc { main, toolbar, slider } => {
                if let Some(fraction) = change.fraction {
                    let value = before.with_fraction(fraction).value.round() as usize;
                    if send(slider, TBM_SETPOS, 1, value as isize).is_some() {
                        let position = (value << 16) | SB_THUMBPOSITION.0 as usize;
                        // MPC-HC's volume control notifies its toolbar, which forwards the
                        // update to the player. Moving the thumb alone doesn't change audio.
                        let _ = send(toolbar, WM_HSCROLL, position, slider.0 as isize);
                    }
                }
                if change.muted.is_some_and(|muted| muted != before.muted) {
                    let _ = send(main, WM_COMMAND, MPC_MUTE_COMMAND, 0);
                }
            }
            Self::Chrome(hwnd) => {
                let Some(token) = before.chrome_token else { return };
                let value = change.fraction.map_or(1023, |fraction| {
                    (fraction.clamp(0.0, 1.0) * 1000.0).round() as usize
                });
                let mute = change.muted.map_or(0, |muted| 1 + usize::from(muted));
                let _ = send(hwnd, chrome_volume::CHANGE, value | (mute << 10), token as isize);
            }
        }
    }
}

fn chrome_window() -> Option<HWND> {
    let executable = std::env::current_exe().ok()?;
    let mut previous = None;
    let mut matched = None;
    while let Ok(window) = unsafe {
        FindWindowExW(Some(HWND_MESSAGE), previous, chrome_volume::CLASS, PCWSTR::null())
    } {
        previous = Some(window);
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)); }
        if crate::sys::process_matches_source(pid, executable.to_str()?)
            && send(window, chrome_volume::READ, 0, 0).is_some_and(|word| word != 0)
        {
            if matched.is_some() {
                return None;
            }
            matched = Some(window);
        }
    }
    matched
}

fn player_window(parent: Option<HWND>, class: PCWSTR, source: &str, names: &[&str]) -> Option<HWND> {
    let mut previous = None;
    let mut matched = None;
    let explicit_id = source.contains(['\\', '/', '!']);
    while let Ok(window) = unsafe { FindWindowExW(parent, previous, class, PCWSTR::null()) } {
        previous = Some(window);
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)); }
        let matches = crate::sys::process_matches_source(pid, source)
            || (!explicit_id && names.iter().any(|name| crate::sys::process_matches_source(pid, name)));
        if matches {
            if matched.is_some() {
                return None;
            }
            matched = Some(window);
        }
    }
    matched
}

fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<isize> {
    let mut result = 0usize;
    let sent = unsafe {
        SendMessageTimeoutW(hwnd, message, WPARAM(wparam), LPARAM(lparam),
            SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT, 120, Some(&mut result))
    };
    (sent.0 != 0).then_some(result as isize)
}

fn decode_foobar_volume(word: i32) -> Option<Volume> {
    let encoded = word & !FOOBAR_MUTE_FLAG;
    if !(1..=100001).contains(&encoded) {
        return None;
    }
    Volume::new(f64::from(encoded - 1) / 1000.0 - 100.0, -100.0, 0.0, true,
        word & FOOBAR_MUTE_FLAG != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_players_and_converts_their_reported_volume() {
        assert_eq!(Player::from_source(r"D:\Players\foobar2000.exe"), Some(Player::Foobar));
        assert_eq!(Player::from_source("MPC-HC64"), Some(Player::MpcHc));
        assert_eq!(Player::from_source("Chrome.exe"), Some(Player::Chrome));
        assert_eq!(Player::from_source("Spotify"), None);
        let original = decode_foobar_volume(77001).unwrap();
        assert_eq!(original.db(), Some(-23.0));
        assert!((original.with_fraction(original.fraction()).value - original.value).abs() < 0.001);
        assert_eq!(original.with_fraction(0.0).db(), Some(-100.0));
        assert_eq!(original.with_fraction(1.0).db(), Some(0.0));
        assert!(decode_foobar_volume(FOOBAR_MUTE_FLAG | 1).unwrap().muted);
        assert!(decode_foobar_volume(0).is_none());
    }

    #[test]
    #[ignore = "requires isolated foobar2000 and MPC-HC portable instances"]
    fn native_player_volume_syncs_both_ways() {
        let handle = Handle::start(0);
        let mut tested = false;
        let wait_for = |check: &dyn Fn(Volume) -> bool| {
            for _ in 0..40 {
                if let Some(value) = handle.volume().filter(|volume| check(*volume)) {
                    return value;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("player volume did not converge, got {:?}", handle.volume());
        };
        for (player, env) in [(Player::Foobar, "NOCK_TEST_FOOBAR_EXE"), (Player::MpcHc, "NOCK_TEST_MPC_EXE")] {
            let Ok(source) = std::env::var(env) else { continue };
            tested = true;
            assert!(handle.watch(Some(&source)));
            let target = Target::find(player, &source).expect(env);
            let initial = target.read().unwrap();
            wait_for(&|v| v == initial);

            handle.set_volume(0.30, None);
            wait_for(&|v| (v.fraction() - 0.30).abs() < 0.015 && !v.muted);
            assert!((target.read().unwrap().fraction() - 0.30).abs() < 0.015);
            handle.set_mute(true, None);
            wait_for(&|v| v.muted);
            assert!(target.read().unwrap().muted);
            target.write(target.read().unwrap(), Change {
                fraction: Some(0.65), muted: Some(false), ..Default::default()
            });
            wait_for(&|v| (v.fraction() - 0.65).abs() < 0.015 && !v.muted);

            if player == Player::Foobar {
                handle.set_volume(0.0, None);
                let minimum = wait_for(&|v| v.fraction() == 0.0);
                assert!(minimum.muted);
            }
        }
        assert!(tested, "set an isolated player executable path");
        assert!(handle.watch(Some("chrome.exe")));
        assert!(handle.volume().is_none());
    }
}

