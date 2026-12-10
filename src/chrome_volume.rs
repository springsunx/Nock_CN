//! Chrome Native Messaging over stdio and a local message window for Nock.

use std::io::{self, Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub(crate) const CLASS: windows::core::PCWSTR = w!("Nock.ChromeVolume.v1");
pub(crate) const READ: u32 = WM_APP + 1;
pub(crate) const TOKEN: u32 = WM_APP + 2;
pub(crate) const CHANGE: u32 = WM_APP + 3;
pub(crate) const MUTE_FLAG: usize = 1 << 10;
const EXTENSION_ORIGIN: &str = "chrome-extension://dhfobmfdlekiafdgiidbpooofodeboll";

#[derive(Clone, Copy)]
struct Reading {
    token: i32,
    value: usize,
    muted: bool,
    at: Instant,
}

#[derive(Clone, Copy)]
struct Change {
    token: i32,
    value: i32,
    mute: i32,
}

struct Bridge {
    reading: Arc<Mutex<Option<Reading>>>,
    pending: Arc<Mutex<Option<Change>>>,
    wake: mpsc::SyncSender<()>,
}

/// Chrome supplies its extension origin as the first argument to the stdio host.
pub(crate) fn try_run() -> windows::core::Result<bool> {
    if !std::env::args().nth(1).is_some_and(|arg| arg.trim_end_matches('/') == EXTENSION_ORIGIN) {
        return Ok(false);
    }

    let (wake, write_signals) = mpsc::sync_channel(1);
    let reading = Arc::new(Mutex::new(None));
    let pending = Arc::new(Mutex::new(None));
    let bridge = Bridge { reading: reading.clone(), pending: pending.clone(), wake };
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE::default(), CLASS, w!(""), WINDOW_STYLE::default(),
            0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(instance), None)?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&bridge as *const Bridge) as isize);
        let raw = hwnd.0 as isize;
        std::thread::spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(Some(msg)) = read_frame(&mut input) {
                *reading.lock().unwrap() = parse_reading(&msg);
            }
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        });
        std::thread::spawn(move || {
            let mut output = io::stdout().lock();
            while write_signals.recv().is_ok() {
                let change: Option<Change> = pending.lock().unwrap().take();
                if let Some(change) = change {
                    let json = format!("[{},{},{}]", change.token, change.value, change.mute);
                    if write_frame(&mut output, json.as_bytes()).is_err() {
                        break;
                    }
                }
            }
            let _ = PostMessageW(Some(HWND(raw as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        });
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
    Ok(true)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    if matches!(msg, READ | TOKEN | CHANGE) {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Bridge;
        if let Some(bridge) = ptr.as_ref() {
            let reading = bridge.reading.lock().unwrap().filter(|r| r.at.elapsed() < Duration::from_secs(2));
            if let Some(reading) = reading {
                match msg {
                    READ => return LRESULT(((reading.value + 1) | if reading.muted { MUTE_FLAG } else { 0 }) as isize),
                    TOKEN => return LRESULT(reading.token as isize),
                    CHANGE if lp.0 == reading.token as isize => {
                        let value = (wp.0 & 1023) as i32;
                        let mute = ((wp.0 >> 10) & 3) as i32;
                        let mut change = Change {
                            token: reading.token,
                            value: if value <= 1000 { value } else { -1 },
                            mute: if mute == 1 || mute == 2 { mute - 1 } else { -1 },
                        };
                        let mut pending = bridge.pending.lock().unwrap();
                        if let Some(previous) = pending.filter(|p| p.token == change.token) {
                            if change.value < 0 { change.value = previous.value; }
                            if change.mute < 0 { change.mute = previous.mute; }
                        }
                        *pending = Some(change);
                        let _ = bridge.wake.try_send(());
                        return LRESULT(1);
                    }
                    _ => {}
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn read_frame(input: &mut impl Read) -> io::Result<Option<String>> {
    let mut len = [0; 4];
    if input.read(&mut len[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut len[1..])?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 128 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; len];
    input.read_exact(&mut body)?;
    String::from_utf8(body).map(Some).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn write_frame(output: &mut impl Write, body: &[u8]) -> io::Result<()> {
    output.write_all(&(body.len() as u32).to_le_bytes())?;
    output.write_all(body)?;
    output.flush()
}

fn parse_reading(json: &str) -> Option<Reading> {
    let body = json.trim().strip_prefix('[')?.strip_suffix(']')?;
    let mut parts = body.split(',').map(str::trim);
    let token: i32 = parts.next()?.parse().ok()?;
    let value: usize = parts.next()?.parse().ok()?;
    let muted = match parts.next()? {
        "true" => true,
        "false" => false,
        _ => return None,
    };
    (parts.next().is_none() && token > 0 && value <= 1000)
        .then_some(Reading { token, value, muted, at: Instant::now() })
}

#[test]
fn native_messages_are_framed_and_bounded() {
    let body = b"[42,730,false]";
    let mut wire = Vec::new();
    write_frame(&mut wire, body).unwrap();
    let reading = parse_reading(&read_frame(&mut wire.as_slice()).unwrap().unwrap()).unwrap();
    assert_eq!((reading.token, reading.value, reading.muted), (42, 730, false));
    assert!(parse_reading("[0,0,false]").is_none());
    assert!(parse_reading("[3,1001,false]").is_none());
    assert!(read_frame(&mut 129u32.to_le_bytes().as_slice()).is_err());
}
