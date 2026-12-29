use std::cell::Cell;
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, WTSUnRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, TerminateProcess};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use app::App;

const WM_TRAY: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;

static APP: AtomicPtr<App> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static TRAY_MENU_OPEN: Cell<bool> = const { Cell::new(false) };
}

fn tray_menu_open() -> bool {
    TRAY_MENU_OPEN.with(Cell::get)
}

/// The app lives for the whole process and is only touched from the UI thread.
fn app() -> Option<&'static mut App> {
    unsafe { APP.load(Ordering::Relaxed).as_mut() }
}

fn lo(lp: LPARAM) -> i32 {
    (lp.0 & 0xffff) as i16 as i32
}
fn hi(lp: LPARAM) -> i32 {
    ((lp.0 >> 16) & 0xffff) as i16 as i32
}

fn main() -> Result<()> {
    #[cfg(feature = "preview-probe")]
    if let Some(result) = app::preview_probe::entry() { return result; }
    if let Some(result) = alarm_visual::cursor_guard_entry() {
        return result;
    }
    // Ignore launches from a browser host registration left by an older version.
    if std::env::args_os().nth(1).is_some_and(|arg| {
        arg == "--chrome-volume-host" || arg.to_string_lossy().starts_with("chrome-extension://")
    }) {
        return Ok(());
    }
    // Release builds abort on panic, which would make the notch silently vanish.
    // Leave a note in %APPDATA%\\Notch\\crash.log so the cause can be found.
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::write(store::data_dir().join("crash.log"), format!("{info}\n"));
    }));
    // Programs we launch inherit our working directory. Move it somewhere
    // harmless so Snipping Tool & co. never keep the project folder locked.
    let _ = std::env::set_current_dir(store::data_dir());
    unsafe {
        // one instance only
        let _single = CreateMutexW(None, true, w!("Local\\NockSingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }

        // 1 ms timer resolution: the default 15.6 ms makes every timer fire late and uneven
        windows::Win32::Media::timeBeginPeriod(1);
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE (not just COM): needed to accept dropped files and to drag them back out
        windows::Win32::System::Ole::OleInitialize(None)?;

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NockWindow");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!(""), // no title: window pickers (OBS, screen recorders) skip untitled windows
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;

        let mut initial_cfg = store::load_config();
        if initial_cfg.monitor_id.is_empty() {
            if let Some(m) = sys::monitor_for_config("", initial_cfg.monitor) {
                initial_cfg.monitor_id = m.id.clone();
                store::save_config(&initial_cfg);
            }
        }
        let initial_scale = sys::monitor_for_config(&initial_cfg.monitor_id, initial_cfg.monitor).map_or(1.0, |m| m.scale);
        let boxed = Box::new(App::new(hwnd, initial_scale)?);
        APP.store(Box::into_raw(boxed), Ordering::SeqCst);
        shelf::register(hwnd);

        // top bar window (same class; messages are routed by handle in wndproc)
        let bar_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let pop_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let buddy_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let stage_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        let launcher_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!(""),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        if let Some(a) = app() {
            a.buddy = buddy::Buddy::new(buddy_hwnd, a.scale);
            a.stage = scene::Stage::new(stage_hwnd, a.scale);
            a.plan_scene();
            a.plan_peek();
            a.sync_stats();
            a.sync_water();
            a.sync_eyes();
            sys::sync_start_menu(a.cfg.start_menu);
            let mon_w = a.mon.right - a.mon.left;
            a.bar = bar::Bar::new(bar_hwnd, mon_w, a.scale);
            a.pop = pop::Pop::new(pop_hwnd, a.scale);
            a.launcher = Some(launcher::Launcher::new(launcher_hwnd));
        }

        let _ = AddClipboardFormatListener(hwnd);
        let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
        if let Some(a) = app() {
            a.sync_preview_hook();
            a.start_usage();
            a.sync_notice_sources();
            a.cfg.shortcuts.register(hwnd, a.cfg.ocr_ready);
            options::resume_ocr(a);
        }
        let _ = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
        add_tray(hwnd);

        if let Some(a) = app() {
            sys::watch_foreground_location(a.hwnd);
            a.on_foreground();
            a.update_reserve();
            a.sync_bar();
            a.load_brightness_once();
            a.on_media(); // pick up anything the media thread already found
            a.render();
            if !a.hidden {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            a.arm_minute_timer();
            a.check_tasks();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && notes::key(&msg) { continue; }
            if msg.message == WM_KEYDOWN
                && text_input::paste_shortcut(VIRTUAL_KEY(msg.wParam.0 as u16))
                && app().is_some_and(|a| a.is_editing_window(msg.hwnd))
            {
                // Route the key before TranslateMessage can also generate a
                // WM_CHAR for Ctrl+V. A single shortcut inserts text once.
                msg.message = WM_PASTE;
                msg.wParam = WPARAM(0);
                msg.lParam = LPARAM(0);
            } else {
                let _ = TranslateMessage(&msg);
            }
            DispatchMessageW(&msg);
        }

        #[allow(unreachable_code)]
        quit_now(hwnd)
    }
}

/// Remove everything we registered and terminate the process immediately.
/// Result of the background update check (see sys::check_update).
fn on_update(hwnd: HWND, code: usize) {
    let cur = env!("CARGO_PKG_VERSION");
    let latest = sys::LATEST.lock().unwrap().clone();
    let show = |text: &str, flags: MESSAGEBOX_STYLE| unsafe { MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("Nock 简体中文版"), flags | MB_SETFOREGROUND) };
    match code {
        0 => {
            show("无法查询上游版本，请检查网络连接。", MB_OK | MB_ICONINFORMATION);
        }
        1 => {
            show(&format!("当前版本为 {cur}，上游暂无更新。"), MB_OK | MB_ICONINFORMATION);
        }
        _ => {
            let q = format!("上游已有 {}，当前汉化版基于 {cur}。\n\n要打开上游发布页查看详情吗？", latest.trim_start_matches('v'));
            if show(&q, MB_YESNO | MB_ICONQUESTION) == IDYES {
                sys::open_releases();
            }
        }
    }
}

/// Result of the elevated rs.exe install / uninstall (see sys::search_service).
fn on_search_service(hwnd: HWND, wp: usize) {
    let uninstall = (wp >> 8) != 0;
    let verb = if uninstall { "卸载" } else { "安装" };
    let (text, flags) = match wp & 0xff {
        0 => (format!("搜索服务已{verb}。"), MB_OK | MB_ICONINFORMATION),
        1 => (format!("已取消{verb}搜索服务。"), MB_OK | MB_ICONINFORMATION),
        _ => (format!("{verb}搜索服务失败。请确认 rs.exe 可以正常运行，或稍后重试。"), MB_OK | MB_ICONWARNING),
    };
    unsafe {
        MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("Nock 简体中文版"), flags | MB_SETFOREGROUND);
    }
}

fn quit_now(hwnd: HWND) -> ! {
    unsafe {
        remove_tray(hwnd);
        let _ = RemoveClipboardFormatListener(hwnd);
        if let Some(a) = app() {
            a.clean_drag_images(true);
            a.usage.finish();
            a.cfg.shortcuts.unregister(hwnd);
        }
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

unsafe extern "system" fn win_event(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if let Some(a) = app() {
        if _event==EVENT_SYSTEM_FOREGROUND {a.usage_foreground();}
        sys::watch_foreground_location(a.hwnd);
        a.on_foreground();
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == notes::WM_OPEN {
        notes::open(hwnd, wp.0 != 0);
        return LRESULT(0);
    }
    if msg == WM_CLOSE && !notes::prepare_exit() { return LRESULT(0); }
    if msg == WM_TRAY {
        on_tray(hwnd, lp);
        return LRESULT(0);
    }
    if msg == WM_CONTEXTMENU && show_editor_context_menu(hwnd, lp) {
        return LRESULT(0);
    }
    // Item menus consume WM_RBUTTONUP first; editor menus take precedence above.
    // Reuse the tray commands only for the main window's remaining context menu.
    if msg == WM_CONTEXTMENU
        && app().is_some_and(|a| a.app_menu_available(hwnd))
    {
        open_app_menu(hwnd);
        return LRESULT(0);
    }
    let Some(a) = app() else {
        return DefWindowProcW(hwnd, msg, wp, lp);
    };
    if msg == WM_PASTE && a.is_editing_window(hwnd) {
        a.paste_editor(hwnd);
        return LRESULT(0);
    }
    a.ime.on_message(hwnd, msg, wp, lp);
    if a.is_launcher(hwnd) {
        return a.launcher_msg(hwnd, msg, wp, lp);
    }
    if a.is_bar(hwnd) {
        return a.bar_msg(hwnd, msg, wp, lp);
    }
    if a.is_pop(hwnd) {
        return a.pop_msg(hwnd, msg, wp, lp);
    }
    if a.is_buddy(hwnd) || a.is_stage(hwnd) {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_INPUT => { a.alarm_input(lp); a.on_notice_input(lp); return DefWindowProcW(hwnd,msg,wp,lp); }
        WM_WTSSESSION_CHANGE if wp.0 == WTS_SESSION_UNLOCK as usize => a.resume_notice_sources(),
        WM_POWERBROADCAST => {
            a.on_notice_power(wp,lp);
            if wp.0==PBT_APMRESUMEAUTOMATIC as usize {a.resume_notice_sources();}
            return DefWindowProcW(hwnd,msg,wp,lp);
        }
        WM_TIMER => a.on_timer(wp.0),
        WM_MOUSEMOVE => a.on_mouse_move(lo(lp), hi(lp)),
        WM_MOUSELEAVE => a.on_mouse_leave(),
        WM_RBUTTONUP if a.context_menu(lo(lp),hi(lp)) => {}
        WM_LBUTTONDOWN => a.on_lbutton_down(lo(lp), hi(lp)),
        WM_LBUTTONUP => a.on_lbutton_up(lo(lp), hi(lp)),
        WM_LBUTTONDBLCLK => a.on_lbutton_double_click(lo(lp), hi(lp)),
        WM_CAPTURECHANGED => a.on_capture_lost(),
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as u16 as i16 as i32;
            let mut p = POINT {
                x: lo(lp),
                y: hi(lp),
            };
            let _ = ScreenToClient(hwnd, &mut p);
            a.on_wheel(delta, p.x, p.y);
        }
        WM_KEYUP if wp.0 == VK_SPACE.0 as usize => a.release_preview_key(),
        WM_KEYDOWN if wp.0 == VK_SPACE.0 as usize && lp.0 & (1 << 30) != 0 && !a.is_entering() => {}
        WM_KEYDOWN if a.on_entry_key(wp.0 as u16) => {}
        WM_KEYDOWN if a.on_shelf_key(wp.0 as u16) => {}
        WM_CHAR => a.on_char(wp.0 as u16),
        WM_KILLFOCUS => a.on_kill_focus(),
        WM_MOUSEACTIVATE => {
            let r = if a.is_entering() {
                MA_ACTIVATE
            } else {
                MA_NOACTIVATE
            };
            return LRESULT(r as isize);
        }
        WM_CLIPBOARDUPDATE => a.on_clipboard(),
        WM_SETTINGCHANGE => a.on_theme_change(),
        WM_HOTKEY => {
            if let Some(command) = a.cfg.shortcuts.lookup(wp.0) {
                if !options::capture_registered(a, command) { command.run(a); }
            }
        }
        WM_DPICHANGED => {
            a.alarm_display_changed();
            a.on_display_change((wp.0 & 0xffff) as f32 / 96.0);
        }
        WM_DISPLAYCHANGE => {
            a.alarm_display_changed();
            let scale = sys::monitor_for_config(&a.cfg.monitor_id, a.cfg.monitor).map_or(1.0, |m| m.scale);
            a.on_display_change(scale);
            options::display_changed(a);
        }
        WM_DESTROY => {
            notes::flush();
            let _ = WTSUnRegisterSessionNotification(hwnd);
            a.clear_alarm_effects();
            a.usage.finish();
            a.cfg.shortcuts.unregister(hwnd);
            sys::reserve_top(hwnd, &RECT::default(), 0);
            PostQuitMessage(0)
        }
        m if m == app::WM_SHELL_KEY => a.shell_key(wp.0, lp.0),
        m if m == app::WM_SHELL_READY => a.shell_ready(),
        m if m == app::WM_VIEW_INPUT => a.viewer_input(HWND(wp.0 as *mut _), lp.0),
        m if m == app::WM_PREVIEW_CLOSE => a.dismiss_image(HWND(wp.0 as *mut _)),
        m if m == app::WM_FRAME => a.on_frame(),
        m if m == media::WM_MEDIA => a.on_media(),
        m if m == lyrics::WM_READY => a.on_lyrics_ready(),
        m if m == player_volume::WM_PLAYER_VOLUME => a.on_player_volume(),
        m if m == notice::sources::WM_NOTICE => a.on_system_notice(),
        m if m == app::WM_SHELF_FOLDER => a.on_shelf_folder_ready(),
        m if m == app::WM_DISK_SPACE => a.on_disk_space_ready(),
        m if m == app::WM_RECYCLE_READY => a.on_recycle_ready(),
        m if m == app::WM_ICONS_READY => a.on_icons_ready(),
        m if m == app::WM_PREVIEW_READY => a.on_preview_ready(),
        m if m == app::WM_PREVIEW_COPY => a.on_preview_copy_ready(),
        m if m == app::WM_PREVIEW_NAV => a.on_preview_nav_ready(),
        m if m == app::WM_RICH_CLIPBOARD => a.on_rich_clipboard_ready(),
        m if m == app::WM_OCR_READY => a.on_ocr_ready(),
        m if m == app::WM_PICTURE_PASTE => a.on_picture_paste_ready(),
        m if m == app::WM_CONTROLS_READY => a.on_controls_ready(),
        m if m == desktop_layout::WM_FINISHED => a.on_desktop_layout(),
        m if m == desktop_layout::WM_REFRESH => a.on_desktop_view_refresh(),
        m if m == options::WM_OPEN => options::open(a),
        m if m == radio::WM_RADIO => a.on_radio(),
        m if m == radio::WM_BTDONE => a.on_bt_done(wp.0 != 0),
        m if m == sys::WM_POP => a.on_pop_data(),
        m if m == sys::WM_EDGE => a.on_edge(),
        m if m == sys::WM_FSCHK => a.on_fullscreen_check(),
        m if m == sys::WM_APPLIST => a.on_app_list(),
        m if m == sys::WM_UPDATE => {
            options::update_finished(a);
            on_update(options::visible_window(a).unwrap_or(hwnd), wp.0);
        }
        m if m == sys::WM_SEARCH_SVC => {
            options::search_service_finished(a, wp.0);
            on_search_service(options::visible_window(a).unwrap_or(hwnd), wp.0);
        }
        m if m == sys::WM_MIC => a.update_call(),
        m if m == sys::WM_BRIGHT => a.on_brightness(wp.0 != 0, lp.0 as u32),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

fn show_editor_context_menu(hwnd: HWND, lp: LPARAM) -> bool {
    if text_input::menu_open() { return false; }
    let mouse = (lp.0 != -1).then(|| POINT { x: lo(lp), y: hi(lp) });
    let Some(at) = app().and_then(|a| a.editor_menu_point(hwnd, mouse)) else { return false };
    let paste = text_input::show_paste_menu(hwnd, at);
    if let Some(a) = app() {
        if paste {
            a.paste_editor(hwnd);
        }
        if unsafe { GetForegroundWindow() } != hwnd {
            if a.is_pop(hwnd) {
                a.end_pw(false);
                a.render_pop();
            } else {
                a.on_kill_focus();
            }
        }
    }
    true
}

// --------------------------------------------------------------------- tray

/// The Notch icon, built from the PNG compiled into the exe (no resource compiler
/// needed). Falls back to the stock application icon if that ever fails.
fn app_icon() -> HICON {
    static PNG: &[u8] = include_bytes!("../assets/icon.png");
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        CreateIconFromResourceEx(PNG, true, 0x0003_0000, size, size, LR_DEFAULTCOLOR)
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default()
    }
}

fn add_tray(hwnd: HWND) {
    unsafe {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: app_icon(),
            ..Default::default()
        };
        let tip: Vec<u16> = "Nock 简体中文版".encode_utf16().collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn on_tray(hwnd: HWND, lp: LPARAM) {
    let ev = (lp.0 & 0xffff) as u32;
    if ev != WM_RBUTTONUP && ev != WM_CONTEXTMENU {
        if ev == WM_LBUTTONUP {
            if let Some(a) = app() {
                a.toggle_panel(false);
            }
        }
        return;
    }
    open_app_menu(hwnd);
}

fn open_app_menu(hwnd: HWND) {
    if tray_menu_open() {
        return;
    }
    let Some(notch) = app().map(|a| {
        let label = if a.tucked { "显示刘海" } else { "隐藏刘海" };
        let binding = a.cfg.shortcuts.get(shortcuts::Command::Notch);
        if binding.key.is_some() && !binding.inactive() {
            format!("{label}\t{}", binding.label())
        } else { label.to_string() }
    }) else { return };
    match show_tray_menu(&notch) {
        1 => options::request_open(hwnd),
        5 => {
            if let Some(a) = app() {
                a.toggle_tucked();
            }
        }
        9 => {
            if !notes::prepare_exit() { return; }
            let layout = app().and_then(|a| a.desktop_on_exit());
            desktop_layout::close_with_layout(layout, || unsafe { let _ = DestroyWindow(hwnd); });
            quit_now(hwnd);
        }
        _ => {
            if let Some(a) = app() {
                a.on_foreground();
            }
        }
    }
}

fn show_tray_menu(notch: &str) -> i32 {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("选项"));
        let _ = AppendMenuW(menu, MF_STRING, 5, &HSTRING::from(notch));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, 9, w!("退出 Nock"));

        // A notification-area menu needs a foreground owner. Use a zero-sized
        // tool window so Windows never activates the notch to show the menu.
        let Ok(owner) = CreateWindowExW(
            WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP,
            0, 0, 0, 0, None, None, None, None,
        ) else {
            let _ = DestroyMenu(menu);
            return 0;
        };
        let previous = GetForegroundWindow();
        TRAY_MENU_OPEN.with(|open| open.set(true));
        let _ = ShowWindow(owner, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(owner);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, None, owner, None,
        );
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        if GetForegroundWindow() == owner && IsWindow(Some(previous)).as_bool() {
            let _ = SetForegroundWindow(previous);
        }
        let _ = DestroyWindow(owner);
        let _ = DestroyMenu(menu);
        TRAY_MENU_OPEN.with(|open| open.set(false));
        cmd.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_messages_are_all_different() {
        let all = [
            ("media", media::WM_MEDIA),
            ("lyrics", lyrics::WM_READY),
            ("lyrics source test", lyrics::probe::WM_READY),
            ("player volume", player_volume::WM_PLAYER_VOLUME),
            ("shelf folder", app::WM_SHELF_FOLDER),
            ("disk space", app::WM_DISK_SPACE),
            ("recycle bin", app::WM_RECYCLE_READY),
            ("panel icons", app::WM_ICONS_READY),
            ("panel preview", app::WM_PREVIEW_READY),
            ("preview copy", app::WM_PREVIEW_COPY),
            ("preview initials", app::WM_PREVIEW_NAV),
            ("rich clipboard", app::WM_RICH_CLIPBOARD),
            ("ocr", app::WM_OCR_READY),
            ("ocr download", options::WM_OCR_DOWNLOAD),
            ("picture paste", app::WM_PICTURE_PASTE),
            ("controls", app::WM_CONTROLS_READY),
            ("notices", notice::sources::WM_NOTICE),
            ("desktop layout", desktop_layout::WM_FINISHED),
            ("desktop refresh", desktop_layout::WM_REFRESH),
            ("options", options::WM_OPEN),
            ("notes", notes::WM_OPEN),
            ("brightness", sys::WM_BRIGHT),
            ("tray", WM_TRAY),
            ("radio", radio::WM_RADIO),
            ("popup", sys::WM_POP),
            ("edge", sys::WM_EDGE),
            ("fullscreen", sys::WM_FSCHK),
            ("bluetooth done", radio::WM_BTDONE),
            ("app list", sys::WM_APPLIST),
            ("update", sys::WM_UPDATE),
            ("search service", sys::WM_SEARCH_SVC),
            ("mic", sys::WM_MIC),
            ("frame", app::WM_FRAME),
            ("preview close", app::WM_PREVIEW_CLOSE),
            ("preview input", app::WM_VIEW_INPUT),
            ("preview key", app::WM_SHELL_KEY),
            ("preview selection", app::WM_SHELL_READY),
            ("launcher results", launcher::WM_RESULTS),
            ("launcher icons", launcher::WM_ICONS),
            ("run completion", launcher::WM_RUN),
            ("search preview data", launcher::WM_PREVIEW_DATA),
        ];
        for (i, (na, a)) in all.iter().enumerate() {
            for (nb, b) in &all[i + 1..] {
                assert_ne!(a, b, "{na} and {nb} use the same message number");
            }
        }
    }
}
