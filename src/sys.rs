//! Small wrappers around the Windows calls the notch uses for its actions.
//! Everything here runs only in response to a user action or a Windows event.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{GetOEMCP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioMeterInformation};
use windows::Win32::Media::Audio::*;
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::Storage::Packaging::Appx::{GetApplicationUserModelId, GetPackageFamilyName};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimePreciseAsFileTime};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Posted when the background brightness query finished.
/// WPARAM = 1 if supported, LPARAM = percent.
pub const WM_BRIGHT: u32 = 0x8000 + 2; // WM_APP + 2

#[derive(Clone, Copy)]
pub struct DiskSpace {
    /// A is 0, Z is 25.
    pub drive: u8,
    pub total: u64,
    pub available: u64,
}

pub fn fixed_disks() -> Vec<DiskSpace> {
    const DRIVE_FIXED: u32 = 3;
    let mounted = unsafe { GetLogicalDrives() };
    (0..26).filter_map(|drive| {
        if mounted & (1 << drive) == 0 { return None; }
        let root = [u16::from(b'A' + drive), b':' as u16, b'\\' as u16, 0];
        let root = PCWSTR(root.as_ptr());
        let (mut total, mut available) = (0u64, 0u64);
        unsafe {
            if GetDriveTypeW(root) != DRIVE_FIXED { return None; }
            GetDiskFreeSpaceExW(root, Some(&mut available), Some(&mut total), None).ok()?;
        }
        (total > 0).then_some(DiskSpace { drive, total, available: available.min(total) })
    }).collect()
}

const CF_UNICODETEXT: u32 = 13;

// ------------------------------------------------------------------ volume

thread_local! {
    static ENUMERATOR: RefCell<Option<IMMDeviceEnumerator>> = const { RefCell::new(None) };
    static ENDPOINT: RefCell<Option<(IAudioEndpointVolume, String)>> = const { RefCell::new(None) };
}

fn audio_enumerator() -> Option<IMMDeviceEnumerator> {
    ENUMERATOR.with(|enumerator| {
        let mut cached = enumerator.borrow_mut();
        if cached.is_none() {
            *cached = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok();
        }
        cached.clone()
    })
}

/// The volume control of whatever output device is the default *right now*. The
/// default is looked up on every call (it is cheap) and the control is re-bound
/// the moment it changes, so switching between laptop speakers, Bluetooth or a
/// monitor is followed immediately.
fn endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let en = audio_enumerator()?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        let id_ptr = dev.GetId().ok()?;
        let id = id_ptr.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(id_ptr.0 as *const _));
        ENDPOINT.with(|e| {
            let same = e.borrow().as_ref().map(|(_, cur)| *cur == id).unwrap_or(false);
            if !same {
                let ep = dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?;
                *e.borrow_mut() = Some((ep, id));
            }
            e.borrow().as_ref().map(|(ep, _)| ep.clone())
        })
    }
}

fn drop_endpoint() {
    ENDPOINT.with(|e| *e.borrow_mut() = None);
    ENUMERATOR.with(|e| *e.borrow_mut() = None);
}

/// (volume 0..1, muted)
pub fn get_volume() -> Option<(f32, bool)> {
    let ep = endpoint()?;
    unsafe {
        let v = ep.GetMasterVolumeLevelScalar();
        let m = ep.GetMute();
        match (v, m) {
            (Ok(v), Ok(m)) => Some((v, m.as_bool())),
            _ => {
                drop_endpoint(); // default device probably changed
                None
            }
        }
    }
}

pub fn set_volume(v: f32) {
    if let Some(ep) = endpoint() {
        unsafe {
            if ep
                .SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null())
                .is_err()
            {
                drop_endpoint();
            }
        }
    }
}

pub fn set_mute(m: bool) {
    if let Some(ep) = endpoint() {
        unsafe {
            let _ = ep.SetMute(m, std::ptr::null());
        }
    }
}

/// Mixer sessions for one media source, with active sessions first.
pub(crate) struct AppAudio(Vec<ISimpleAudioVolume>);

impl AppAudio {
    pub(crate) fn for_source(source: &str) -> Option<Self> {
        if source.is_empty() {
            return None;
        }
        let enumerator = audio_enumerator()?;
        let mut matched_processes = HashMap::new();
        let mut active = Vec::new();
        let mut inactive = Vec::new();
        unsafe {
            // Include apps routed to another output by Windows' volume mixer.
            let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
            for i in 0..devices.GetCount().ok()? {
                let Ok(device) = devices.Item(i) else { continue };
                let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
                for j in 0..sessions.GetCount().unwrap_or(0) {
                    let Ok(session) = sessions.GetSession(j) else { continue };
                    let Ok(state) = session.GetState() else { continue };
                    if state == AudioSessionStateExpired {
                        continue;
                    }
                    let Ok(control) = session.cast::<IAudioSessionControl2>() else { continue };
                    if control.IsSystemSoundsSession() != S_FALSE {
                        continue;
                    }
                    let Ok(pid) = control.GetProcessId() else { continue };
                    if !*matched_processes.entry(pid).or_insert_with(|| process_matches_source(pid, source)) {
                        continue;
                    }
                    let Ok(volume) = session.cast::<ISimpleAudioVolume>() else { continue };
                    if state == AudioSessionStateActive {
                        active.push(volume);
                    } else {
                        inactive.push(volume);
                    }
                }
            }
        }
        active.extend(inactive);
        (!active.is_empty()).then_some(Self(active))
    }

    pub(crate) fn state(&self) -> Option<(f32, bool)> {
        let mut state = None;
        for channel in &self.0 {
            if let (Ok(level), Ok(muted)) = unsafe { (channel.GetMasterVolume(), channel.GetMute()) } {
                state.get_or_insert((level, true)).1 &= muted.as_bool();
            }
        }
        state
    }

    pub(crate) fn set_volume(&self, value: f32) {
        for channel in &self.0 {
            unsafe {
                if channel.SetMasterVolume(value.clamp(0.0, 1.0), std::ptr::null()).is_ok()
                    && channel.GetMute().is_ok_and(|muted| muted.as_bool())
                {
                    let _ = channel.SetMute(false, std::ptr::null());
                }
            }
        }
    }

    pub(crate) fn set_mute(&self, muted: bool) {
        for channel in &self.0 {
            unsafe { let _ = channel.SetMute(muted, std::ptr::null()); }
        }
    }
}

pub(crate) fn process_matches_source(pid: u32, source: &str) -> bool {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let matches = if let Some((family, _)) = source.split_once('!') {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            if GetApplicationUserModelId(process, &mut len, Some(PWSTR(buf.as_mut_ptr()))) == ERROR_SUCCESS {
                String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]).eq_ignore_ascii_case(source)
            } else {
                // Some packaged apps put their audio stream in a package helper.
                len = buf.len() as u32;
                GetPackageFamilyName(process, &mut len, Some(PWSTR(buf.as_mut_ptr()))) == ERROR_SUCCESS
                    && String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]).eq_ignore_ascii_case(family)
            }
        } else {
            process_image(process).is_some_and(|image| desktop_source_matches(source, &image))
        };
        let _ = CloseHandle(process);
        matches
    }
}

pub(crate) fn media_title_matches(caption: &str, lowercase_title: &str) -> bool {
    if lowercase_title.is_empty() { return false; }
    let name = caption.to_lowercase();
    name.match_indices(lowercase_title).any(|(start, _)| {
        let end = start + lowercase_title.len();
        !name[..start].ends_with(char::is_alphanumeric)
            && !name[end..].starts_with(char::is_alphanumeric)
    })
}

#[test]
fn media_titles_allow_site_suffixes_but_not_partial_words() {
    assert!(media_title_matches("正在播放：夜曲 - 哔哩哔哩", "夜曲"));
    assert!(media_title_matches("(3) Track Name - YouTube", "track name"));
    assert!(!media_title_matches("夜曲合集", "夜曲"));
    assert!(!media_title_matches("Songbook", "song"));
    assert!(!media_title_matches("首页", ""));
}

// A session identifies an application, not necessarily a single window.
// Require a unique best match instead of relying on enumeration order.
fn player_candidate<T: Copy>(windows: &[(T, String, bool)], title: &str) -> Option<T> {
    let title = title.trim().to_lowercase();
    let mut best = None;
    let mut result = None;
    for (window, caption, visible) in windows {
        let rank = (media_title_matches(caption, &title), *visible);
        if best < Some(rank) {
            best = Some(rank);
            result = Some(*window);
        } else if best == Some(rank) {
            result = None;
        }
    }
    result
}

pub(crate) fn activate_player(source: &str, title: &str, preferred: Option<HWND>) -> bool {
    if source.is_empty() { return false; }
    let source = if source.eq_ignore_ascii_case("edge") { "msedge.exe" } else { source };
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE).0 == 0
            && (ex & WS_EX_APPWINDOW.0 != 0 || GetWindow(hwnd, GW_OWNER).is_err())
        {
            (*(data.0 as *mut Vec<HWND>)).push(hwnd);
        }
        true.into()
    }
    let mut windows = Vec::<HWND>::new();
    let mut candidates = Vec::new();
    let mut processes = HashMap::new();
    unsafe {
        let data = LPARAM(&mut windows as *mut _ as isize);
        if let Some(hwnd) = preferred {
            let _ = collect(hwnd, data);
        } else if EnumWindows(Some(collect), data).is_err() {
            return false;
        }
        for hwnd in windows {
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() || !*processes.entry(pid).or_insert_with(|| process_matches_source(pid, source)) {
                continue;
            }
            let visible = IsWindowVisible(hwnd).as_bool();
            // Tray players may hide their main window. Never expose hidden helper popups.
            if !visible && GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_SYSMENU.0 == 0 {
                continue;
            }
            let mut buf = [0u16; 1024];
            let len = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
            if len > 0 {
                candidates.push(((hwnd, pid), String::from_utf16_lossy(&buf[..len]), visible));
            }
        }
        let Some((hwnd, pid)) = player_candidate(&candidates, title) else { return false };
        let mut current = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut current));
        if current != pid { return false; }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
        }
        SetForegroundWindow(hwnd).as_bool() || GetForegroundWindow() == hwnd
    }
}

#[test]
fn player_window_requires_a_unique_best_match() {
    let windows = [
        (1, "播放器".into(), false),
        (2, "首页 - 浏览器".into(), true),
        (3, "曲名 - 浏览器".into(), true),
        (4, "曲名 - 第二个窗口".into(), true),
    ];
    assert_eq!(player_candidate(&windows[..0], ""), None);
    assert_eq!(player_candidate(&windows[..1], ""), Some(1));
    assert_eq!(player_candidate(&windows[..2], ""), Some(2));
    assert_eq!(player_candidate(&windows[..3], "未知"), None);
    assert_eq!(player_candidate(&windows[..3], "曲名"), Some(3));
    assert_eq!(player_candidate(&windows, "曲名"), None);
}

fn desktop_source_matches(source: &str, image: &str) -> bool {
    let normalize = |path: &str| {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        path.replace('/', "\\").to_ascii_lowercase()
    };
    let source = normalize(source);
    if source.contains('\\') {
        return normalize(image) == source;
    }
    let image = Path::new(image);
    let Some(exe) = image.file_name().and_then(|name| name.to_str()) else { return false };
    source.eq_ignore_ascii_case(exe)
        || image.file_stem().and_then(|name| name.to_str()).is_some_and(|stem| source.eq_ignore_ascii_case(stem))
        || (exe.eq_ignore_ascii_case("firefox.exe")
            && (source == "308046b0af4a39cb" || source.starts_with("mozilla.firefox.")))
}

#[test]
fn media_source_matches_only_the_expected_desktop_app() {
    assert!(desktop_source_matches("foobar2000", r"C:\Players\foobar2000.EXE"));
    assert!(desktop_source_matches("chrome", r"C:\Browsers\Chrome.exe"));
    assert!(desktop_source_matches(r"C:\Players\foobar2000.exe", r"c:\players\Foobar2000.exe"));
    assert!(!desktop_source_matches(r"C:\Players\foobar2000.exe", r"D:\Players\foobar2000.exe"));
    assert!(!desktop_source_matches("foobar2000", r"C:\Players\foobar2000-updater.exe"));
    assert!(desktop_source_matches("308046B0AF4A39CB", r"C:\Browsers\firefox.exe"));
    assert!(!desktop_source_matches("308046B0AF4A39CB", r"C:\Browsers\Chrome.exe"));
}

pub(crate) fn process_image(process: HANDLE) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Default microphone's current mute state.
pub fn mic_muted() -> bool {
    mic_endpoint().and_then(|ep| unsafe { ep.GetMute().ok() }).is_some_and(|m| m.as_bool())
}

fn mic_endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = en.GetDefaultAudioEndpoint(eCapture, eConsole).ok()?;
        dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

// -------------------------------------------------------------- brightness
// Internal laptop panels are only reachable through WMI. Spawning PowerShell
// is slow (~0.3 s) but only happens on open / on slider release, never idle.

pub(crate) fn powershell(cmd: &str) -> Option<String> {
    use std::process::{Command, Stdio};
    let mut c = Command::new("powershell.exe");
    // -EncodedCommand (base64 of UTF-16) sidesteps every quoting problem.
    let utf16: Vec<u8> = cmd.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let encoded = base64(&utf16);
    c.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encoded,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = match c.output() {
        Ok(o) => o,
        Err(e) => {
            log_brightness(&format!("could not start powershell: {e}"));
            return None;
        }
    };
    if !out.status.success() {
        log_brightness(&format!(
            "powershell failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
        return None;
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        log_brightness(&format!("powershell warning: {}", err.trim()));
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Brightness problems are written to %APPDATA%\Notch\brightness.log.
/// Press and release a media key (play/pause 0xB3, next 0xB0, previous 0xB1).
pub fn media_key(vk: u16) {
    unsafe {
        let key = |up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(&[key(false), key(true)], std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn log_media(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::store::data_dir().join("media.log")) {
        let _ = writeln!(f, "{msg}");
    }
}

fn log_brightness(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(crate::store::data_dir().join("brightness.log"))
    {
        let _ = writeln!(f, "{msg}");
    }
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() * 4 / 3 + 4);
    for ch in data.chunks(3) {
        let b = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if ch.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if ch.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

// Native path: the display driver's own IOCTLs on \\.\LCD. Takes a millisecond, no
// process to start. Works for built-in laptop panels; anything else falls back to
// the slower WMI route below.

const IOCTL_SUPPORTED: u32 = 0x0023_0406;
const IOCTL_QUERY: u32 = 0x0023_0408;
const IOCTL_SET: u32 = 0x0023_040C;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct DisplayBrightness {
    policy: u8, // 1 = AC, 2 = DC, 3 = both
    ac: u8,
    dc: u8,
}

fn lcd_open() -> Option<HANDLE> {
    use windows::Win32::Storage::FileSystem::*;
    unsafe {
        CreateFileW(
            w!("\\\\.\\LCD"),
            0xC000_0000, // GENERIC_READ | GENERIC_WRITE
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()
    }
}

fn lcd_levels(h: HANDLE) -> Vec<u8> {
    use windows::Win32::System::IO::DeviceIoControl;
    let mut buf = [0u8; 256];
    let mut n = 0u32;
    unsafe {
        if DeviceIoControl(
            h,
            IOCTL_SUPPORTED,
            None,
            0,
            Some(buf.as_mut_ptr() as *mut _),
            buf.len() as u32,
            Some(&mut n),
            None,
        )
        .is_err()
        {
            return Vec::new();
        }
    }
    buf[..(n as usize).min(256)].to_vec()
}

fn native_brightness_get() -> Option<u32> {
    use windows::Win32::System::IO::DeviceIoControl;
    let h = lcd_open()?;
    let mut b = DisplayBrightness::default();
    let mut n = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_QUERY,
            None,
            0,
            Some(&mut b as *mut _ as *mut _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut n),
            None,
        )
        .is_ok()
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    if !ok {
        return None;
    }
    // On battery the DC level is the live one.
    let on_ac = battery_info().map(|x| x.plugged).unwrap_or(true);
    Some(if on_ac { b.ac } else { b.dc } as u32)
}

fn native_brightness_set(percent: u32) -> bool {
    use windows::Win32::System::IO::DeviceIoControl;
    let Some(h) = lcd_open() else { return false };
    let levels = lcd_levels(h);
    // The driver only accepts its own levels, so snap to the nearest one.
    let want = percent.min(100) as i32;
    let v = levels
        .iter()
        .copied()
        .min_by_key(|l| (*l as i32 - want).abs())
        .unwrap_or(want as u8);
    let b = DisplayBrightness { policy: 3, ac: v, dc: v };
    let mut n = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_SET,
            Some(&b as *const _ as *const _),
            std::mem::size_of::<DisplayBrightness>() as u32,
            None,
            0,
            Some(&mut n),
            None,
        )
        .is_ok()
    };
    unsafe {
        let _ = CloseHandle(h);
    }
    if !ok {
        log_brightness("native brightness set failed, falling back to WMI");
    }
    ok
}

pub fn brightness_load(hwnd: isize) {
    std::thread::spawn(move || {
        let v = native_brightness_get().or_else(|| {
            powershell(
                "$b = (Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBrightness; if ($null -eq $b) { $b = (Get-WmiObject -Namespace root/WMI -Class WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBrightness }; Write-Output $b",
            )
            .and_then(|s| {
                let t = s.trim().to_string();
                let p = t.parse::<u32>().ok();
                if p.is_none() {
                    log_brightness(&format!("brightness query returned: {:?}", t));
                }
                p
            })
        });
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut _)),
                WM_BRIGHT,
                WPARAM(v.is_some() as usize),
                LPARAM(v.unwrap_or(0) as isize),
            );
        }
    });
}

static BRI_PENDING: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
static BRI_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set the brightness. Safe to call many times while dragging: calls are coalesced
/// so only the latest value is applied, one at a time.
pub fn brightness_set(percent: u32) {
    use std::sync::atomic::Ordering::SeqCst;
    BRI_PENDING.store(percent.min(100) as i32, SeqCst);
    if BRI_RUNNING.swap(true, SeqCst) {
        return;
    }
    std::thread::spawn(|| loop {
        let v = BRI_PENDING.swap(-1, SeqCst);
        if v >= 0 {
            if !native_brightness_set(v as u32) {
                let _ = powershell(&format!(
                    "Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=1;Brightness={}}}",
                    v
                ));
            }
            continue;
        }
        BRI_RUNNING.store(false, SeqCst);
        // a call may have slipped in between the swap and the store
        if BRI_PENDING.load(SeqCst) >= 0 && !BRI_RUNNING.swap(true, SeqCst) {
            continue;
        }
        break;
    });
}

// ------------------------------------------------------- status bar helpers

/// True when Windows is set to the light theme for the system UI (taskbar etc.).
pub fn light_theme() -> bool {
    light_mode(w!("SystemUsesLightTheme")).unwrap_or(false)
}

/// Apps can use a different mode than the Windows taskbar.
pub(crate) fn apps_light_theme() -> bool {
    light_mode(w!("AppsUseLightTheme")).unwrap_or(true)
}

fn light_mode(name: PCWSTR) -> Option<bool> {
    unsafe {
        let mut v = 0u32;
        let mut n = 4u32;
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut n),
        );
        (r == ERROR_SUCCESS).then_some(v == 1)
    }
}

/// True while some app is using the microphone (Windows records it in the privacy
/// consent store: an app that is recording has a start time and no stop time yet).
pub fn mic_in_use() -> bool {
    mic_session_active() || mic_in_use_registry()
}

/// True when some other process has an active capture stream on any microphone.
/// Unlike the registry log this is live, so it also sees apps like Sound Recorder.
fn mic_session_active() -> bool {
    use windows::Win32::Media::Audio::{AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2};
    let pid = std::process::id();
    unsafe {
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return false };
        let Ok(devices) = en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else { return false };
        for index in 0..devices.GetCount().unwrap_or(0) {
            let Ok(dev) = devices.Item(index) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(c) = list.GetSession(i) else { continue };
                if c.GetState().ok() != Some(AudioSessionStateActive) {
                    continue;
                }
                if let Ok(c2) = c.cast::<IAudioSessionControl2>() {
                    if c2.GetProcessId().unwrap_or(0) != pid && c2.IsSystemSoundsSession() != S_OK {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn mic_in_use_registry() -> bool {
    const BASE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
    let qword = |path: &str, name: PCWSTR| -> Option<u64> {
        let mut v = 0u64;
        let mut n = 8u32;
        let p = HSTRING::from(path);
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, &p, name, RRF_RT_REG_QWORD, None, Some(&mut v as *mut u64 as *mut _), Some(&mut n)) };
        (r == ERROR_SUCCESS).then_some(v)
    };
    let subkeys = |path: &str| -> Vec<String> {
        let mut out = Vec::new();
        let p = HSTRING::from(path);
        unsafe {
            let mut k = HKEY::default();
            if RegOpenKeyExW(HKEY_CURRENT_USER, &p, None, KEY_READ, &mut k) != ERROR_SUCCESS {
                return out;
            }
            for i in 0.. {
                let mut buf = [0u16; 512];
                let mut n = buf.len() as u32;
                if RegEnumKeyExW(k, i, Some(PWSTR(buf.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                    break;
                }
                out.push(String::from_utf16_lossy(&buf[..n as usize]));
            }
            let _ = RegCloseKey(k);
        }
        out
    };
    let mut paths: Vec<String> = Vec::new();
    for name in subkeys(BASE) {
        if name == "NonPackaged" {
            paths.extend(subkeys(&format!("{BASE}\\NonPackaged")).into_iter().map(|n| format!("{BASE}\\NonPackaged\\{n}")));
        } else {
            paths.push(format!("{BASE}\\{name}"));
        }
    }
    paths.iter().any(|p| qword(p, w!("LastUsedTimeStart")).unwrap_or(0) != 0 && qword(p, w!("LastUsedTimeStop")) == Some(0))
}

pub const WM_MIC: u32 = 0x8000 + 11; // WM_APP + 11

const MIC_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// Post WM_MIC whenever Windows changes the microphone consent store (an app starting or
/// stopping recording). The thread sleeps inside the registry wait, so it costs nothing idle.
pub fn watch_mic(hwnd: isize) {
    std::thread::spawn(move || loop {
        unsafe {
            let mut k = HKEY::default();
            let key = HSTRING::from(MIC_KEY);
            if RegOpenKeyExW(HKEY_CURRENT_USER, &key, None, KEY_NOTIFY, &mut k) != ERROR_SUCCESS {
                std::thread::sleep(std::time::Duration::from_secs(30)); // no app has used the mic yet
                continue;
            }
            let r = RegNotifyChangeKeyValue(k, true, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_CHANGE_NAME, None, false);
            let _ = RegCloseKey(k);
            if r == ERROR_SUCCESS {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_MIC, WPARAM(0), LPARAM(0));
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300)); // one burst of writes = one update
    });
}

/// Tells the window when a microphone session appears or starts/stops capturing.
#[windows::core::implement(windows::Win32::Media::Audio::IAudioSessionEvents)]
struct MicEvents(isize);

impl windows::Win32::Media::Audio::IAudioSessionEvents_Impl for MicEvents_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _: windows::Win32::Media::Audio::AudioSessionState) -> Result<()> {
        post_mic(self.0);
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: windows::Win32::Media::Audio::AudioSessionDisconnectReason) -> Result<()> {
        post_mic(self.0);
        Ok(())
    }
}

#[windows::core::implement(windows::Win32::Media::Audio::IAudioSessionNotification)]
struct MicNotify(isize);

impl windows::Win32::Media::Audio::IAudioSessionNotification_Impl for MicNotify_Impl {
    fn OnSessionCreated(&self, new: Ref<windows::Win32::Media::Audio::IAudioSessionControl>) -> Result<()> {
        if let Some(c) = new.as_ref() {
            watch_session(c, self.0);
        }
        post_mic(self.0);
        Ok(())
    }
}

fn post_mic(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_MIC, WPARAM(0), LPARAM(0));
    }
}

fn watch_session(c: &windows::Win32::Media::Audio::IAudioSessionControl, hwnd: isize) {
    use windows::Win32::Media::Audio::IAudioSessionEvents;
    let ev: IAudioSessionEvents = MicEvents(hwnd).into();
    unsafe {
        let _ = c.RegisterAudioSessionNotification(&ev);
    }
    // the endpoint keeps the registration alive only while we hold both; leak them (a few per run)
    std::mem::forget(ev);
    std::mem::forget(c.clone());
}

/// Event-driven live mic watcher: new capture sessions and their start/stop post WM_MIC.
/// Runs on its own COM thread and sleeps; costs nothing while idle.
pub fn watch_mic_sessions(hwnd: isize) {
    std::thread::spawn(move || unsafe {
        use windows::Win32::Media::Audio::{IAudioSessionManager2, IAudioSessionNotification};
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return };
        let mut keep = Vec::new();
        for role in [eConsole, eCommunications] {
            let Ok(dev) = en.GetDefaultAudioEndpoint(eCapture, role) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let n: IAudioSessionNotification = MicNotify(hwnd).into();
            let _ = mgr.RegisterSessionNotification(&n);
            if let Ok(list) = mgr.GetSessionEnumerator() {
                for i in 0..list.GetCount().unwrap_or(0) {
                    if let Ok(c) = list.GetSession(i) {
                        watch_session(&c, hwnd);
                    }
                }
            }
            keep.push((mgr, n));
        }
        loop {
            std::thread::park();
        }
    });
}

pub struct BatteryInfo {
    pub percent: u8,
    pub charging: bool,
    pub plugged: bool,
    pub secs_left: Option<u32>,
    pub saver: bool,
}

/// None on machines without a battery.
pub fn battery_info() -> Option<BatteryInfo> {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    unsafe {
        let mut s = SYSTEM_POWER_STATUS::default();
        GetSystemPowerStatus(&mut s).ok()?;
        if s.BatteryFlag & 128 != 0 || s.BatteryLifePercent > 100 {
            return None;
        }
        Some(BatteryInfo {
            percent: s.BatteryLifePercent,
            charging: s.BatteryFlag & 8 != 0,
            plugged: s.ACLineStatus == 1,
            secs_left: (s.BatteryLifeTime != u32::MAX).then_some(s.BatteryLifeTime),
            saver: s.SystemStatusFlag == 1,
        })
    }
}

/// Last input's wrapping millisecond tick, for comparing actual event times.
pub fn last_input_tick() -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    unsafe {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        GetLastInputInfo(&mut li).as_bool().then_some(li.dwTime)
    }
}
/// Seconds since the last keyboard or mouse input.
pub fn idle_secs() -> u32 {
    last_input_tick().map_or(0, |tick| unsafe { windows::Win32::System::SystemInformation::GetTickCount() }.wrapping_sub(tick) / 1000)
}

/// (percent, charging) or None on machines without a battery.
pub fn battery() -> Option<(u8, bool)> {
    battery_info().map(|b| (b.percent, b.charging || b.plugged))
}

/// Posted when the Wi-Fi name lookup finished.
pub const WM_POP: u32 = 0x8000 + 5; // WM_APP + 5

#[derive(Clone, Default)]
pub struct WifiNet {
    pub ssid: String,
    pub signal: u32,
    pub secure: bool,
    pub saved: bool,
    /// Authentication as reported by Windows, e.g. "WPA2-Personal".
    pub auth: String,
}

#[derive(Clone, Default)]
pub struct WifiState {
    pub connected: Option<String>,
    pub nets: Vec<WifiNet>,
    /// Network we are currently trying to join.
    pub busy: Option<String>,
    /// Outcome of the last connect attempt (text, success); taken by the UI.
    pub last: Option<(String, bool)>,
}

pub static WIFI: std::sync::Mutex<WifiState> = std::sync::Mutex::new(WifiState {
    connected: None,
    nets: Vec::new(),
    busy: None,
    last: None,
});

/// Run `netsh` with a raw argument string (so quotes around names survive).
fn netsh(args: &str) -> String {
    use std::process::{Command, Stdio};
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("netsh");
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    c.raw_arg(args).creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let Ok(output) = c.output() else {
        return String::new();
    };
    match String::from_utf8(output.stdout) {
        Ok(text) => text,
        Err(err) => {
            // On localized Windows, redirected netsh output can use the OEM code page.
            let bytes = err.as_bytes();
            let mut wide = vec![0u16; bytes.len()];
            let count = unsafe {
                MultiByteToWideChar(GetOEMCP(), MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide))
            };
            if count > 0 {
                String::from_utf16_lossy(&wide[..count as usize])
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            }
        }
    }
}

fn value_after_colon(l: &str) -> Option<&str> {
    l.split_once(':').map(|(_, v)| v.trim())
}

fn wifi_scan_blocking() -> (Option<String>, Vec<WifiNet>) {
    // connected network
    let mut connected = None;
    for line in netsh("wlan show interfaces").lines() {
        let l = line.trim();
        if l.starts_with("SSID") && !l.starts_with("BSSID") {
            if let Some(v) = value_after_colon(l) {
                if !v.is_empty() {
                    connected = Some(v.to_string());
                }
            }
            break;
        }
    }
    // saved profiles ("All User Profile     : Name")
    let mut saved: Vec<String> = Vec::new();
    for line in netsh("wlan show profiles").lines() {
        let l = line.trim();
        if let Some((label, value)) = l.split_once(':') {
            let label = label.trim();
            if (label.contains("Profile") || label.ends_with("配置文件")) && !value.trim().is_empty() {
                saved.push(value.trim().to_string());
            }
        }
    }
    // visible networks
    let mut nets: Vec<WifiNet> = Vec::new();
    let mut cur: Option<WifiNet> = None;
    for line in netsh("wlan show networks mode=bssid").lines() {
        let l = line.trim();
        if l.starts_with("SSID ") {
            if let Some(n) = cur.take() {
                nets.push(n);
            }
            let name = value_after_colon(l).unwrap_or("").to_string();
            cur = Some(WifiNet {
                saved: saved.iter().any(|s| *s == name),
                ssid: name,
                ..Default::default()
            });
        } else if let (Some(n), Some((label, value))) = (cur.as_mut(), l.split_once(':')) {
            let value = value.trim();
            match label.trim() {
                "Authentication" | "身份验证" => {
                    n.auth = wifi_auth_name(value);
                    n.secure = !n.auth.eq_ignore_ascii_case("Open");
                }
                "Signal" | "信号" => {
                    let pct = value.trim_end_matches('%').trim().parse::<u32>().unwrap_or(0);
                    n.signal = n.signal.max(pct);
                }
                _ => {}
            }
        }
    }
    if let Some(n) = cur.take() {
        nets.push(n);
    }
    nets.retain(|n| !n.ssid.is_empty());
    nets.sort_by(|a, b| {
        let ac = connected.as_deref() == Some(a.ssid.as_str());
        let bc = connected.as_deref() == Some(b.ssid.as_str());
        bc.cmp(&ac).then(b.signal.cmp(&a.signal))
    });
    nets.dedup_by(|a, b| a.ssid == b.ssid);
    nets.truncate(6);
    (connected, nets)
}

fn wifi_post(hwnd: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_POP, WPARAM(0), LPARAM(0));
    }
}

/// Refresh the connected network and the list of visible ones (only when the
/// dropdown opens).
pub fn wifi_scan_async(hwnd: isize) {
    std::thread::spawn(move || {
        let (connected, nets) = wifi_scan_blocking();
        let mut w = WIFI.lock().unwrap();
        w.connected = connected;
        w.nets = nets;
        drop(w);
        wifi_post(hwnd);
    });
}

/// SSID we are fully connected to (None while associating or disconnected).
fn wifi_connected_ssid() -> Option<String> {
    let out = netsh("wlan show interfaces");
    connected_ssid_from_netsh(&out)
}

fn connected_ssid_from_netsh(out: &str) -> Option<String> {
    let mut ssid = None;
    let mut up = false;
    for line in out.lines() {
        if let Some((label, value)) = line.split_once(':') {
            let value = value.trim();
            match label.trim() {
                "SSID" if ssid.is_none() && !value.is_empty() => ssid = Some(value.to_string()),
                "State" | "状态" => up = value.eq_ignore_ascii_case("connected") || value == "已连接",
                _ => {}
            }
        }
    }
    if up {
        ssid
    } else {
        None
    }
}

/// Wait up to ~10 s for the connection to come up; returns true if it did.
fn wifi_wait_connected(ssid: &str) -> bool {
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        if wifi_connected_ssid().as_deref() == Some(ssid) {
            return true;
        }
    }
    false
}

fn wifi_finish(hwnd: isize, text: String, ok: bool) {
    let (connected, nets) = wifi_scan_blocking();
    let mut w = WIFI.lock().unwrap();
    w.connected = connected;
    w.nets = nets;
    w.busy = None;
    w.last = Some((text, ok));
    drop(w);
    wifi_post(hwnd);
}

/// Only the connected-network name (cheap; used for the hover tooltip).
pub fn wifi_status_async(hwnd: isize) {
    std::thread::spawn(move || {
        let c = wifi_connected_ssid();
        WIFI.lock().unwrap().connected = c;
        wifi_post(hwnd);
    });
}

/// Join a saved network. `None` disconnects.
pub fn wifi_connect_async(hwnd: isize, ssid: Option<String>) {
    WIFI.lock().unwrap().busy = ssid.clone();
    wifi_post(hwnd);
    std::thread::spawn(move || match ssid {
        Some(s) => {
            netsh(&format!("wlan connect name=\"{s}\" ssid=\"{s}\""));
            let ok = wifi_wait_connected(&s);
            let text = if ok {
                format!("已连接到 {s}")
            } else {
                format!("无法连接到 {s}")
            };
            wifi_finish(hwnd, text, ok);
        }
        None => {
            netsh("wlan disconnect");
            std::thread::sleep(std::time::Duration::from_millis(1200));
            wifi_finish(hwnd, "已断开连接".into(), true);
        }
    });
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Is this a network type we can join with just a password?
pub fn wifi_auth_supported(auth: &str) -> bool {
    let a = auth.to_ascii_lowercase();
    a == "open" || a == "wpa2-personal" || a == "wpa3-personal" || a == "wpa-personal"
}

fn wifi_auth_name(auth: &str) -> String {
    match auth.replace(' ', "").as_str() {
        "开放" | "开放式" => "Open",
        "WPA-个人" => "WPA-Personal",
        "WPA2-个人" => "WPA2-Personal",
        "WPA3-个人" => "WPA3-Personal",
        _ => auth,
    }
    .to_string()
}

#[cfg(test)]
#[test]
fn chinese_wifi_status_and_authentication() {
    let status = "状态 : 已连接\nSSID : 家庭网络\nBSSID : 11:22:33:44:55:66";
    assert_eq!(connected_ssid_from_netsh(status).as_deref(), Some("家庭网络"));
    assert_eq!(connected_ssid_from_netsh("状态 : 已断开连接"), None);
    assert_eq!(wifi_auth_name("WPA2 - 个人"), "WPA2-Personal");
    assert_eq!(wifi_auth_name("开放式"), "Open");
}

fn wifi_profile_xml(ssid: &str, auth: &str, key: Option<&str>) -> String {
    let a = auth.to_ascii_lowercase();
    let (authn, enc) = match (key.is_some(), a.as_str()) {
        (false, _) => ("open", "none"),
        (true, "wpa3-personal") => ("WPA3SAE", "AES"),
        (true, "wpa-personal") => ("WPAPSK", "TKIP"),
        _ => ("WPA2PSK", "AES"),
    };
    let hex: String = ssid.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
    let ssid = xml_escape(ssid);
    let shared = match key {
        Some(k) => format!(
            "<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>",
            xml_escape(k)
        ),
        None => String::new(),
    };
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\
<name>{ssid}</name><SSIDConfig><SSID><hex>{hex}</hex><name>{ssid}</name></SSID></SSIDConfig>\
<connectionType>ESS</connectionType><connectionMode>auto</connectionMode>\
<MSM><security><authEncryption><authentication>{authn}</authentication><encryption>{enc}</encryption><useOneX>false</useOneX></authEncryption>{shared}</security></MSM></WLANProfile>"
    )
}

mod wifi_join;

pub fn wifi_join_new_async(hwnd: isize, ssid: String, auth: String, key: Option<String>) {
    use wifi_join::Join;
    WIFI.lock().unwrap().busy = Some(ssid.clone());
    wifi_post(hwnd);
    std::thread::spawn(move || {
        let result = wifi_join::join(&ssid, &auth, key.as_deref());
        let ok = result != Join::Failed;
        let text = match result {
            Join::Connected => format!("已连接到 {ssid}"),
            Join::NotSaved => format!("已连接到 {ssid}，未保存新配置"),
            Join::Failed if key.is_some() => format!("无法加入 {ssid}，请检查网络或密码"),
            Join::Failed => format!("无法连接到 {ssid}"),
        };
        wifi_finish(hwnd, text, ok);
    });
}

/// Friendly name of the app owning the foreground window (None if it is one of `skip`).
pub fn foreground_app_name(skip: &[HWND]) -> Option<String> {
    use windows::Win32::System::Threading::*;
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || skip.contains(&fg) {
            return None;
        }
        // With nothing open the foreground is the desktop or taskbar, which belong
        // to explorer.exe but are not a File Explorer window.
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        match String::from_utf16_lossy(&cls[..n.min(64)]).as_str() {
            "Progman" | "WorkerW" => return Some("Desktop".to_string()),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "NotifyIconOverflowWindow" => return None,
            _ => {}
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let path = process_image(h);
        let _ = CloseHandle(h);
        let path = path?;
        let stem = Path::new(&path).file_stem()?.to_string_lossy().to_string();
        Some(friendly(&stem))
    }
}

fn friendly(stem: &str) -> String {
    match stem.to_ascii_lowercase().as_str() {
        "msedge" => "Microsoft Edge".into(),
        "chrome" => "Google Chrome".into(),
        "firefox" => "Firefox".into(),
        "code" => "VS Code".into(),
        "explorer" => "File Explorer".into(),
        "windowsterminal" => "Terminal".into(),
        "applicationframehost" => "App".into(),
        "searchhost" | "startmenuexperiencehost" => "Windows".into(),
        "spotify" => "Spotify".into(),
        "whatsapp" | "whatsapp.root" => "WhatsApp".into(),
        _ => {
            let mut c = stem.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
    }
}

// ------------------------------------------------------------ reserved strip

/// One physical display, in physical pixels. `id` is the Windows device name
/// (`\\.\DISPLAY1`), which stays stable when displays are reordered or
/// unplugged; geometry is refreshed on every enumeration.
#[derive(Clone, Debug)]
pub struct Monitor {
    pub id: String,
    pub rect: RECT,
    pub work: RECT,
    pub scale: f32,
    pub primary: bool,
}

impl Monitor {
    /// Work area, or the full monitor if Windows reported an empty work area.
    pub fn work_or_rect(&self) -> RECT {
        if self.work.right > self.work.left && self.work.bottom > self.work.top { self.work } else { self.rect }
    }
}

fn read_monitor(hm: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(hm, (&mut info as *mut MONITORINFOEXW).cast()) }.as_bool() {
        return None;
    }
    let end = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
    let id = String::from_utf16_lossy(&info.szDevice[..end]);
    Some(Monitor {
        id,
        rect: info.monitorInfo.rcMonitor,
        work: info.monitorInfo.rcWork,
        scale: scale_of(hm),
        primary: info.monitorInfo.dwFlags & 1 != 0,
    })
}

/// All displays, primary first, then left to right / top to bottom.
pub fn monitor_list() -> Vec<Monitor> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe { (*(lp.0 as *mut Vec<HMONITOR>)).push(m) };
        TRUE
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut handles as *mut _ as isize));
    }
    let mut list: Vec<Monitor> = handles.into_iter().filter_map(read_monitor).collect();
    list.sort_by_key(|m| (!m.primary, m.rect.left, m.rect.top));
    list
}

fn primary_from(list: &[Monitor]) -> Option<Monitor> {
    list.iter().find(|m| m.primary).or_else(|| list.first()).cloned()
}

/// The primary display, falling back to the first display Windows reports.
pub fn primary_monitor() -> Option<Monitor> {
    let list = monitor_list();
    if let Some(m) = primary_from(&list) { return Some(m); }
    let hm = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    read_monitor(hm)
}

/// Resolve the configured notch display. A saved stable id wins; the legacy
/// index is used only when no id was saved yet. If the saved display is
/// unplugged we fall back to primary but keep the saved id, so it comes back
/// when the display returns.
pub fn monitor_for_config(id: &str, legacy: u8) -> Option<Monitor> {
    let list = monitor_list();
    if !id.is_empty() {
        if let Some(m) = list.iter().find(|m| m.id == id) { return Some(m.clone()); }
        return primary_from(&list);
    }
    if legacy > 0 {
        if let Some(m) = list.get(legacy as usize - 1) { return Some(m.clone()); }
    }
    primary_from(&list)
}

pub fn monitor_at_point(x: i32, y: i32) -> Option<Monitor> {
    let hm = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    read_monitor(hm).or_else(primary_monitor)
}

pub fn monitor_of_window(hwnd: HWND) -> Option<Monitor> {
    let hm = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    read_monitor(hm).or_else(primary_monitor)
}

pub fn monitor_of_rect(rect: &RECT) -> Option<Monitor> {
    let hm = unsafe { MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST) };
    read_monitor(hm).or_else(primary_monitor)
}

/// Legacy helper kept for callers that only need a handle.
pub fn monitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn cb(m: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        unsafe { (*(lp.0 as *mut Vec<HMONITOR>)).push(m) };
        TRUE
    }
    let mut v: Vec<HMONITOR> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    let info = |m: HMONITOR| unsafe {
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut mi);
        (mi.dwFlags & 1 == 0, mi.rcMonitor.left, mi.rcMonitor.top) // MONITORINFOF_PRIMARY = 1
    };
    v.sort_by_key(|m| info(*m));
    v
}

/// The display chosen in settings (0 = primary); falls back to primary if it is unplugged.
pub fn pick_monitor(idx: u8) -> HMONITOR {
    let list = monitors();
    match list.get((idx as usize).saturating_sub(1)) {
        Some(m) if idx > 0 => *m,
        _ => unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) },
    }
}

pub fn scale_of(mon: HMONITOR) -> f32 {
    let (mut dx, mut dy) = (0u32, 0u32);
    unsafe {
        if windows::Win32::UI::HiDpi::GetDpiForMonitor(mon, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            return dx as f32 / 96.0;
        }
    }
    1.0
}

pub fn reserve_top(hwnd: HWND, mon: &RECT, height_px: i32) {
    const ABM_NEW: u32 = 0;
    const ABM_REMOVE: u32 = 1;
    const ABM_SETPOS: u32 = 3;
    const ABE_TOP: u32 = 1;
    thread_local! {
        static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static LAST: std::cell::Cell<(i32, i32, i32, i32)> = const { std::cell::Cell::new((0, 0, 0, 0)) };
    }
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        let reg = REGISTERED.with(|r| r.get());
        let remove = || {
            if REGISTERED.with(|r| r.replace(false)) {
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    hWnd: hwnd,
                    ..Default::default()
                };
                SHAppBarMessage(ABM_REMOVE, &mut abd);
            }
        };
        if height_px <= 0 {
            remove();
            LAST.with(|l| l.set((0, 0, 0, 0)));
            return;
        }
        let rc = RECT {
            left: mon.left,
            top: mon.top,
            right: mon.right,
            bottom: mon.top + height_px,
        };
        // Moving the notch to another display must release the old appbar
        // registration first so the old display's work area is restored.
        let key = (rc.left, rc.top, rc.right, rc.bottom);
        if reg && LAST.with(|l| l.get()) != key {
            remove();
        }
        if !REGISTERED.with(|r| r.get()) {
            SHAppBarMessage(ABM_NEW, &mut abd);
            REGISTERED.with(|r| r.set(true));
        }
        abd.uEdge = ABE_TOP;
        abd.rc = rc;
        SHAppBarMessage(ABM_SETPOS, &mut abd);
        LAST.with(|l| l.set(key));
    }
}

// ---------------------------------------------------------------- launching

pub fn open(target: &str, args: &str) {
    shell_open(target, args, None);
}

pub fn open_app(target: &str, args: &str) {
    let path = Path::new(target);
    let directory = if path.is_absolute() && path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
        path.parent()
    } else {
        None
    };
    shell_open(target, args, directory);
}

fn shell_open(target: &str, args: &str, directory: Option<&Path>) {
    unsafe {
        let t = HSTRING::from(target);
        let a = HSTRING::from(args);
        let dir = directory.map(|p| HSTRING::from(p.as_os_str()));
        let params = if args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(a.as_ptr())
        };
        let dir = dir.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
        ShellExecuteW(None, w!("open"), &t, params, dir, SW_SHOWNORMAL);
    }
}

/// Locates the Total Commander executable: an explicitly configured path, a
/// running instance, or a default installation directory.
pub fn resolve_tc(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    running_tc().or_else(installed_tc)
}

fn running_tc() -> Option<PathBuf> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                let lower = name.to_ascii_lowercase();
                if lower == "totalcmd64.exe" || lower == "totalcmd.exe" {
                    if let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                        let mut buf = [0u16; 1024];
                        let mut n = buf.len() as u32;
                        let ok = QueryFullProcessImageNameW(proc, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
                        let _ = CloseHandle(proc);
                        if ok {
                            let path = PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]));
                            if path.is_file() {
                                found = Some(path);
                                break;
                            }
                        }
                    }
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn installed_tc() -> Option<PathBuf> {
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(dir) = std::env::var_os(var) {
            for name in ["TOTALCMD64.EXE", "TOTALCMD.EXE", "totalcmd64.exe", "totalcmd.exe"] {
                let p = PathBuf::from(&dir).join("Total Commander").join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Quotes one argument, doubling a trailing backslash so it cannot escape the
/// closing quote.
fn quote_arg(path: &str) -> String {
    let mut p = path.to_string();
    if p.ends_with('\\') {
        p.push('\\');
    }
    format!("\"{p}\"")
}

/// Folder used by `{dir}`: the item's containing folder (its parent), whether
/// the item is a file or a folder. A drive root falls back to itself.
fn reveal_dir(path: &str) -> String {
    Path::new(path)
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| path.to_string(), |d| d.to_string_lossy().into_owned())
}

/// Expands a Total Commander argument template. `{path}` becomes the quoted
/// full path and `{dir}` the quoted folder argument; a template without
/// placeholders gets the quoted full path appended.
fn expand_tc_args(path: &str, template: &str, dir: &str) -> String {
    let full = quote_arg(path);
    let dir = quote_arg(dir);
    let mut out = String::with_capacity(template.len() + full.len());
    let mut rest = template;
    let mut used = false;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(after) = tail.strip_prefix("{path}") {
            out.push_str(&full);
            rest = after;
            used = true;
        } else if let Some(after) = tail.strip_prefix("{dir}") {
            out.push_str(&dir);
            rest = after;
            used = true;
        } else {
            out.push('{');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    if !used {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&full);
    }
    out
}

fn tc_reveal_args(path: &str, template: &str) -> String {
    // All TC switches belong to the user's template. Empty means path only.
    // {dir} consistently means the parent for both files and folders.
    expand_tc_args(path, template.trim(), &reveal_dir(path))
}

/// Expands the user's independent template for opening a folder.
fn tc_open_args(path: &str, template: &str) -> String {
    expand_tc_args(path, template.trim(), &reveal_dir(path))
}

/// Opens a folder in Total Commander when enabled, otherwise in File Explorer.
pub fn open_dir(path: &str, use_tc: bool, tc_path: &str, tc_open_args_template: &str) {
    if use_tc {
        if let Some(tc) = resolve_tc(tc_path) {
            open(&tc.to_string_lossy(), &tc_open_args(path, tc_open_args_template));
            return;
        }
    }
    open(path, "");
}

/// Applies the user's Total Commander reveal template when enabled, otherwise
/// selects the path in File Explorer.
pub fn reveal(path: &str, use_tc: bool, tc_path: &str, tc_args: &str) {
    if use_tc {
        if let Some(tc) = resolve_tc(tc_path) {
            open(&tc.to_string_lossy(), &tc_reveal_args(path, tc_args));
            return;
        }
    }
    open("explorer.exe", &format!("/select,\"{path}\""));
}

pub fn lock_pc() {
    unsafe {
        let _ = LockWorkStation();
    }
}

pub fn sleep_pc() {
    open("rundll32.exe", "powrprof.dll,SetSuspendState 0,1,0");
}

// ---------------------------------------------------------------- clipboard

/// Password managers mark their copies with this format; we must not record them.
pub fn clipboard_excluded() -> bool {
    unsafe {
        let f = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        f != 0 && IsClipboardFormatAvailable(f).is_ok()
    }
}

pub fn clipboard_text(hwnd: HWND) -> Option<String> {
    clipboard_text_with_limit(hwnd, 20_000)
}

pub(crate) fn clipboard_text_with_limit(hwnd: HWND, max_units: usize) -> Option<String> {
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let g = HGLOBAL(h.0);
            let limit = (GlobalSize(g) / std::mem::size_of::<u16>()).min(max_units);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < limit && *p.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let _ = GlobalUnlock(g);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn set_clipboard_text(hwnd: HWND, s: &str) -> bool {
    set_clipboard_utf16(hwnd, &s.encode_utf16().collect::<Vec<_>>())
}

/// Accept native text without a trailing NUL. Add it in the clipboard buffer.
pub(crate) fn set_clipboard_utf16(hwnd: HWND, w: &[u16]) -> bool {
    unsafe {
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, (w.len() + 1) * 2) else {
            return false;
        };
        let p = GlobalLock(hmem) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        *p.add(w.len()) = 0;
        let _ = GlobalUnlock(hmem);
        if OpenClipboard(Some(hwnd)).is_err() {
            let _ = GlobalFree(Some(hmem));
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))).is_ok();
        let _ = CloseClipboard();
        if !ok {
            let _ = GlobalFree(Some(hmem));
        }
        ok
    }
}

pub fn send_ctrl_v() {
    unsafe {
        let key = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [
            key(0x11, false),
            key(0x56, false),
            key(0x56, true),
            key(0x11, true),
        ];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

// ---------------------------------------------------------------- autostart

pub fn autostart_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            w!("Nock"),
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        ) == ERROR_SUCCESS
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let w: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key,
                    w!("Nock"),
                    REG_SZ.0,
                    Some(w.as_ptr() as *const _),
                    (w.len() * 2) as u32,
                );
            }
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, key, w!("Nock"));
        }
    }
}

// ------------------------------------------------------------------- state

/// True when a window is really full screen: it matches the monitor rectangle exactly
/// AND has no title bar. A maximised normal window also matches the monitor exactly when
/// the taskbar is set to auto-hide, so the title bar is what tells the two apart (browsers,
/// video players and games drop it when they go full screen).
pub(crate) fn is_fullscreen_window(r: &RECT, mon: &RECT, style: u32) -> bool {
    const WS_CAPTION_BITS: u32 = 0x00C0_0000; // WS_BORDER | WS_DLGFRAME
    let exact = r.left == mon.left && r.top == mon.top && r.right == mon.right && r.bottom == mon.bottom;
    exact && style & WS_CAPTION_BITS != WS_CAPTION_BITS
}

/// Window class name of `h` (for log lines).
pub fn class_of(h: HWND) -> String {
    unsafe {
        let mut cls = [0u16; 64];
        let n = GetClassNameW(h, &mut cls) as usize;
        String::from_utf16_lossy(&cls[..n.min(64)])
    }
}

/// Windows' own overlay windows (Start, Search, Task View, the Alt-Tab switcher, flyouts).
/// They can cover the whole monitor, and some linger as the foreground window after a
/// flyout closes, but they are not full-screen apps and must not hide Nock.
pub(crate) fn is_shell_overlay(class: &str) -> bool {
    matches!(
        class,
        "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
            | "Windows.UI.Input.InputSite.WindowClass"
            | "NativeHWNDHost"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

static LAST_KIND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn log_visibility(msg: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::store::data_dir().join("visibility.log")) {
        let _ = writeln!(f, "{msg}");
    }
}

/// 0 = none, 1 = a full-screen video/browser/app (the bar can be peeked at),
/// 2 = a game or presentation (stay out of the way completely).
/// `skip` are our own windows; `mon` is the primary monitor rectangle.
///
/// The shell's "user notification state" is only trusted when the foreground window
/// itself is really full screen: on some PCs it reports "busy" all the time, which used
/// to keep the notch hidden even with nothing full screen.
pub fn fullscreen_kind(skip: &[HWND], mon: &RECT) -> u8 {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || skip.contains(&fg) {
            return 0;
        }
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls) as usize;
        let cls = String::from_utf16_lossy(&cls[..n.min(64)]);
        if matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd") {
            return 0;
        }
        let mut r = RECT::default();
        if GetWindowRect(fg, &mut r).is_err() {
            return 0;
        }
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        let kind = if is_fullscreen_window(&r, mon, style) {
            // Windows itself says a game or presentation owns the screen: trust that.
            // Otherwise a shell overlay (Start, Search, Task View...) is not full screen.
            let hard = matches!(SHQueryUserNotificationState(), Ok(s) if s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE);
            if hard {
                2
            } else if is_shell_overlay(&cls) {
                0
            } else {
                1
            }
        } else {
            0
        };
        // leave a trace when the verdict changes, so "it hides for no reason" can be diagnosed
        if LAST_KIND.swap(kind, std::sync::atomic::Ordering::Relaxed) != kind && kind != 0 {
            log_visibility(&format!(
                "hiding (kind {kind}): class '{cls}', rect {},{},{},{}, style {style:#x}, monitor {},{},{},{}",
                r.left, r.top, r.right, r.bottom, mon.left, mon.top, mon.right, mon.bottom
            ));
        }
        kind
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn maximised_window_is_not_full_screen() {
        let mon = rc(0, 0, 1920, 1080);
        // maximised with an auto-hidden taskbar: exact size, but it has a title bar
        assert!(!is_fullscreen_window(&rc(0, 0, 1920, 1080), &mon, 0x16CF_0000));
        // maximised normally: overhangs the monitor
        assert!(!is_fullscreen_window(&rc(-8, -8, 1928, 1040), &mon, 0x16CF_0000));
    }

    #[test]
    fn windows_overlays_do_not_count_as_full_screen_apps() {
        assert!(is_shell_overlay("Windows.UI.Core.CoreWindow"));
        assert!(is_shell_overlay("MultitaskingViewFrame"));
        assert!(!is_shell_overlay("Chrome_WidgetWin_1"));
        assert!(!is_shell_overlay("ApplicationFrameWindow"));
    }

    #[test]
    fn borderless_full_screen_is_detected() {
        let mon = rc(0, 0, 1920, 1080);
        assert!(is_fullscreen_window(&rc(0, 0, 1920, 1080), &mon, 0x9400_0000));
        assert!(!is_fullscreen_window(&rc(0, 0, 1900, 1080), &mon, 0x9400_0000));
    }
}

// ------------------------------------------- full-screen change notifications
// Entering full screen inside the same window (YouTube, F11) does not change the
// foreground window, so also listen for the foreground window moving or resizing.

/// Posted when the foreground window changed size or position.
pub const WM_FSCHK: u32 = 0x8000 + 7; // WM_APP + 7

static LOC_HOOK: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static LOC_NOTIFY: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

unsafe extern "system" fn loc_proc(
    _hook: windows::Win32::UI::Accessibility::HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    use std::sync::atomic::Ordering::Relaxed;
    if object == 0 && hwnd == GetForegroundWindow() {
        let _ = PostMessageW(
            Some(HWND(LOC_NOTIFY.load(Relaxed) as *mut _)),
            WM_FSCHK,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// (Re)attach the location listener to the process that owns the foreground window.
pub fn watch_foreground_location(notify: HWND) {
    use std::sync::atomic::Ordering::Relaxed;
    use windows::Win32::UI::Accessibility::*;
    unsafe {
        LOC_NOTIFY.store(notify.0 as isize, Relaxed);
        let old = LOC_HOOK.swap(0, Relaxed);
        if old != 0 {
            let _ = UnhookWinEvent(HWINEVENTHOOK(old as *mut _));
        }
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == notify {
            return;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == 0 {
            return;
        }
        let h = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            None,
            Some(loc_proc),
            pid,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        LOC_HOOK.store(h.0 as isize, Relaxed);
    }
}

// ------------------------------------------------------- top-edge detector
// While a full-screen app is running we watch for the pointer touching the
// top edge (centre zone) so the bar can slide in. The hook exists only during
// full screen; its callback does a few integer compares and nothing else.

/// Posted once when the pointer enters the top-edge zone.
pub const WM_EDGE: u32 = 0x8000 + 6; // WM_APP + 6

static EDGE_HOOK: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static EDGE_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static EDGE_L: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static EDGE_R: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static EDGE_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static EDGE_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn edge_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use std::sync::atomic::Ordering::Relaxed;
    if code >= 0 && wp.0 as u32 == WM_MOUSEMOVE {
        let ms = &*(lp.0 as *const MSLLHOOKSTRUCT);
        let inside = ms.pt.y <= EDGE_Y.load(Relaxed)
            && ms.pt.x >= EDGE_L.load(Relaxed)
            && ms.pt.x < EDGE_R.load(Relaxed);
        if inside != EDGE_IN.swap(inside, Relaxed) && inside {
            let _ = PostMessageW(
                Some(HWND(EDGE_HWND.load(Relaxed) as *mut _)),
                WM_EDGE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Start or stop watching the top edge. `zone` = (left, right, y) in screen pixels.
pub fn edge_watch(on: bool, hwnd: HWND, zone: (i32, i32, i32)) {
    use std::sync::atomic::Ordering::Relaxed;
    unsafe {
        EDGE_L.store(zone.0, Relaxed);
        EDGE_R.store(zone.1, Relaxed);
        EDGE_Y.store(zone.2, Relaxed);
        EDGE_HWND.store(hwnd.0 as isize, Relaxed);
        let cur = EDGE_HOOK.load(Relaxed);
        if on && cur == 0 {
            EDGE_IN.store(false, Relaxed);
            let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .ok();
            if let Ok(h) = SetWindowsHookExW(WH_MOUSE_LL, Some(edge_proc), hinst, 0) {
                EDGE_HOOK.store(h.0 as isize, Relaxed);
            }
        } else if !on && cur != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(cur as *mut _));
            EDGE_HOOK.store(0, Relaxed);
        }
    }
}

/// (year, month 1-12, day, weekday 0=Sunday, hour, minute, second, millisecond)
pub fn local_time() -> (i32, u32, u32, u32, u32, u32, u32, u32) {
    unsafe {
        let t = GetLocalTime();
        (
            t.wYear as i32,
            t.wMonth as u32,
            t.wDay as u32,
            t.wDayOfWeek as u32,
            t.wHour as u32,
            t.wMinute as u32,
            t.wSecond as u32,
            t.wMilliseconds as u32,
        )
    }
}

pub fn filetime_now() -> i64 {
    unsafe {
        let ft = GetSystemTimePreciseAsFileTime();
        ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
    }
}

// -------------------------------------------------------------------- icons

/// Resolve "calc.exe" / "C:\\...\\app.exe" to a real path so we can fetch its icon.
pub fn resolve_path(target: &str) -> Option<PathBuf> {
    let p = Path::new(target);
    if p.is_absolute() {
        return p.exists().then(|| p.to_path_buf());
    }
    if target.contains("://") || target.ends_with(':') || target.contains(':') {
        return None; // URL or ms-settings: etc.
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(root) = std::env::var_os("SystemRoot") {
        let root = PathBuf::from(root);
        dirs.push(root.join("System32"));
        dirs.push(root);
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter()
        .map(|d| d.join(target))
        .find(|c| c.exists())
}

pub(crate) fn shell_file_path(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // SHGetFileInfo does not accept every spelling supported by std::fs.
    // absolute() resolves relative components without accessing the disk.
    let absolute = std::path::absolute(path).ok()?;
    let mut wide: Vec<u16> = absolute.as_os_str().encode_wide()
        .map(|ch| if ch == b'/' as u16 { b'\\' as u16 } else { ch }).collect();
    if wide.starts_with(&[92, 92, 63, 92]) {
        if wide.get(4..8).is_some_and(|s| matches!(s[0], 85 | 117) && matches!(s[1], 78 | 110) && matches!(s[2], 67 | 99) && s[3] == 92) {
            wide = [vec![b'\\' as u16; 2], wide[8..].to_vec()].concat();
        } else if wide.get(5) == Some(&(b':' as u16)) {
            wide.drain(..4);
        }
    }
    wide.push(0);
    Some(wide)
}

pub fn file_icon(path: &Path) -> Option<HICON> {
    unsafe {
        let w = shell_file_path(path)?;
        let mut sfi = SHFILEINFOW::default();
        let r = SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if r == 0 || sfi.hIcon.is_invalid() {
            None
        } else {
            Some(sfi.hIcon)
        }
    }
}

/// Native generic folder icon without reading a folder or traversing a share.
pub fn folder_icon() -> Option<HICON> {
    unsafe {
        let mut info = SHFILEINFOW::default();
        let result = SHGetFileInfoW(w!("folder"), windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY,
            Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES);
        (result != 0 && !info.hIcon.is_invalid()).then_some(info.hIcon)
    }
}

#[cfg(test)]
mod file_icon_path_tests {
    use super::*;
    #[test]
    fn shell_icon_paths_normalize_separators_and_extended_unc_without_io() {
        for (input, expected) in [
            (r"D:/文件夹/illustrator", r"D:\文件夹\illustrator"),
            (r"\\?\D:\文件夹\illustrator", r"D:\文件夹\illustrator"),
            (r"\\?\UNC\server\share\文件夹", r"\\server\share\文件夹"),
            (r"\\?\unc\server\share\文件夹", r"\\server\share\文件夹"),
        ] {
            let wide = shell_file_path(Path::new(input)).unwrap();
            assert_eq!(wide.last(), Some(&0));
            assert_eq!(String::from_utf16(&wide[..wide.len() - 1]).unwrap(), expected);
        }
    }
}

/// Idle and total CPU time (100 ns ticks) since boot, for load between two reads.
pub fn cpu_times() -> (u64, u64) {
    use windows::Win32::System::Threading::GetSystemTimes;
    let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    let q = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    unsafe {
        if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_err() {
            return (0, 0);
        }
    }
    // kernel time already includes idle time
    (q(idle), q(kernel) + q(user))
}

#[derive(Clone, Copy)]
pub struct MemoryUsage {
    pub percent: u32,
    pub used: u64,
    pub total: u64,
}

/// Read the percentage and byte counts from the same Windows sample.
pub fn memory_usage() -> Option<MemoryUsage> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    unsafe { GlobalMemoryStatusEx(&mut m).ok()?; }
    Some(MemoryUsage {
        percent: m.dwMemoryLoad,
        used: m.ullTotalPhys.saturating_sub(m.ullAvailPhys),
        total: m.ullTotalPhys,
    })
}

thread_local! {
    static METER: RefCell<Option<(IAudioMeterInformation, std::time::Instant)>> = const { RefCell::new(None) };
}

/// Current output peak level 0..1 (what the speakers are playing), if available.
pub fn audio_peak() -> Option<f32> {
    METER.with(|m| {
        // re-bind every few seconds so a changed default output device is followed
        let stale = m.borrow().as_ref().map(|(_, t)| t.elapsed().as_secs() >= 3).unwrap_or(true);
        if stale {
            let got = unsafe {
                let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
                let dev = en.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
                dev.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
            };
            *m.borrow_mut() = got.map(|g| (g, std::time::Instant::now()));
        }
        let meter = m.borrow().as_ref()?.0.clone();
        match unsafe { meter.GetPeakValue() } {
            Ok(v) => Some(v.clamp(0.0, 1.0)),
            Err(_) => {
                *m.borrow_mut() = None; // default device probably changed
                None
            }
        }
    })
}

fn shutdown_cmd(arg: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("shutdown.exe").args([arg, "/t", "0"]).creation_flags(0x0800_0000).spawn();
}

pub fn restart_pc() {
    shutdown_cmd("/r");
}

pub fn shutdown_pc() {
    shutdown_cmd("/s");
}

/// Seconds since Windows started.
pub fn uptime_secs() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() / 1000 }
}

pub const WM_APPLIST: u32 = 0x8000 + 9; // WM_APP + 9 (8 is radio::WM_BTDONE)

/// Installed apps for the picker: (name, app id). Filled by `list_start_apps`.
pub static START_APPS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Ask Windows for every app in the Start menu (classic, Store and game launchers) in
/// the background, then post WM_APPLIST. Takes about a second.
pub fn list_start_apps(hwnd: isize) {
    std::thread::spawn(move || {
        let out = powershell("[Console]::OutputEncoding = [Text.Encoding]::UTF8; Get-StartApps | ForEach-Object { $_.Name + '|' + $_.AppID }").unwrap_or_default();
        let mut v: Vec<(String, String)> = out
            .lines()
            .filter_map(|l| {
                let (n, id) = l.split_once('|')?;
                let (n, id) = (n.trim(), id.trim());
                (!n.is_empty() && !id.is_empty()).then(|| (n.to_string(), id.to_string()))
            })
            .collect();
        // hide the entries nobody wants to pin
        let noisy = ["uninstall", "verifier", "readme", "release notes", "documentation", "eula"];
        v.retain(|(n, _)| {
            let l = n.to_lowercase();
            !noisy.iter().any(|x| l.contains(x))
        });
        v.sort_by_key(|(n, _)| n.to_lowercase());
        v.dedup_by(|a, b| a.0.eq_ignore_ascii_case(&b.0));
        *START_APPS.lock().unwrap() = v;
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_APPLIST, WPARAM(0), LPARAM(0));
        }
    });
}

/// Icon of a Start-menu app (works for Store apps too) from its `shell:AppsFolder\...` name.
pub fn shell_icon(parse_name: &str) -> Option<HICON> {
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{SHParseDisplayName, SHGFI_PIDL};
    unsafe {
        let name = HSTRING::from(parse_name);
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(&name, None::<&windows::Win32::System::Com::IBindCtx>, &mut pidl, 0, None).ok()?;
        let mut sfi = SHFILEINFOW::default();
        let r = SHGetFileInfoW(
            PCWSTR(pidl as *const u16),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON,
        );
        windows::Win32::System::Com::CoTaskMemFree(Some(pidl as *const _));
        if r == 0 || sfi.hIcon.is_invalid() {
            None
        } else {
            Some(sfi.hIcon)
        }
    }
}

/// Where the Start Menu shortcut lives (per user, so no admin rights are needed).
fn start_menu_link() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Nock.lnk"))
}

/// Add (or remove) a Start Menu shortcut so typing "Nock" in Windows search finds it. A
/// plain .exe is invisible to search; a shortcut in this folder is what makes an app
/// "installed". Rewritten at every start so it follows the exe if it is moved.
pub fn sync_start_menu(on: bool) {
    use windows::core::Interface;
    use windows::Win32::System::Com::{CoCreateInstance, IPersistFile, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    let Some(lnk) = start_menu_link() else { return };
    if !on {
        let _ = std::fs::remove_file(&lnk);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    unsafe {
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return };
        let _ = link.SetPath(&HSTRING::from(exe.as_os_str().to_string_lossy().as_ref()));
        if let Some(dir) = exe.parent() {
            let _ = link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str().to_string_lossy().as_ref()));
        }
        let _ = link.SetDescription(w!("Nock - Windows 刘海面板和顶部栏"));
        let _ = link.SetIconLocation(&HSTRING::from(exe.as_os_str().to_string_lossy().as_ref()), 0);
        if let Ok(file) = link.cast::<IPersistFile>() {
            let _ = file.Save(&HSTRING::from(lnk.as_os_str().to_string_lossy().as_ref()), true);
        }
    }
}

#[cfg(test)]
mod start_menu_tests {
    #[test]
    #[ignore]
    fn creates_and_removes_the_shortcut() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
        }
        super::sync_start_menu(true);
        let lnk = super::start_menu_link().unwrap();
        let made = lnk.exists();
        println!("PROBE created={made} path={}", lnk.display());
        std::thread::sleep(std::time::Duration::from_secs(2));
        super::sync_start_menu(false);
        println!("PROBE removed={}", !lnk.exists());
    }
}

// ------------------------------------------------------------------ updates ----

pub const WM_UPDATE: u32 = 0x8000 + 10; // WM_APP + 10


// ---------------------------------------------------------- search service ----

/// Posted when the elevated `rs.exe --install` / `--uninstall` has finished.
/// WPARAM: low byte 0 = done, 1 = UAC cancelled, 2 = failed; bit 8 = uninstall.
pub const WM_SEARCH_SVC: u32 = 0x8000 + 45; // WM_APP + 45

/// `rs.exe` that installs or uninstalls the search service: the copy next to
/// Nock.exe, or the already installed one under Program Files.
pub fn search_service_exe() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    search_service_exe_in(&dir, program_files.as_deref())
}

fn search_service_exe_in(dir: &Path, program_files: Option<&Path>) -> Option<PathBuf> {
    let sibling = dir.join("rs.exe");
    if sibling.is_file() {
        return Some(sibling);
    }
    let installed = program_files?.join("rs-search").join("rs.exe");
    installed.is_file().then_some(installed)
}

/// Runs `rs.exe --install` or `--uninstall` elevated (UAC) in the background and
/// posts WM_SEARCH_SVC with the result.
pub fn search_service(hwnd: isize, exe: &Path, uninstall: bool) {
    let exe = exe.to_path_buf();
    std::thread::spawn(move || {
        let code = run_elevated(&exe, if uninstall { "--uninstall" } else { "--install" });
        let wp = code | (usize::from(uninstall) << 8);
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_SEARCH_SVC, WPARAM(wp), LPARAM(0));
        }
    });
}

fn run_elevated(exe: &Path, args: &str) -> usize {
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    let verb = HSTRING::from("runas");
    let file = HSTRING::from(exe.as_os_str().to_string_lossy().as_ref());
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut info) }.is_err() {
        return if unsafe { GetLastError() } == ERROR_CANCELLED { 1 } else { 2 };
    }
    if info.hProcess.is_invalid() {
        return 2;
    }
    unsafe {
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        let ok = GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        if ok && code == 0 { 0 } else { 2 }
    }
}

#[cfg(test)]
mod search_service_tests {
    use super::search_service_exe_in;

    #[test]
    fn search_service_prefers_sibling_then_installed_copy() {
        let base = std::env::temp_dir().join("nock-rs-exe-test-7c31");
        let _ = std::fs::remove_dir_all(&base);
        let app = base.join("app");
        let pf = base.join("pf");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(pf.join("rs-search")).unwrap();
        assert_eq!(search_service_exe_in(&app, Some(&pf)), None);
        std::fs::write(pf.join("rs-search").join("rs.exe"), b"").unwrap();
        assert_eq!(search_service_exe_in(&app, Some(&pf)), Some(pf.join("rs-search").join("rs.exe")));
        std::fs::write(app.join("rs.exe"), b"").unwrap();
        assert_eq!(search_service_exe_in(&app, Some(&pf)), Some(app.join("rs.exe")));
        assert_eq!(search_service_exe_in(&app, None), Some(app.join("rs.exe")));
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod tc_tests {
    use super::*;

    #[test]
    fn tc_reveal_args_quote_paths() {
        assert_eq!(tc_reveal_args(r"C:\a b\c.txt", ""), r#""C:\a b\c.txt""#);
        assert_eq!(tc_reveal_args(r"C:\dir\", ""), r#""C:\dir\\""#);
        assert_eq!(tc_open_args(r"C:\a b", ""), r#""C:\a b""#);
        assert_eq!(tc_open_args(r"C:\dir\", ""), r#""C:\dir\\""#);
        assert_eq!(tc_open_args(r"C:\a b", "/O /S /L={path}"), r#"/O /S /L="C:\a b""#);
        assert_eq!(tc_open_args(r"C:\a b", "/O /T"), r#"/O /T "C:\a b""#);
    }

    #[test]
    fn tc_reveal_args_expand_template_placeholders() {
        let path = r"C:\a b\c.txt";
        // {path} is the file; {dir} is always its containing folder.
        assert_eq!(tc_reveal_args(path, "/O /T /L={dir}"), r#"/O /T /L="C:\a b""#);
        assert_eq!(tc_reveal_args(path, "{path}|{dir}"), r#""C:\a b\c.txt"|"C:\a b""#);
        // Without placeholders the quoted path is appended.
        assert_eq!(tc_reveal_args(path, "/O /T /P"), r#"/O /T /P "C:\a b\c.txt""#);
        // Placeholders inside the path itself are not expanded again.
        assert_eq!(tc_reveal_args(r"C:\x{dir}y.txt", "{path}"), r#""C:\x{dir}y.txt""#);
        // Locating a folder passes its parent for {dir}; {path} is the folder itself.
        let dir = std::env::temp_dir().join(format!("nock-tc-reveal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir_s = dir.to_string_lossy().to_string();
        let parent_s = dir.parent().unwrap().to_string_lossy().to_string();
        assert_eq!(tc_reveal_args(&dir_s, "{path}"), quote_arg(&dir_s));
        assert_eq!(tc_reveal_args(&dir_s, "{dir}"), quote_arg(&parent_s));
        // Opening a folder passes the folder for {path} and its parent for {dir}.
        assert_eq!(tc_open_args(&dir_s, "/O /T {path}"), format!("/O /T {}", quote_arg(&dir_s)));
        assert_eq!(tc_open_args(&dir_s, "/O /T {dir}"), format!("/O /T {}", quote_arg(&parent_s)));
        let _ = std::fs::remove_dir_all(&dir);
        // A drive root has no parent, so {dir} falls back to itself.
        assert_eq!(tc_reveal_args(r"C:\", "{dir}"), r#""C:\\""#);
    }

    #[test]
    fn tc_switches_are_controlled_only_by_the_user_template() {
        for file in [r"C:\样例 files\bundle.zip", r"C:\样例 files\报告.pptx", r"C:\样例 files\文档.docx"] {
            assert_eq!(tc_reveal_args(file, ""), quote_arg(file));
            assert_eq!(tc_reveal_args(file, "  "), quote_arg(file));
            assert_eq!(tc_open_args(file, ""), quote_arg(file));
            // Explicit templates retain their switches, including casing/order.
            for template in ["/O /T /A /P {path}", "/O /T /A /P"] {
                assert_eq!(tc_reveal_args(file, template), format!("/O /T /A /P {}", quote_arg(file)));
            }
            assert_eq!(tc_reveal_args(file, "/O /T /P {path}"), format!("/O /T /P {}", quote_arg(file)));
            assert_eq!(tc_reveal_args(file, "/O /T /L={path}"), format!("/O /T /L={}", quote_arg(file)));
            assert_eq!(tc_reveal_args(file, "/O /T /a /P {path}"), format!("/O /T /a /P {}", quote_arg(file)));
            assert_eq!(tc_reveal_args(file, "{dir}"), quote_arg(r"C:\样例 files"));
        }
    }

    #[test]
    fn resolve_tc_prefers_existing_configured_path() {
        let file = std::env::temp_dir().join(format!("nock-tc-path-{}.exe", std::process::id()));
        std::fs::write(&file, b"").unwrap();
        assert_eq!(resolve_tc(&file.to_string_lossy()), Some(file.clone()));
        let _ = std::fs::remove_file(&file);
        // Falls back to auto-detection instead of returning the stale path.
        assert_ne!(resolve_tc(&file.to_string_lossy()), Some(file));
    }
}

