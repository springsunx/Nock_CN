//! Own the real system-cursor tint in a separate recovery process. Both
//! processes keep independent copies; the helper restores on stop, parent exit
//! or timeout. No cursor scheme/registry settings are written.
use super::*;
use std::os::windows::{io::AsRawHandle, process::CommandExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::System::Threading::*;

pub(super) const ROLES: [SYSTEM_CURSOR_ID; 11] = [
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_CROSS,
    OCR_UP,
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
];
// Animated busy cursors are deliberately left intact so restoring does not
// flatten a user's animated cursor into a single frame.
const ARG: &str = "--nock-cursor-guard";

pub(super) struct OwnedCursor(pub(super) HCURSOR);
impl OwnedCursor {
    pub(super) fn copy(cursor: HCURSOR) -> Result<Self> {
        unsafe {
            CopyImage(HANDLE(cursor.0), IMAGE_CURSOR, 0, 0, IMAGE_FLAGS(0))
                .map(|h| Self(HCURSOR(h.0)))
        }
    }
    fn take(self) -> HCURSOR {
        let handle = self.0;
        std::mem::forget(self);
        handle
    }
}
impl Drop for OwnedCursor {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyCursor(self.0);
        }
    }
}

pub(super) fn color_cursor(cursor: HCURSOR) -> Result<OwnedCursor> {
    let image = cursor_image(cursor)?;
    let (w, h) = (image.size.cx, image.size.cy);
    let pixels = glow::tint_cursor(&image.coverage, w as usize, h as usize);
    let surface = Surface::new(w, h, &pixels)?;
    let stride = (w as usize).div_ceil(16) * 2;
    let mut mask = vec![255_u8; stride * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            if image.coverage[y * w as usize + x] > 0. {
                mask[y * stride + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    unsafe {
        let bitmap = CreateBitmap(w, h, 1, 1, Some(mask.as_ptr().cast()));
        if bitmap.0.is_null() {
            return Err(Error::from_thread());
        }
        // CreateIconIndirect copies the bitmaps. Avoid leaving its source
        // bitmap selected into a DC while the cursor is being created.
        let _ = SelectObject(surface.dc, surface.old);
        let result = CreateIconIndirect(&ICONINFO {
            fIcon: false.into(),
            xHotspot: image.hotspot.x as u32,
            yHotspot: image.hotspot.y as u32,
            hbmMask: bitmap,
            hbmColor: surface.bitmap,
        });
        let _ = DeleteObject(bitmap.into());
        result.map(|icon| OwnedCursor(HCURSOR(icon.0)))
    }
}

struct Backup(Vec<(SYSTEM_CURSOR_ID, OwnedCursor)>);
impl Backup {
    fn capture() -> Result<Self> {
        let mut copies = Vec::new();
        for role in ROLES {
            let cursor = unsafe { LoadCursorW(None, PCWSTR(role.0 as usize as *const u16))? };
            copies.push((role, OwnedCursor::copy(cursor)?));
        }
        Ok(Self(copies))
    }
    fn restore(&self) -> bool {
        let mut restored = true;
        for (role, original) in &self.0 {
            let success = OwnedCursor::copy(original.0).is_ok_and(|copy| replace(*role, copy));
            restored &= success;
        }
        if !restored {
            // Last resort: reload the user's configured scheme, without saving
            // settings. Normally the exact in-memory copies above are restored.
            restored = unsafe {
                SystemParametersInfoW(
                    SPI_SETCURSORS,
                    0,
                    None,
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )
                .is_ok()
            };
        }
        restored
    }
}
fn replace(role: SYSTEM_CURSOR_ID, cursor: OwnedCursor) -> bool {
    // SetSystemCursor consumes/destroys the supplied copy. Never pass a shared
    // LoadCursor handle or our retained backup to it.
    unsafe { SetSystemCursor(cursor.take(), role).is_ok() }
}
struct Restore {
    backup: Backup,
    armed: bool,
}
impl Restore {
    fn finish(&mut self) -> bool {
        let armed = std::mem::take(&mut self.armed);
        !armed || self.backup.restore()
    }
}
impl Drop for Restore {
    fn drop(&mut self) {
        self.finish();
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
struct Event(Handle);
impl Event {
    fn create(name: &str) -> Result<Self> {
        unsafe { CreateEventW(None, true, false, &HSTRING::from(name)).map(|h| Self(Handle(h))) }
    }
    fn open(name: &str) -> Result<Self> {
        // SYNCHRONIZE | EVENT_MODIFY_STATE
        unsafe {
            OpenEventW(
                SYNCHRONIZATION_ACCESS_RIGHTS(0x00100002),
                false,
                &HSTRING::from(name),
            )
            .map(|h| Self(Handle(h)))
        }
    }
    fn set(&self) {
        unsafe {
            let _ = SetEvent(self.0 .0);
        }
    }
    fn signaled(&self) -> bool {
        unsafe { WaitForSingleObject(self.0 .0, 0) == WAIT_OBJECT_0 }
    }
}
struct Lease(Handle);
impl Lease {
    fn acquire() -> Result<Self> {
        let handle =
            Handle(unsafe { CreateMutexW(None, false, w!("Local\\NockCursorTintLease"))? });
        let wait = unsafe { WaitForSingleObject(handle.0, 1000) };
        if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
            return Err(Error::from_hresult(E_FAIL));
        }
        Ok(Self(handle))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0 .0);
        }
    }
}

pub(super) struct Guard {
    stop: Event,
    done: Event,
    child: Child,
    backup: Backup,
    active: bool,
    dry_run: bool,
}
impl Guard {
    pub fn start() -> Result<Self> {
        let exe = std::env::current_exe().map_err(|_| Error::from_hresult(E_FAIL))?;
        Self::spawn_for(&exe, std::process::id(), false)
    }
    pub(super) fn spawn_for(exe: &Path, parent: u32, dry_run: bool) -> Result<Self> {
        static SEQUENCE: AtomicU32 = AtomicU32::new(0);
        let backup = Backup::capture()?;
        let tick = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        let base = format!(
            "Local\\NockCursor_{}_{}_{}",
            std::process::id(),
            tick,
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let ready = Event::create(&format!("{base}_ready"))?;
        let stop = Event::create(&format!("{base}_stop"))?;
        let done = Event::create(&format!("{base}_done"))?;
        let mut command = Command::new(exe);
        command
            .arg(ARG)
            .arg(parent.to_string())
            .arg(&base)
            .creation_flags(CREATE_NO_WINDOW.0);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if cfg!(debug_assertions) {
                Stdio::inherit()
            } else {
                Stdio::null()
            });
        if dry_run {
            command.arg("--dry-run");
        }
        let child = command.spawn().map_err(|_| Error::from_hresult(E_FAIL))?;
        let mut guard = Self {
            stop,
            done,
            child,
            backup,
            active: true,
            dry_run,
        };
        let wait = unsafe {
            WaitForMultipleObjects(
                &[ready.0 .0, HANDLE(guard.child.as_raw_handle())],
                false,
                4000,
            )
        };
        if wait != WAIT_OBJECT_0 {
            guard.stop();
            return Err(Error::from_hresult(E_FAIL));
        }
        Ok(guard)
    }
    pub fn check(&mut self) {
        if self.active && self.child.try_wait().ok().flatten().is_some() {
            if !self.done.signaled() && !self.dry_run {
                self.backup.restore();
            }
            self.active = false;
        }
    }
    pub(super) fn stop(&mut self) {
        if !self.active {
            return;
        }
        self.stop.set();
        let wait = unsafe {
            WaitForMultipleObjects(
                &[self.done.0 .0, HANDLE(self.child.as_raw_handle())],
                false,
                2500,
            )
        };
        if (wait != WAIT_OBJECT_0 || !self.done.signaled()) && !self.dry_run {
            self.backup.restore();
        }
        self.active = false;
    }
    #[cfg(test)]
    pub(super) fn restored(&self) -> bool {
        self.done.signaled()
    }
    #[cfg(test)]
    pub(super) fn simulate_helper_exit(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.check();
    }
    #[cfg(test)]
    pub(super) fn wait_restored(&self, ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.done.0 .0, ms) == WAIT_OBJECT_0 }
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(parent: u32, base: &str, dry_run: bool) -> Result<()> {
    if parent == 0 || !base.starts_with("Local\\NockCursor_") || base.len() > 180 {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let ready = Event::open(&format!("{base}_ready"))?;
    let stop = Event::open(&format!("{base}_stop"))?;
    let done = Event::open(&format!("{base}_done"))?;
    let process = Handle(unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(0x00100000), false, parent)? });
    let _lease = Lease::acquire()?;
    let mut restore = Restore {
        backup: Backup::capture()?,
        armed: false,
    };
    if !dry_run {
        let prepared: Result<Vec<_>> = restore
            .backup
            .0
            .iter()
            .map(|(role, cursor)| {
                color_cursor(cursor.0).map(|c| (*role, c)).map_err(|error| {
                    Error::new(E_FAIL, format!("prepare cursor {}: {error:?}", role.0))
                })
            })
            .collect();
        let prepared = prepared?;
        restore.armed = true;
        for (role, cursor) in prepared {
            if !replace(role, cursor) {
                return Err(Error::new(
                    E_FAIL,
                    format!("replace cursor {}: {:?}", role.0, Error::from_thread()),
                ));
            }
        }
    }
    ready.set();
    // The helper also recovers if the UI is terminated or never cleans up.
    unsafe {
        let _ = WaitForMultipleObjects(&[stop.0 .0, process.0], false, 60_000);
    }
    if !restore.finish() {
        return Err(Error::from_hresult(E_FAIL));
    }
    done.set();
    Ok(())
}
pub(super) fn entry() -> Option<Result<()>> {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(ARG) {
        return None;
    }
    let result = (|| {
        let parent = args
            .get(2)
            .and_then(|p| p.parse::<u32>().ok())
            .ok_or_else(|| Error::from_hresult(E_INVALIDARG))?;
        let base = args
            .get(3)
            .ok_or_else(|| Error::from_hresult(E_INVALIDARG))?;
        let dry_run = args.get(4).is_some_and(|p| p == "--dry-run");
        if args.len() > if dry_run { 5 } else { 4 } {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        run(parent, base, dry_run)
    })();
    Some(result)
}
