//! Resolve the foreground Shell folder, including the active Explorer tab.
//! The keyboard callback never enters COM, reads files or touches UI state.
use super::viewer::FileData;
use super::*;
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;
use windows::Win32::System::{Com::*, Threading::GetCurrentThreadId, Variant::VARIANT};
use windows::Win32::UI::Shell::*;
#[cfg(test)]
#[path = "preview_shell_nav_tests.rs"]
mod navigation_tests;

pub(super) const KEY: u32 = WM_APP + 41;
pub(super) const READY: u32 = WM_APP + 42;
static ACTIVE: AtomicIsize = AtomicIsize::new(0);
static IMAGE_ACTIVE: AtomicIsize = AtomicIsize::new(0);
static IMAGE_AVAILABLE: AtomicIsize = AtomicIsize::new(0);
static PREVIEW_WINDOW: AtomicIsize = AtomicIsize::new(0);
pub(super) fn set_preview_keys(view: isize, state: Option<(HWND, bool, bool)>) {
    let (hwnd, editable, focused) = state.unwrap_or((HWND::default(), false, false));
    PREVIEW_WINDOW.store(hwnd.0 as isize, Ordering::Relaxed);
    IMAGE_AVAILABLE.store(if editable { view } else { 0 }, Ordering::Relaxed);
    IMAGE_ACTIVE.store(if focused { view } else { 0 }, Ordering::Relaxed);
}
thread_local! {
    static OWNER:Cell<HWND>=Cell::new(HWND::default());
    static SPACE:Cell<isize>=const {Cell::new(0)};
}
fn list_class(name: &str) -> bool {
    matches!(name, "SysListView32" | "DirectUIHWND" | "SHELLDLL_DefView")
}

fn focused_view() -> Option<HWND> {
    unsafe {
        let fg = GetForegroundWindow();
        if !matches!(
            sys::class_of(fg).as_str(),
            "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW"
        ) {
            return None;
        }
        let mut gui = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        GetGUIThreadInfo(0, &mut gui).ok()?;
        if gui.hwndActive != fg
            || !gui.hwndCaret.is_invalid()
            || !gui.hwndMenuOwner.is_invalid()
            || (!gui.hwndCapture.is_invalid() && ACTIVE.load(Ordering::Relaxed) == 0)
        {
            return None;
        }
        let mut window = gui.hwndFocus;
        if !list_class(&sys::class_of(window)) {
            return None;
        }
        for _ in 0..8 {
            if sys::class_of(window) == "SHELLDLL_DefView" && GetAncestor(window, GA_ROOT) == fg {
                return Some(window);
            }
            if window == fg {
                break;
            }
            window = GetParent(window).ok()?;
        }
        None
    }
}
pub(super) fn modified() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|vk| unsafe { GetAsyncKeyState(vk.0 as i32) < 0 })
}

unsafe extern "system" fn keyboard(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || CallNextHookEx(None, code, wp, lp);
    if code < 0 {
        return pass();
    }
    let key = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    let vk = VIRTUAL_KEY(key.vkCode as u16);
    let active = ACTIVE.load(Ordering::Relaxed);
    let pressed = |key: VIRTUAL_KEY| GetAsyncKeyState(key.0 as i32) < 0;
    let route = if active != 0 && PREVIEW_WINDOW.load(Ordering::Relaxed) != 0 {
        preview_nav::route(vk.0, IMAGE_ACTIVE.load(Ordering::Relaxed) == active,
            IMAGE_AVAILABLE.load(Ordering::Relaxed) == active, pressed(VK_CONTROL), pressed(VK_SHIFT),
            pressed(VK_MENU), pressed(VK_LWIN) || pressed(VK_RWIN))
    } else { preview_nav::Route::Pass };
    if vk != VK_SPACE
        && (active == 0
            || (route == preview_nav::Route::Pass && !matches!(
                vk,
                VK_ESCAPE | VK_F11 | VK_RETURN | VK_LEFT | VK_RIGHT | VK_DOWN | VK_UP | VK_PRIOR | VK_NEXT
            )))
    {
        return pass();
    }
    let down = wp.0 as u32 == WM_KEYDOWN;
    let send = |vk: VIRTUAL_KEY, view: isize| {
        PostMessageW(
            Some(OWNER.with(Cell::get)),
            KEY,
            WPARAM(vk.0 as usize | ((key.time as usize) << 16)),
            LPARAM(view),
        )
        .is_ok()
    };
    if vk == VK_SPACE {
        let held = SPACE.with(Cell::get);
        if held != 0 {
            if !down {
                SPACE.set(0);
                send(VIRTUAL_KEY(0), held);
            }
            return LRESULT(1);
        }
    }
    if !down || (modified() && route == preview_nav::Route::Pass) {
        return pass();
    }
    let Some(view) = focused_view() else {
        return pass();
    };
    let id = view.0 as isize;
    if active == id {
        match route {
            preview_nav::Route::Key(code) => {
                if send(VIRTUAL_KEY(code), id) { return LRESULT(1); }
                return pass();
            }
            preview_nav::Route::Ignore => return LRESULT(1),
            preview_nav::Route::Pass => {}
        }
    }
    if vk == VK_SPACE {
        if send(vk, id) {
            SPACE.set(id);
            return LRESULT(1);
        }
    } else if active == id && send(vk, id) && matches!(vk, VK_ESCAPE | VK_F11 | VK_LEFT | VK_RIGHT | VK_PRIOR | VK_NEXT)
    {
        return LRESULT(1);
    }
    // Explorer keeps vertical navigation and opens the selection on Enter.
    pass()
}

pub(super) struct Hook(u32);
unsafe extern "system" fn mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 && wp.0 as u32 == WM_LBUTTONDOWN {
        let active = ACTIVE.load(Ordering::Relaxed);
        let preview = HWND(PREVIEW_WINDOW.load(Ordering::Relaxed) as *mut _);
        if active != 0 && !preview.is_invalid() && focused_view() == Some(HWND(active as *mut _)) {
            let point = (*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
            let mut bounds = RECT::default();
            let mut list = RECT::default();
            if GetWindowRect(preview, &mut bounds).is_ok()
                && GetWindowRect(HWND(active as *mut _), &mut list).is_ok()
                && point.x >= list.left && point.x < list.right && point.y >= list.top && point.y < list.bottom
                && !(point.x >= bounds.left && point.x < bounds.right && point.y >= bounds.top && point.y < bounds.bottom) {
                let _ = PostMessageW(Some(OWNER.with(Cell::get)), KEY, WPARAM(preview_nav::LIST_FOCUS as usize), LPARAM(active));
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
impl Hook {
    pub fn install(owner: HWND) -> Option<Self> {
        let dest = owner.0 as isize;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("Nock preview keys".into())
            .spawn(move || unsafe {
                OWNER.set(HWND(dest as _));
                let Ok(module) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                else {
                    return;
                };
                let Ok(hook) =
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), Some(module.into()), 0)
                else {
                    return;
                };
                let Ok(mouse_hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(module.into()), 0) else {
                    let _ = UnhookWindowsHookEx(hook);
                    return;
                };
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                if tx.send(GetCurrentThreadId()).is_ok() {
                    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                        DispatchMessageW(&msg);
                    }
                }
                let _ = UnhookWindowsHookEx(hook);
                let _ = UnhookWindowsHookEx(mouse_hook);
            })
            .ok()?;
        rx.recv().ok().map(Self)
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.0, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn folder_for(view: HWND) -> Option<IFolderView2> {
    let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
    let matches = |dispatch: IDispatch| -> Option<IFolderView2> {
        let provider = dispatch.cast::<IServiceProvider>().ok()?;
        let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).ok()?;
        let candidate = browser.QueryActiveShellView().ok()?;
        if candidate.GetWindow().ok()? != view {
            return None;
        }
        candidate.cast().ok()
    };
    if matches!(
        sys::class_of(GetAncestor(view, GA_ROOT)).as_str(),
        "Progman" | "WorkerW"
    ) {
        return matches(
            shell
                .FindWindowSW(
                    &VARIANT::from(0i32),
                    &VARIANT::default(),
                    SWC_DESKTOP,
                    &mut 0,
                    SWFO_NEEDDISPATCH,
                )
                .ok()?,
        );
    }
    (0..shell.Count().ok()?).find_map(|i| matches(shell.Item(&VARIANT::from(i)).ok()?))
}
unsafe fn selection(folder: &IFolderView2, step: i32) -> Option<(String, usize, usize)> {
    let count = folder.ItemCount(SVGIO_ALLVIEW).ok()?;
    if folder.ItemCount(SVGIO_SELECTION).ok()? != 1 {
        return None;
    }
    let mut index = folder.GetSelectedItem(-1).ok()?;
    if !(0..count).contains(&index) {
        return None;
    }
    if step != 0 {
        let next = (index + step).clamp(0, count - 1);
        if next != index {
            let flags = SVSI_SELECT.0
                | SVSI_FOCUSED.0
                | SVSI_DESELECTOTHERS.0
                | SVSI_ENSUREVISIBLE.0
                | SVSI_SELECTIONMARK.0;
            folder.SelectItem(next, flags as u32).ok()?;
            index = next;
        }
    }
    let item: IShellItem = folder.GetItem(index).ok()?;
    let name = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let path = name.to_string().ok();
    CoTaskMemFree(Some(name.0.cast()));
    Some((path?, index as usize + 1, count as usize))
}

pub(super) type Selection = (FileData, usize, usize, RECT);

/// Display of the selected desktop icon, from its position in the desktop
/// view. Falls back to None when the Shell does not expose a position.
unsafe fn selected_monitor(folder: &IFolderView2, view: HWND, index: i32) -> Option<sys::Monitor> {
    let pidl = folder.Item(index).ok()?;
    if pidl.is_null() {
        return None;
    }
    let pos = folder.GetItemPosition(pidl);
    CoTaskMemFree(Some(pidl as *const _));
    let mut pt = pos.ok()?;
    let mut mode = FOLDERVIEWMODE(0);
    let mut icon = 48i32;
    let _ = folder.GetViewModeAndIconSize(&mut mode, &mut icon);
    pt.x += icon / 2;
    pt.y += icon / 2;
    let _ = ClientToScreen(view, &mut pt);
    sys::monitor_at_point(pt.x, pt.y)
}

fn cursor_monitor_rect() -> Option<RECT> {
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        return sys::monitor_at_point(pt.x, pt.y).map(|m| m.rect);
    }
    None
}
unsafe fn item_name(folder: &IFolderView2, index: i32) -> Option<String> {
    let item: IShellItem = folder.GetItem(index).ok()?;
    let raw = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let path = raw.to_string();
    CoTaskMemFree(Some(raw.0.cast()));
    let path = path.ok()?;
    Some(Path::new(&path).file_name().map_or(path.clone(), |name| name.to_string_lossy().into_owned()))
}
unsafe fn select_commands(folder: &IFolderView2, commands: &[i32], cache: &mut preview_nav::Index) -> Option<()> {
    let commands = &commands[commands.iter().rposition(|command| *command == preview_nav::RESET).map_or(0, |at| at + 1)..];
    let before = selection(folder, 0)?;
    let count = before.2;
    let mut target = before.1 - 1;
    let mut names = Vec::new();
    let initials_requested = commands.iter().any(|command| preview_nav::command_key(*command).is_some());
    if initials_requested {
        // Refresh view order/filter on the worker, reusing the initial masks
        // when names are unchanged. No Shell enumeration occurs in the hook/UI.
        names = (0..count).map(|i| item_name(folder, i as i32).unwrap_or_default()).collect();
        cache.refresh(Arc::new(names.clone()));
    }
    for command in commands {
        if let Some(key) = preview_nav::command_key(*command) {
            target = cache.next(target, key).unwrap_or(target);
        } else if matches!(*command, -1 | 1) {
            target = target.saturating_add_signed(*command as isize).min(count - 1);
        }
    }
    // Selection, rename and sorting may change while Shell is enumerating.
    if selection(folder, 0)? != before { return None; }
    let active = ACTIVE.load(Ordering::Relaxed);
    if initials_requested && active != 0 && IMAGE_ACTIVE.load(Ordering::Relaxed) == active { return None; }
    if target != before.1 - 1 {
        if !names.is_empty() && item_name(folder, target as i32).as_deref() != Some(names[target].as_str()) { return None; }
        folder.SelectItem(target as i32, (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_DESELECTOTHERS.0 | SVSI_ENSUREVISIBLE.0 | SVSI_SELECTIONMARK.0) as u32).ok()?;
    }
    Some(())
}
pub(super) struct Session {
    pub view: isize,
    pub monitor: RECT,
    pub updates: Receiver<Option<Selection>>,
    pub command: mpsc::Sender<i32>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        ACTIVE.store(0, Ordering::Relaxed);
        set_preview_keys(0, None);
    }
}
impl Session {
    pub fn current(&self) -> bool {
        focused_view().is_some_and(|v| v.0 as isize == self.view)
    }
    pub fn start(owner: HWND, id: isize) -> Option<Self> {
        let view = focused_view()?;
        if view.0 as isize != id {
            return None;
        }
        let desktop = matches!(
            sys::class_of(unsafe { GetAncestor(view, GA_ROOT) }).as_str(),
            "Progman" | "WorkerW"
        );
        let fallback = sys::monitor_of_window(view)
            .or_else(sys::primary_monitor)
            .map(|m| m.rect)?;
        let view_raw = view.0 as isize;
        let dest = owner.0 as isize;
        let (command, commands) = mpsc::channel();
        // Bound memory while the UI is decoding the previous selection.
        let (tx, updates) = mpsc::sync_channel(1);
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = cancelled.clone();
        std::thread::Builder::new()
            .name("Nock Shell selection".into())
            .spawn(move || unsafe {
                let notify = |result| {
                    tx.send(result).is_ok()
                        && PostMessageW(Some(HWND(dest as _)), READY, WPARAM(0), LPARAM(0)).is_ok()
                };
                if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                    notify(None);
                    return;
                }
                if let Some(folder) = folder_for(HWND(id as _)) {
                    let mut last = None;
                    let mut pending = Vec::new();
                    let mut initials = preview_nav::Index::default();
                    loop {
                        if stop.load(Ordering::Acquire) || focused_view() != Some(HWND(id as _)) {
                            break;
                        }
                        if !pending.is_empty() {
                            let _ = select_commands(&folder, &pending, &mut initials);
                            pending.clear();
                        }
                        let Some(current) = selection(&folder, 0) else {
                            break;
                        };
                        if last.as_ref() != Some(&current) {
                            // The preview opens on the display of the file's
                            // icon/window; for the desktop this is the selected
                            // icon's position, not the pointer's display.
                            let monitor = if desktop {
                                selected_monitor(&folder, HWND(view_raw as *mut _), current.1 as i32 - 1)
                                    .map(|m| m.rect)
                                    .or_else(cursor_monitor_rect)
                                    .unwrap_or(fallback)
                            } else {
                                fallback
                            };
                            let data = FileData::read_cancellable(&current.0,||stop.load(Ordering::Acquire));
                            if stop.load(Ordering::Acquire) || focused_view() != Some(HWND(id as _)) { break; }
                            // Loading a large/offline file can outlast a selection change.
                            if selection(&folder, 0).as_ref() != Some(&current) { continue; }
                            if !notify(Some((data, current.1, current.2, monitor))) {
                                break;
                            }
                            last = Some(current);
                        }
                        match commands.recv_timeout(Duration::from_millis(350)) {
                            Ok(d) => {
                                if d == 0 {
                                    std::thread::sleep(Duration::from_millis(40));
                                }
                                pending.push(d);
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {},
                            Err(_) => break,
                        };
                        pending.extend(commands.try_iter());
                    }
                }
                notify(None);
                crate::icon_work::clear_thread_cache();
                CoUninitialize();
            })
            .ok()?;
        ACTIVE.store(id, Ordering::Relaxed);
        set_preview_keys(0, None);
        Some(Self {
            view: id,
            monitor: fallback,
            updates,
            command,
            cancelled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a foreground Explorer window containing only the two NOCK_EXPLORER_FIXTURE test files"]
    fn active_explorer_selection() {
        let root = PathBuf::from(std::env::var_os("NOCK_EXPLORER_FIXTURE").unwrap());
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            GetGUIThreadInfo(0, &mut gui).unwrap();
            eprintln!(
                "foreground={} focus={} caret={} capture={}",
                sys::class_of(GetForegroundWindow()),
                sys::class_of(gui.hwndFocus),
                sys::class_of(gui.hwndCaret),
                sys::class_of(gui.hwndCapture)
            );
            let view = focused_view().expect("file list must have focus");
            let folder = folder_for(view).expect("matching active shell tab");
            let (path, index, count) = selection(&folder, 0).expect("one selected item");
            assert_eq!(count, 2);
            assert_eq!(Path::new(&path).parent(), Some(root.as_path()));
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("Static"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut app = App::new(owner, 1.).unwrap();
            app.sync_preview_hook();
            assert!(app.preview_hook.is_some());
            let pump = |app: &mut App, ms: u64| {
                let start = Instant::now();
                let mut msg = MSG::default();
                while start.elapsed() < Duration::from_millis(ms) {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        match msg.message {
                            KEY => app.shell_key(msg.wParam.0, msg.lParam.0),
                            READY => app.shell_ready(),
                            _ => {
                                DispatchMessageW(&msg);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            let press = |app: &mut App, vk: VIRTUAL_KEY, ms| {
                assert_eq!(focused_view(), Some(view));
                assert!(!modified());
                let send = |flags| {
                    let event = INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 {
                            ki: KEYBDINPUT {
                                wVk: vk,
                                dwFlags: flags,
                                ..Default::default()
                            },
                        },
                    };
                    assert_eq!(SendInput(&[event], std::mem::size_of::<INPUT>() as i32), 1);
                };
                send(KEYBD_EVENT_FLAGS(0));
                pump(app, ms);
                let shown = app.preview.is_some();
                send(KEYEVENTF_KEYUP);
                pump(app, 450);
                shown
            };
            press(&mut app, VK_SPACE, 60);
            assert_eq!(app.preview.as_ref().expect("tap to stay").path, path);
            let next = if index == 1 { 1 } else { -1 };
            press(&mut app, if next == 1 { VK_RIGHT } else { VK_LEFT }, 30);
            pump(&mut app, 550);
            let image = app.preview.as_ref().unwrap();
            assert_ne!(image.path, path);
            assert!(image.has_image());
            let _ = ShowWindow(image.hwnd, SW_SHOWNOACTIVATE);
            assert!(IsWindowVisible(image.hwnd).as_bool());
            assert_eq!(focused_view(), Some(view));
            press(&mut app, VK_F11, 30);
            assert!(!app.preview.as_ref().unwrap().full);

            selection(&folder, -next).unwrap();
            pump(&mut app, 650);
            assert_eq!(app.preview.as_ref().unwrap().path, path);
            press(&mut app, VK_SPACE, 50);
            assert!(app.preview.is_none());
            assert!(press(&mut app, VK_SPACE, 820));
            assert!(app.preview.is_none());
            assert_eq!(GetAncestor(view, GA_ROOT), GetForegroundWindow());
            folder
                .SelectItem(index as i32 - 1, SVSI_EDIT.0 as u32)
                .unwrap();
            pump(&mut app, 250);
            GetGUIThreadInfo(0, &mut gui).unwrap();
            eprintln!("rename focus={}", sys::class_of(gui.hwndFocus));
            assert_eq!(sys::class_of(gui.hwndFocus), "Edit");
            assert!(focused_view().is_none());
            let _ = PostMessageW(
                Some(gui.hwndFocus),
                WM_KEYDOWN,
                WPARAM(VK_ESCAPE.0 as usize),
                LPARAM(0),
            );
            drop(app);
            DestroyWindow(owner).unwrap();
        }
    }
    unsafe fn desktop_folder() -> (HWND, IFolderView2) {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let shell: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).unwrap();
            let desktop = shell
                .FindWindowSW(
                    &VARIANT::from(0i32),
                    &VARIANT::default(),
                    SWC_DESKTOP,
                    &mut 0,
                    SWFO_NEEDDISPATCH,
                )
                .unwrap();
            let provider = desktop.cast::<IServiceProvider>().unwrap();
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).unwrap();
            let view = browser.QueryActiveShellView().unwrap().GetWindow().unwrap();
            let list =
                FindWindowExW(Some(view), None, w!("SysListView32"), PCWSTR::null()).unwrap();
            assert!(list_class(&sys::class_of(list)));
            let folder = folder_for(view).expect("desktop folder");
            (view, folder)
        }
    }

    #[test]
    #[ignore = "read-only check of the active desktop Shell view"]
    fn desktop_folder_connection() {
        unsafe {
            let (view, folder) = desktop_folder();
            let list =
                FindWindowExW(Some(view), None, w!("SysListView32"), PCWSTR::null()).unwrap();
            let count = folder.ItemCount(SVGIO_ALLVIEW).unwrap();
            assert!(count >= 0);
            assert_eq!(sys::class_of(view), "SHELLDLL_DefView");
            eprintln!(
                "desktop root={} list={} selected={}",
                sys::class_of(GetAncestor(view, GA_ROOT)),
                sys::class_of(list),
                folder.ItemCount(SVGIO_SELECTION).unwrap()
            );
        }
    }

    #[test]
    #[ignore = "temporarily focuses the desktop and selects one shortcut, without moving it"]
    fn desktop_selection_preview() {
        unsafe {
            let (view, folder) = desktop_folder();
            assert_eq!(
                folder.ItemCount(SVGIO_SELECTION).unwrap(),
                0,
                "leave any user selection alone"
            );
            let count = folder.ItemCount(SVGIO_ALLVIEW).unwrap();
            let index = (0..count)
                .find(|&i| {
                    let Ok(item) = folder.GetItem::<IShellItem>(i) else {
                        return false;
                    };
                    let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) else {
                        return false;
                    };
                    let link = name
                        .to_string()
                        .is_ok_and(|path| path.to_ascii_lowercase().ends_with(".lnk"));
                    CoTaskMemFree(Some(name.0.cast()));
                    link
                })
                .expect("requires a desktop shortcut");
            let old_focus = folder.GetFocusedItem().ok();
            let previous = GetForegroundWindow();
            let root = GetAncestor(view, GA_ROOT);
            let _ = SetForegroundWindow(root);
            let result = folder.SelectItem(index, (SVSI_SELECT.0 | SVSI_FOCUSED.0) as u32);
            std::thread::sleep(Duration::from_millis(240));
            let focused = focused_view();
            let selected = selection(&folder, 0);
            let mut gui = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let _ = GetGUIThreadInfo(0, &mut gui);
            eprintln!(
                "foreground={} focus={} caret={}",
                sys::class_of(GetForegroundWindow()),
                sys::class_of(gui.hwndFocus),
                sys::class_of(gui.hwndCaret)
            );
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("Static"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .ok();
            let preview = owner
                .and_then(|h| Session::start(h, view.0 as isize))
                .and_then(|s| {
                    s.updates
                        .recv_timeout(Duration::from_secs(2))
                        .ok()
                        .flatten()
                });
            if let Some(h) = owner {
                let _ = DestroyWindow(h);
            }
            let _ = folder.SelectItem(index, SVSI_DESELECT.0 as u32);
            if let Some(i) = old_focus.filter(|&i| i >= 0) {
                let _ = folder.SelectItem(i, SVSI_FOCUSED.0 as u32);
            }
            if GetForegroundWindow() == root {
                let _ = SetForegroundWindow(previous);
            }
            result.unwrap();
            assert_eq!(focused, Some(view));
            assert_eq!(selected.unwrap().1, index as usize + 1);
            assert_eq!(preview.unwrap().1, index as usize + 1);
        }
    }
    #[test]
    fn only_list_windows_can_start_preview() {
        for name in [
            "Edit",
            "RichEditD2DPT",
            "Windows.UI.Input.InputSite.WindowClass",
            "SearchBox",
            "ComboBox",
            "SysTreeView32",
        ] {
            assert!(!list_class(name));
        }
        assert!(list_class("DirectUIHWND") && list_class("SysListView32"));
    }
}
