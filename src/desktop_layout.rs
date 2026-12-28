//! Plan arrangements in screen coordinates and commit them through Explorer.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, IServiceProvider};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowThreadProcessId, IsChild, PostMessageW, EVENT_OBJECT_CREATE,
    EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER, OBJID_CLIENT, WINEVENT_OUTOFCONTEXT, WM_APP,
};

pub(crate) const WM_FINISHED: u32 = WM_APP + 18;
pub(crate) const WM_REFRESH: u32 = WM_APP + 19;
const UNAVAILABLE: &str = "无法读取 Windows 桌面视图";
const CHANGED: &str = "桌面或显示器已变化，请重试";
const AUTO_ARRANGE: &str = "请先关闭桌面「查看 → 自动排列图标」";
const SAVE_FAILED: &str = "Explorer 未能保存桌面布局";
type LayoutResult<T> = Result<T, &'static str>;
type Positions = BTreeMap<String, POINT>;

thread_local! {
    static WATCHED_VIEW: Cell<Option<(HWND, HWND)>> = const { Cell::new(None) };
}

pub(crate) struct RefreshWatch {
    view: isize,
    hook: HWINEVENTHOOK,
}

impl RefreshWatch {
    pub(crate) fn new(view: isize, notify: HWND) -> Option<Self> {
        let window = HWND(view as *mut _);
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut process)); }
        if process == 0 { return None; }
        let hook = unsafe {
            SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_REORDER, None, Some(view_event), process, 0, WINEVENT_OUTOFCONTEXT)
        };
        if hook.is_invalid() { return None; }
        WATCHED_VIEW.with(|state| state.set(Some((window, notify))));
        Some(Self { view, hook })
    }

    pub(crate) fn view(&self) -> isize { self.view }
}

impl Drop for RefreshWatch {
    fn drop(&mut self) {
        WATCHED_VIEW.with(|state| state.set(None));
        unsafe { let _ = UnhookWinEvent(self.hook); }
    }
}

unsafe extern "system" fn view_event(_: HWINEVENTHOOK, event: u32, source: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object != OBJID_CLIENT.0 || !matches!(event, EVENT_OBJECT_CREATE | EVENT_OBJECT_DESTROY | EVENT_OBJECT_REORDER) {
        return;
    }
    if let Some((view, notify)) = WATCHED_VIEW.with(Cell::get) {
        if source == view || unsafe { IsChild(view, source) }.as_bool() {
            unsafe { let _ = PostMessageW(Some(notify), WM_REFRESH, WPARAM(0), LPARAM(0)); }
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Display {
    device: [u16; 32],
    bounds: RECT,
    work: RECT,
}

impl Display {
    pub(crate) fn same_device(&self, other: &Self) -> bool { self.device == other.device }

    pub(crate) fn at_window(hwnd: HWND) -> Option<Self> {
        Self::read(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
    }

    fn read(handle: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        unsafe { GetMonitorInfoW(handle, (&mut info as *mut MONITORINFOEXW).cast()) }.as_bool().then_some(Self {
            device: info.szDevice,
            bounds: info.monitorInfo.rcMonitor,
            work: info.monitorInfo.rcWork,
        })
    }

    pub(crate) fn same_except_top(&self, other: &Self) -> bool {
        self.same_device(other) && self.bounds == other.bounds
            && self.work.left == other.work.left && self.work.right == other.work.right
            && self.work.bottom == other.work.bottom
    }

    fn current(&self) -> Option<Self> {
        let center = POINT {
            x: self.bounds.left + (self.bounds.right - self.bounds.left) / 2,
            y: self.bounds.top + (self.bounds.bottom - self.bounds.top) / 2,
        };
        Self::read(unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) })
    }

    fn unchanged(&self) -> bool {
        self.current().as_ref() == Some(self)
    }
}

#[derive(Clone)]
pub(crate) struct Undo {
    pub(crate) display: Display,
    pub(crate) view: isize,
    sort_before: Vec<SORTCOLUMN>,
    before: Positions,
    after: Positions,
    origin: POINT,
    spacing: POINT,
}

impl Undo {
    pub(crate) fn same_target(&self, other: &Self) -> bool {
        self.display == other.display && self.view == other.view && self.origin == other.origin
            && self.spacing == other.spacing && self.after == other.after
    }

    fn matches_before_exit(&self, current: &Snapshot) -> bool {
        current.flags & FWF_AUTOARRANGE.0 as u32 == 0 && current.sort.is_empty()
            && self.origin == current.origin && self.spacing == current.spacing
            && current.matches_positions(&self.after)
    }

    // The appbar can change both the top margin and Explorer's row height.
    // Only project known grid cells when the monitor and other edges match.
    fn align_to(&mut self, display: &Display, current: &Snapshot) -> bool {
        if self.origin != current.origin || !self.display.same_except_top(display) { return false; }
        if self.display == *display { return self.spacing == current.spacing; }
        if current.flags & FWF_SNAPTOGRID.0 as u32 == 0 || self.spacing.x != current.spacing.x {
            return false;
        }
        let rows = |work: RECT, gap: i32, points: &Positions| {
            let values = points.values().map(|p| current.screen(*p))
                .filter(|p| contains(display.bounds, *p)).map(|p| p.y);
            axis_start(work.top, gap, values)
        };
        let old_step = self.spacing.y;
        let new_step = current.spacing.y;
        let old_start = rows(self.display.work, old_step, &self.after);
        let new_start = rows(display.work, new_step, &current.positions());
        for local in self.before.values_mut().chain(self.after.values_mut()) {
            let p = current.screen(*local);
            if !contains(display.bounds, p) { continue; }
            let delta = p.y - old_start;
            if delta < 0 || delta % old_step != 0 { return false; }
            let y = new_start + delta / old_step * new_step;
            if y + new_step > display.work.bottom { return false; }
            local.y = y - current.origin.y;
        }
        self.spacing = current.spacing;
        self.display = display.clone();
        true
    }

    fn target(&self, display: &Display, current: &Snapshot, positions: &Positions) -> LayoutResult<Positions> {
        if !current.sort.is_empty() || &self.display != display || self.origin != current.origin || self.spacing != current.spacing
            || (&self.after != positions && &self.before != positions)
        {
            return Err("桌面布局已变化，无法安全撤销");
        }
        Ok(self.before.clone())
    }

    fn repair(&self, current: &Snapshot, desired: &mut Positions) -> bool {
        if !current.sort.is_empty() || self.origin != current.origin || self.spacing != current.spacing { return false; }
        let mut changes = BTreeMap::new();
        for (id, target) in &self.after {
            let Some(original) = self.before.get(id).filter(|&point| point != target) else { continue };
            match desired.get(id) {
                Some(position) if position == target => {}
                Some(position) if position == original => { changes.insert(id, *target); }
                // A deleted icon or a new position could reflect a manual edit.
                _ => return false,
            }
        }
        for (id, target) in &changes {
            let size = current.spacing;
            if desired.iter().any(|(other, position)| {
                let position = changes.get(other).unwrap_or(position);
                other != *id && (position.x - target.x).abs() < size.x && (position.y - target.y).abs() < size.y
            }) {
                return false;
            }
        }
        let changed = !changes.is_empty();
        for (id, target) in changes { desired.insert(id.clone(), target); }
        changed
    }
}

// Explorer can present a different layout after the appbar is removed. Only
// bridge that transition for a layout explicitly requested in this session.
// Never keep a persisted list of desktop paths or reapply positions at startup.
struct ExitLayout {
    layout: Undo,
    flags: u32,
}

impl ExitLayout {
    fn capture(mut layout: Undo) -> LayoutResult<Self> {
        let desktop = Desktop::open()?;
        let current = desktop.read(false)?;
        if layout.view == 0 || desktop.view_id() != layout.view || !layout.display.unchanged()
            || !layout.matches_before_exit(&current) {
            return Err(CHANGED);
        }
        // Only the current layout needs to fit the new grid, not the undo positions.
        layout.before.clear();
        Ok(Self { layout, flags: current.flags })
    }

    fn target(&self, display: &Display, current: &Snapshot) -> LayoutResult<Positions> {
        let old = &self.layout;
        if !display.same_except_top(&old.display) || display.work.top >= old.display.work.top
            || current.origin != old.origin {
            return Err(CHANGED);
        }
        if current.flags != self.flags || !current.sort.is_empty() {
            return Err(CHANGED);
        }
        if current.icons.len() != old.after.len() { return Err(CHANGED); }
        for icon in &current.icons {
            let &p = old.after.get(&icon.id).ok_or(CHANGED)?;
            let here = contains(display.bounds, current.screen(p));
            if here != contains(display.bounds, current.screen(icon.position))
                || (!here && icon.position != p) { return Err(CHANGED); }
        }
        let mut mapped = old.clone();
        if current.flags & FWF_SNAPTOGRID.0 as u32 != 0 {
            if !mapped.align_to(display, current) { return Err(CHANGED); }
        } else if current.spacing != old.spacing {
            return Err(CHANGED);
        }
        Ok(mapped.after)
    }

    fn finish(self) -> LayoutResult<()> {
        // Work area and icon positions are published separately. Wait for two
        // matching samples, then use the normal verified write and rollback.
        let desktop = Desktop::open()?;
        let mut previous: Option<(Display, Snapshot)> = None;
        for wait in [200, 180, 240, 300] {
            std::thread::sleep(Duration::from_millis(wait));
            if desktop.view_id() != self.layout.view { return Err(CHANGED); }
            let display = self.layout.display.current().ok_or(CHANGED)?;
            if display == self.layout.display { previous = None; continue; }
            let current = desktop.read(false)?;
            let before = current.positions();
            if !previous.as_ref().is_some_and(|(last, snapshot)| {
                last == &display && same_view(snapshot, &current) && snapshot.matches_positions(&before)
            }) {
                previous = Some((display, current));
                continue;
            }
            let target = self.target(&display, &current)?;
            return commit_positions(&desktop, &current, &before, &target, &[], || display.unchanged());
        }
        Err(CHANGED)
    }
}

pub(crate) fn close_with_layout(layout: Option<Undo>, close: impl FnOnce()) {
    let pending = layout.and_then(|layout| ExitLayout::capture(layout).ok());
    close();
    if let Some(plan) = pending { let _ = plan.finish(); }
}

pub(crate) enum Finished {
    Arranged(usize, Undo),
    Confirmed(Undo),
    Unchanged,
    Restored(Undo),
    RefreshChecked,
    Failed(&'static str),
}

pub(crate) fn start(hwnd: HWND, display: Display, undo: Option<Undo>) -> std::io::Result<Receiver<Finished>> {
    spawn(hwnd, move || run(&display, undo))
}

pub(crate) fn check_refresh(hwnd: HWND, layouts: Vec<Undo>) -> std::io::Result<Receiver<Finished>> {
    spawn(hwnd, move || {
        let desktop = Desktop::open()?;
        let initial = desktop.read(false)?;
        if initial.flags & FWF_AUTOARRANGE.0 as u32 != 0 { return Ok(Finished::RefreshChecked); }
        let before = initial.positions();
        let mut desired = before.clone();
        let mut displays = Vec::new();
        let view = desktop.view_id();
        for mut layout in layouts {
            let Some(display) = layout.display.current() else { continue };
            if layout.view == view && layout.align_to(&display, &initial) && layout.repair(&initial, &mut desired) {
                displays.push(display);
            }
        }
        if desired != before {
            commit_positions(&desktop, &initial, &before, &desired, &[], || displays.iter().all(|display| display.unchanged()))?;
        }
        Ok(Finished::RefreshChecked)
    })
}

fn spawn(hwnd: HWND, job: impl FnOnce() -> LayoutResult<Finished> + Send + 'static) -> std::io::Result<Receiver<Finished>> {
    let hwnd = hwnd.0 as isize;
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new().name("desktop-layout".into()).spawn(move || {
        let finished = if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() {
            let result = job().unwrap_or_else(Finished::Failed);
            unsafe { CoUninitialize(); }
            result
        } else {
            Finished::Failed(UNAVAILABLE)
        };
        let _ = send.send(finished);
        unsafe { let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_FINISHED, WPARAM(0), LPARAM(0)); }
    })?;
    Ok(receive)
}

struct Pidl(*mut ITEMIDLIST);

impl Pidl {
    fn new(value: *mut ITEMIDLIST) -> LayoutResult<Self> {
        if value.is_null() { Err(CHANGED) } else { Ok(Self(value)) }
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.cast())); }
    }
}

#[derive(PartialEq, Eq)]
enum Kind { System, Shortcut, Folder, File(String) }

struct Icon {
    id: String,
    name: String,
    kind: Kind,
    position: POINT,
}

struct Snapshot {
    icons: Vec<Icon>,
    children: Vec<Pidl>,
    origin: POINT,
    spacing: POINT,
    flags: u32,
    sort: Vec<SORTCOLUMN>,
}

impl Snapshot {
    fn positions(&self) -> Positions {
        self.icons.iter().map(|icon| (icon.id.clone(), icon.position)).collect()
    }

    fn matches_positions(&self, positions: &Positions) -> bool {
        self.icons.len() == positions.len()
            && self.icons.iter().all(|icon| positions.get(&icon.id) == Some(&icon.position))
    }

    fn screen(&self, local: POINT) -> POINT {
        POINT { x: local.x + self.origin.x, y: local.y + self.origin.y }
    }

    fn local(&self, screen: POINT) -> POINT {
        POINT { x: screen.x - self.origin.x, y: screen.y - self.origin.y }
    }
}

struct Desktop {
    view: IShellView,
    folder: IFolderView2,
    root: Pidl,
    list: HWND,
}

impl Desktop {
    fn view_id(&self) -> isize {
        unsafe { self.view.GetWindow() }.map_or(0, |view| view.0 as isize)
    }
    fn open() -> LayoutResult<Self> {
        unsafe {
            let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).map_err(|_| UNAVAILABLE)?;
            let dispatch = shell.FindWindowSW(&VARIANT::from(0i32), &VARIANT::default(), SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)
                .map_err(|_| UNAVAILABLE)?;
            let provider = dispatch.cast::<IServiceProvider>().map_err(|_| UNAVAILABLE)?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).map_err(|_| UNAVAILABLE)?;
            let view = browser.QueryActiveShellView().map_err(|_| UNAVAILABLE)?;
            let root = Pidl::new(SHGetSpecialFolderLocation(None, CSIDL_DESKTOP as i32).map_err(|_| UNAVAILABLE)?)?;
            Self::from_view(view, root)
        }
    }

    fn from_view(view: IShellView, root: Pidl) -> LayoutResult<Self> {
        unsafe {
            let view_window = view.GetWindow().map_err(|_| UNAVAILABLE)?;
            let list = FindWindowExW(Some(view_window), None, windows::core::w!("SysListView32"), PCWSTR::null())
                .unwrap_or(view_window);
            let folder = view.cast::<IFolderView2>().map_err(|_| UNAVAILABLE)?;
            Ok(Self { view, folder, root, list })
        }
    }

    fn read(&self, classify: bool) -> LayoutResult<Snapshot> {
        unsafe {
            let flags = self.folder.GetCurrentFolderFlags().map_err(|_| UNAVAILABLE)?;
            let mut spacing = POINT::default();
            self.folder.GetSpacing(&mut spacing).map_err(|_| UNAVAILABLE)?;
            if spacing.x <= 0 || spacing.y <= 0 { return Err(UNAVAILABLE); }
            let mut origin = POINT::default();
            if !ClientToScreen(self.list, &mut origin).as_bool() { return Err(UNAVAILABLE); }
            let count = self.folder.ItemCount(SVGIO_ALLVIEW).map_err(|_| UNAVAILABLE)?;
            let mut snapshot = Snapshot { icons: Vec::new(), children: Vec::new(), origin, spacing, flags, sort: self.sort_columns()? };
            let mut ids = HashSet::new();
            for index in 0..count {
                let child = Pidl::new(self.folder.Item(index).map_err(|_| CHANGED)?)?;
                let absolute = Pidl::new(ILCombine(Some(self.root.0), Some(child.0)))?;
                let id = name(&absolute, SIGDN_DESKTOPABSOLUTEPARSING).unwrap_or_else(|| {
                    let bytes = std::slice::from_raw_parts(child.0.cast::<u8>(), ILGetSize(Some(child.0)) as usize);
                    format!("pidl:{bytes:x?}")
                });
                if !ids.insert(id.clone()) { return Err(CHANGED); }
                let position = self.folder.GetItemPosition(child.0).map_err(|_| CHANGED)?;
                let (label, kind) = if classify {
                    (name(&absolute, SIGDN_NORMALDISPLAY).unwrap_or_else(|| id.clone()), icon_kind(&absolute)?)
                } else {
                    (String::new(), Kind::System)
                };
                snapshot.icons.push(Icon { id, name: label, kind, position });
                snapshot.children.push(child);
            }
            // Explorer can return GetSpacing in the desktop window's DPI but
            // GetItemPosition in the session's coordinate system (e.g. RDP).
            if flags & FWF_SNAPTOGRID.0 as u32 != 0 {
                use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
                let (view, session) = (GetDpiForWindow(self.list), GetDpiForSystem());
                if view != session && view != 0 && session != 0 {
                    snapshot.spacing = grid_spacing(spacing, view, session, &snapshot.icons);
                }
            }
            Ok(snapshot)
        }
    }

    fn write(&self, snapshot: &Snapshot, desired: &Positions) -> LayoutResult<()> {
        let mut children: Vec<*const ITEMIDLIST> = Vec::new();
        let mut positions = Vec::new();
        for (icon, child) in snapshot.icons.iter().zip(&snapshot.children) {
            if let Some(&target) = desired.get(&icon.id).filter(|&&target| target != icon.position) {
                children.push(child.0);
                positions.push(target);
            }
        }
        if !children.is_empty() {
            unsafe { self.folder.SelectAndPositionItems(children.len() as u32, children.as_ptr(), Some(positions.as_ptr()), SVSI_POSITIONITEM.0 as u32) }
                .map_err(|_| "Explorer 未能应用图标位置")?;
        }
        Ok(())
    }

    fn sort_columns(&self) -> LayoutResult<Vec<SORTCOLUMN>> {
        unsafe {
            let count = self.folder.GetSortColumnCount().map_err(|_| UNAVAILABLE)?;
            if !(0..=64).contains(&count) { return Err(UNAVAILABLE); }
            let mut columns = vec![SORTCOLUMN::default(); count as usize];
            if count > 0 { self.folder.GetSortColumns(&mut columns).map_err(|_| CHANGED)?; }
            Ok(columns)
        }
    }

    fn set_sort(&self, columns: &[SORTCOLUMN]) -> LayoutResult<()> {
        // Auto-arrange can be off while Explorer still re-sorts on refresh.
        // An empty sort list leaves the desktop in manual order.
        unsafe { self.folder.SetSortColumns(columns) }.map_err(|_| "Explorer 未能切换桌面排序")?;
        if self.sort_columns()? != columns { return Err(CHANGED); }
        Ok(())
    }

    fn save(&self) -> LayoutResult<()> {
        // SelectAndPositionItems updates the active view. Ask Explorer to
        // commit the verified coordinates before a refresh reloads the view.
        unsafe { self.view.SaveViewState() }.map_err(|_| SAVE_FAILED)
    }
}

fn name(pidl: &Pidl, format: SIGDN) -> Option<String> {
    unsafe {
        let text = SHGetNameFromIDList(pidl.0, format).ok()?;
        let value = if text.is_null() { None } else { text.to_string().ok().filter(|name| !name.is_empty()) };
        CoTaskMemFree(Some(text.0.cast()));
        value
    }
}

fn icon_kind(pidl: &Pidl) -> LayoutResult<Kind> {
    let Some(path) = name(pidl, SIGDN_FILESYSPATH) else { return Ok(Kind::System) };
    let path = Path::new(&path);
    let attrs = std::fs::symlink_metadata(path).map_err(|_| CHANGED)?.file_attributes();
    if attrs & FILE_ATTRIBUTE_DIRECTORY.0 != 0 { return Ok(Kind::Folder); }
    let extension = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    Ok(match extension.as_str() {
        "lnk" | "url" | "website" | "appref-ms" => Kind::Shortcut,
        _ => Kind::File(extension),
    })
}

fn run(display: &Display, mut undo: Option<Undo>) -> LayoutResult<Finished> {
    let desktop = Desktop::open()?;
    let initial = desktop.read(undo.is_none())?;
    if initial.flags & FWF_AUTOARRANGE.0 as u32 != 0 { return Err(AUTO_ARRANGE); }
    let before = initial.positions();
    let desired = match &mut undo {
        Some(saved) => {
            if !saved.align_to(display, &initial) { return Err(CHANGED); }
            saved.target(display, &initial, &before)?
        }
        None => plan(display, &initial)?,
    };
    let changed = before.iter().filter(|(id, position)| desired.get(*id) != Some(*position)).count();
    if undo.is_none() && !initial.icons.iter().any(|icon| contains(display.bounds, initial.screen(icon.position))) {
        return Ok(Finished::Unchanged);
    }
    let target_sort = undo.as_ref().map_or(&[][..], |saved| saved.sort_before.as_slice());
    commit_positions(&desktop, &initial, &before, &desired, target_sort, || display.unchanged())?;
    if let Some(mut saved) = undo {
        std::mem::swap(&mut saved.before, &mut saved.after);
        saved.view = desktop.view_id();
        return Ok(Finished::Restored(saved));
    }
    let layout = Undo {
        display: display.clone(), view: desktop.view_id(), sort_before: initial.sort, before, after: desired,
        origin: initial.origin, spacing: initial.spacing,
    };
    if changed == 0 && layout.sort_before.is_empty() {
        Ok(Finished::Confirmed(layout))
    } else {
        Ok(Finished::Arranged(changed, layout))
    }
}

fn commit_positions(
    desktop: &Desktop, initial: &Snapshot, before: &Positions, desired: &Positions,
    target_sort: &[SORTCOLUMN], unchanged: impl Fn() -> bool,
) -> LayoutResult<()> {
    let checked = desktop.read(false)?;
    if !unchanged() || !same_view(initial, &checked) || !checked.matches_positions(before) { return Err(CHANGED); }
    let sort_changed = initial.sort != target_sort;
    if before == desired && !sort_changed { return desktop.save(); }

    // Sorting can re-enumerate the view. Reacquire its child PIDLs and
    // positions, including any displaced icons outside the selected display.
    let apply = |start: &Snapshot, target: &Positions, sort: &[SORTCOLUMN]| {
        let refreshed;
        let snapshot = if start.sort != sort {
            desktop.set_sort(sort)?;
            refreshed = desktop.read(false)?;
            &refreshed
        } else {
            start
        };
        if !unchanged() || !same_geometry(initial, snapshot) || snapshot.sort != sort
            || !snapshot.positions().keys().eq(target.keys()) { return Err(CHANGED); }
        desktop.write(snapshot, target)?;
        if verified(desktop, snapshot, target) && unchanged() { Ok(()) } else { Err(CHANGED) }
    };
    let placed = apply(&checked, desired, target_sort).is_ok();
    if placed && desktop.save().is_ok() { return Ok(()); }

    let restored = unchanged() && desktop.read(false).is_ok_and(|after| {
        same_geometry(initial, &after) && (after.sort == target_sort || after.sort == initial.sort)
            && apply(&after, before, &initial.sort).is_ok()
    });
    // If Explorer failed while saving, it may already have written part of the
    // view state. Re-save the original coordinates after rolling them back.
    let saved_original = restored && desktop.save().is_ok();
    Err(match (placed, restored, saved_original) {
        (_, false, _) => "图标整理未完成，原位恢复未能确认",
        (_, true, false) => "已恢复当前图标位置，Explorer 未能保存",
        (true, true, true) => "Explorer 未能保存新布局，已恢复原位",
        (false, true, true) => "图标未按预期落位，已恢复原位",
    })
}

fn same_view(a: &Snapshot, b: &Snapshot) -> bool {
    same_geometry(a, b) && a.sort == b.sort
}

fn same_geometry(a: &Snapshot, b: &Snapshot) -> bool {
    a.origin == b.origin && a.spacing == b.spacing && a.flags == b.flags
}

fn verified(desktop: &Desktop, original: &Snapshot, desired: &Positions) -> bool {
    // Immediately after SelectAndPositionItems the view can still report
    // the requested points, before its asynchronous grid snap takes effect.
    let mut matched = false;
    for wait in [0, 240, 120] {
        if wait != 0 { std::thread::sleep(Duration::from_millis(wait)); }
        let correct = desktop.read(false).is_ok_and(|after| same_view(original, &after) && after.matches_positions(desired));
        if matched && correct { return true; }
        matched = correct;
    }
    false
}

fn contains(r: RECT, p: POINT) -> bool {
    r.left <= p.x && p.x < r.right && r.top <= p.y && p.y < r.bottom
}

fn compare_names(a: &Icon, b: &Icon) -> Ordering {
    let a_name: Vec<u16> = a.name.encode_utf16().chain(Some(0)).collect();
    let b_name: Vec<u16> = b.name.encode_utf16().chain(Some(0)).collect();
    unsafe { StrCmpLogicalW(PCWSTR(a_name.as_ptr()), PCWSTR(b_name.as_ptr())) }.cmp(&0).then_with(|| a.id.cmp(&b.id))
}

// Only change units when the icons themselves corroborate the DPI ratio.
fn grid_spacing(raw: POINT, view: u32, session: u32, icons: &[Icon]) -> POINT {
    let scaled = |v: i32| ((v as f64 * session as f64 / view as f64).round() as i32).max(1);
    let candidate = POINT { x: scaled(raw.x), y: scaled(raw.y) };
    let support = |gap: POINT| {
        let mut counts = BTreeMap::new();
        for icon in icons {
            let p = icon.position;
            let phase = (p.x.rem_euclid(gap.x), p.y.rem_euclid(gap.y));
            *counts.entry(phase).or_insert(0usize) += 1;
        }
        counts.into_values().max().unwrap_or(0)
    };
    let matched = support(candidate);
    if matched > icons.len() / 2 && matched > support(raw) { candidate } else { raw }
}

fn axis_start(edge: i32, gap: i32, values: impl Iterator<Item = i32>) -> i32 {
    let mut counts = BTreeMap::new();
    for value in values { *counts.entry(value.rem_euclid(gap)).or_insert(0usize) += 1; }
    let phase = counts.into_iter().max_by_key(|&(phase, count)| (count, -phase)).map_or(edge, |(phase, _)| phase);
    edge + (phase - edge).rem_euclid(gap)
}

fn plan(display: &Display, snapshot: &Snapshot) -> LayoutResult<Positions> {
    let mut result = snapshot.positions();
    let mut current = Vec::new();
    let mut outside = Vec::new();
    for icon in &snapshot.icons {
        let screen = snapshot.screen(icon.position);
        if contains(display.bounds, screen) { current.push(icon); } else { outside.push(screen); }
    }
    if current.is_empty() { return Ok(result); }
    current.sort_by(|a, b| compare_names(a, b));
    let mut left = Vec::new();
    let mut folders = Vec::new();
    let mut files: BTreeMap<&str, Vec<&Icon>> = BTreeMap::new();
    left.extend(current.iter().copied().filter(|icon| icon.kind == Kind::System));
    left.extend(current.iter().copied().filter(|icon| icon.kind == Kind::Shortcut));
    for icon in &current {
        match &icon.kind {
            Kind::Folder => folders.push(*icon),
            Kind::File(extension) => files.entry(extension).or_default().push(icon),
            _ => {}
        }
    }
    let mut files: Vec<_> = files.into_iter().collect();
    files.sort_by(|(a, left), (b, right)| right.len().cmp(&left.len()).then_with(|| a.cmp(b)));

    let work = display.work;
    let gap = snapshot.spacing;
    let snap = snapshot.flags & FWF_SNAPTOGRID.0 as u32 != 0;
    let x0 = if snap { axis_start(work.left, gap.x, current.iter().map(|icon| snapshot.screen(icon.position).x)) } else { work.left };
    let y0 = if snap { axis_start(work.top, gap.y, current.iter().map(|icon| snapshot.screen(icon.position).y)) } else { work.top };
    let mut columns: Vec<Vec<POINT>> = (x0..=work.right - gap.x).step_by(gap.x as usize).filter_map(|x| {
        let usable: Vec<_> = (y0..=work.bottom - gap.y).step_by(gap.y as usize)
            .filter(|&y| outside.iter().all(|p| (p.x - x).abs() >= gap.x || (p.y - y).abs() >= gap.y))
            .map(|y| POINT { x, y }).collect();
        (!usable.is_empty()).then_some(usable)
    }).collect();

    // Reserve entire columns occupied by folders. The file groups first try
    // separate columns, then share partial columns if that is necessary.
    let mut queue = folders.into_iter();
    while queue.len() != 0 {
        let column = columns.pop().ok_or("当前屏幕空间不足")?;
        for (slot, icon) in column.into_iter().zip(queue.by_ref()) {
            result.insert(icon.id.clone(), snapshot.local(slot));
        }
    }
    let needed = left.len() + files.iter().map(|(_, group)| group.len()).sum::<usize>();
    if needed > columns.iter().map(Vec::len).sum() { return Err("当前屏幕空间不足"); }
    let mut queue = left.into_iter();
    for column in &mut columns {
        let take = queue.len().min(column.len());
        for (icon, slot) in queue.by_ref().take(take).zip(column.drain(..take)) {
            result.insert(icon.id.clone(), snapshot.local(slot));
        }
        if queue.len() == 0 { break; }
    }

    let columns: Vec<_> = columns.into_iter().rev().filter(|col| !col.is_empty()).collect();
    let separate = separate_groups(&files, &columns);
    if let Some(placements) = separate {
        for (icon, slot) in placements { result.insert(icon.id.clone(), snapshot.local(slot)); }
    } else {
        let slots = columns.into_iter().flatten();
        let icons = files.into_iter().flat_map(|(_, icons)| icons);
        for (icon, slot) in icons.zip(slots) { result.insert(icon.id.clone(), snapshot.local(slot)); }
    }
    Ok(result)
}

fn separate_groups<'a>(files: &[(&str, Vec<&'a Icon>)], columns: &[Vec<POINT>]) -> Option<Vec<(&'a Icon, POINT)>> {
    let mut next = columns.iter();
    let mut result = Vec::new();
    for (_, group) in files {
        let mut icons = group.iter().copied();
        while icons.len() != 0 {
            let column = next.next()?;
            result.extend(column.iter().copied().zip(icons.by_ref()).map(|(slot, icon)| (icon, slot)));
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_selected_sort_supersedes_manual_layout() {
        let (display, mut current) = fixture(500, 2, vec![
            sample("B", Kind::Shortcut, point(0, 0)),
            sample("A", Kind::Shortcut, point(0, 100)),
        ]);
        let before = current.positions();
        let after = plan(&display, &current).unwrap();
        assert_ne!(before, after);
        let saved = Undo {
            display: display.clone(), view: 1, sort_before: vec![SORTCOLUMN::default()],
            before: before.clone(), after: after.clone(), origin: current.origin, spacing: current.spacing,
        };
        let mut desired = before.clone();
        assert!(saved.repair(&current, &mut desired));
        assert_eq!(desired, after);
        assert_eq!(saved.target(&display, &current, &after).unwrap(), before);

        current.sort.push(SORTCOLUMN::default());
        let mut desired = before.clone();
        assert!(!saved.repair(&current, &mut desired));
        assert_eq!(desired, before);
        assert!(saved.target(&display, &current, &after).is_err());
    }

    #[test]
    fn grid_spacing_follows_the_positions_when_view_dpi_differs() {
        for (reported, logical, top) in [(125, 100, 2), (122, 98, 32)] {
            let icons: Vec<_> = (0..10).map(|i| {
                sample("icon", Kind::System, point(14 + 76 * (i % 2), top + i * logical))
            }).collect();
            assert_eq!(grid_spacing(point(95, reported), 120, 96, &icons), point(76, logical));
            assert_eq!(grid_spacing(point(76, logical), 120, 96, &icons), point(76, logical));
            assert_eq!(grid_spacing(point(95, reported), 120, 96, &icons[..1]), point(95, reported));
        }
    }

    #[test]
    fn exit_projects_the_confirmed_layout_onto_the_larger_work_area() {
        let (mut display, mut snapshot) = fixture(400, 4, vec![
            sample("link", Kind::Shortcut, point(0, 32)),
            sample("folder", Kind::Folder, point(300, 130)),
            sample("other", Kind::System, point(470, 100)),
        ]);
        display.work.top = 30;
        snapshot.spacing = point(100, 98);
        snapshot.flags = FWF_SNAPTOGRID.0 as u32;
        let layout = Undo {
            display: display.clone(), view: 1, sort_before: vec![], before: Positions::new(),
            after: snapshot.positions(), origin: snapshot.origin, spacing: snapshot.spacing,
        };
        assert!(layout.matches_before_exit(&snapshot));
        snapshot.icons[0].position.x = 100;
        assert!(!layout.matches_before_exit(&snapshot));
        snapshot.icons[0].position.x = 0;
        snapshot.flags |= FWF_AUTOARRANGE.0 as u32;
        assert!(!layout.matches_before_exit(&snapshot));
        snapshot.flags = FWF_SNAPTOGRID.0 as u32;
        let pending = ExitLayout { layout, flags: snapshot.flags };
        assert!(pending.target(&display, &snapshot).is_err());
        display.work.top = 0;
        snapshot.spacing.y = 100;
        snapshot.icons[0].position = point(0, 102);
        snapshot.icons[1].position = point(0, 2);
        let target = pending.target(&display, &snapshot).unwrap();
        assert_eq!(target["link"], point(0, 2));
        assert_eq!(target["folder"], point(300, 102));
        assert_eq!(target["other"], point(470, 100));
        snapshot.sort.push(SORTCOLUMN::default());
        assert!(pending.target(&display, &snapshot).is_err());
        snapshot.sort.clear();
        snapshot.icons[2].position.x += 20;
        assert!(pending.target(&display, &snapshot).is_err());
        snapshot.icons.pop();
        assert!(pending.target(&display, &snapshot).is_err());
    }

    #[test]
    fn exit_preserves_free_positions_and_rejects_changed_geometry() {
        let (mut display, mut snapshot) = fixture(400, 4, vec![
            sample("link", Kind::Shortcut, point(7, 78)),
        ]);
        display.work.top = 30;
        let layout = Undo {
            display: display.clone(), view: 1, sort_before: vec![], before: Positions::new(),
            after: snapshot.positions(), origin: snapshot.origin, spacing: snapshot.spacing,
        };
        let pending = ExitLayout { layout, flags: snapshot.flags };
        display.work.top = 0;
        snapshot.icons[0].position = point(0, 0);
        assert_eq!(pending.target(&display, &snapshot).unwrap()["link"], point(7, 78));
        display.work.bottom -= 1;
        assert!(pending.target(&display, &snapshot).is_err());
        display.work.bottom += 1;
        snapshot.spacing.x += 1;
        assert!(pending.target(&display, &snapshot).is_err());
    }

    #[test]
    fn top_bar_switch_preserves_cells_for_refresh_and_undo() {
        let (mut display, mut snapshot) = fixture(1920, 11, vec![
            sample("shortcut", Kind::Shortcut, point(14, 2)),
            sample("folder", Kind::Folder, point(14, 902)),
            sample("other", Kind::System, point(2000, 102)),
        ]);
        display.work.bottom = 1032;
        snapshot.spacing = point(76, 100);
        snapshot.flags = FWF_SNAPTOGRID.0 as u32;
        let before = snapshot.positions();
        let after = plan(&display, &snapshot).unwrap();
        let mut layout = Undo {
            display: display.clone(), view: 1, sort_before: Vec::new(), before: before.clone(), after: after.clone(),
            origin: snapshot.origin, spacing: snapshot.spacing,
        };
        let mut bar = display.clone();
        bar.work.top = 30;
        snapshot.spacing.y = 98;
        snapshot.icons[0].position.y = 32;
        snapshot.icons[1].position.y = 914;
        assert!(layout.align_to(&bar, &snapshot));
        let mut reverted = snapshot.positions();
        assert_eq!(layout.before, reverted);
        assert!(layout.repair(&snapshot, &mut reverted));
        assert_eq!(reverted, plan(&bar, &snapshot).unwrap());
        assert_eq!(reverted["other"], before["other"]);
        assert_eq!(layout.target(&bar, &snapshot, &reverted).unwrap(), snapshot.positions());
        let mut manual = reverted.clone();
        manual.insert("folder".into(), point(470, 130));
        assert!(!layout.repair(&snapshot, &mut manual));
        assert!(layout.target(&bar, &snapshot, &manual).is_err());
        snapshot.spacing.y = 100;
        snapshot.icons[0].position.y = 2;
        snapshot.icons[1].position.y = 902;
        assert!(layout.align_to(&display, &snapshot));
        assert_eq!(layout.before, before);
        assert_eq!(layout.after, after);
        bar.work.left += 1;
        assert!(!layout.align_to(&bar, &snapshot));
    }

    fn point(x: i32, y: i32) -> POINT { POINT { x, y } }

    fn sample(label: &str, kind: Kind, position: POINT) -> Icon {
        Icon { id: label.into(), name: label.into(), kind, position }
    }

    fn fixture(width: i32, rows: i32, icons: Vec<Icon>) -> (Display, Snapshot) {
        let bounds = RECT { left: -width, top: 0, right: 0, bottom: (rows + 1) * 100 };
        let work = RECT { bottom: rows * 100, ..bounds };
        let display = Display { device: [0; 32], bounds, work };
        let snapshot = Snapshot { icons, children: Vec::new(), origin: point(-width, 0), spacing: point(100, 100), flags: 0, sort: Vec::new() };
        (display, snapshot)
    }

    #[test]
    #[ignore = "requires an interactive Windows session and a dedicated NOCK_TEST_SHELL_FOLDER"]
    fn saved_shell_positions_survive_refresh_and_undo() {
        use windows::core::{w, HSTRING};
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        use windows::Win32::UI::WindowsAndMessaging::*;
        let folder = std::fs::canonicalize(std::env::var_os("NOCK_TEST_SHELL_FOLDER").unwrap()).unwrap();
        assert!(folder.read_dir().unwrap().next().is_none(), "use an empty folder reserved for the test");
        std::fs::write(folder.join("sample.txt"), "").unwrap();
        unsafe {
            OleInitialize(None).unwrap();
            let host = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP,
                -32000, -32000, 640, 480, None, None, None, None).unwrap();
            let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
            let bounds = RECT { left: 0, top: 0, right: 640, bottom: 480 };
            let settings = FOLDERSETTINGS { ViewMode: FVM_ICON.0 as u32, fFlags: FWF_DESKTOP.0 as u32 };
            let browser: IExplorerBrowser = CoCreateInstance(&ExplorerBrowser, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER).unwrap();
            browser.Initialize(host, &bounds, Some(&settings)).unwrap();
            browser.SetPropertyBag(w!("NockRefreshRegression")).unwrap();
            let mut root = std::ptr::null_mut();
            let path = folder.to_string_lossy();
            let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
            SHParseDisplayName(&HSTRING::from(path), None, &mut root, 0, None).unwrap();
            let root = Pidl::new(root).unwrap();
            browser.BrowseToIDList(root.0, SBSP_ABSOLUTE).unwrap();

            let mut msg = MSG::default();
            let saw_refresh = Cell::new(false);
            let pump = |msg: &mut MSG| {
                while PeekMessageW(msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_REFRESH && msg.hwnd == host { saw_refresh.set(true); }
                    DispatchMessageW(msg);
                }
            };
            let view = (0..80).find_map(|_| {
                pump(&mut msg);
                let view = browser.GetCurrentView::<IShellView>().ok();
                if view.is_none() { std::thread::sleep(Duration::from_millis(15)); }
                view
            }).expect("Explorer did not open the test folder");
            let desktop = Desktop::from_view(view, root).unwrap();
            let mask = (FWF_AUTOARRANGE.0 | FWF_SNAPTOGRID.0) as u32;
            desktop.folder.SetCurrentFolderFlags(mask, 0).unwrap();
            let original = (0..160).find_map(|_| {
                pump(&mut msg);
                let current = desktop.read(false).ok().filter(|view| view.icons.len() == 1);
                if current.is_none() { std::thread::sleep(Duration::from_millis(15)); }
                current
            }).unwrap_or_else(|| panic!(
                "Explorer did not enumerate the test icon: count={:?}, flags={:?}, mode={:?}, spacing={:?}, view={:?}",
                desktop.folder.ItemCount(SVGIO_ALLVIEW), desktop.folder.GetCurrentFolderFlags(),
                desktop.folder.GetCurrentViewMode(), {
                    let mut spacing = POINT::default();
                    desktop.folder.GetSpacing(&mut spacing).map(|_| spacing)
                },
                desktop.read(false).map(|snapshot| snapshot.icons.len()),
            ));
            let before = original.positions();
            let mut arranged = before.clone();
            *arranged.values_mut().next().unwrap() = point(300, 185);
            assert_ne!(before, arranged);
            let view = desktop.view_id();
            let watch = RefreshWatch::new(view, host).unwrap();
            let (display, _) = fixture(300, 2, Vec::new());
            for (old, target) in [(&before, &arranged), (&arranged, &before)] {
                let current = desktop.read(false).unwrap();
                commit_positions(&desktop, &current, &current.positions(), target, &[], || true).unwrap();
                assert!(desktop.sort_columns().unwrap().is_empty());
                pump(&mut msg);
                saw_refresh.set(false);
                desktop.view.Refresh().unwrap();
                for _ in 0..8 {
                    pump(&mut msg);
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert!(saw_refresh.get(), "Desktop view did not send any refresh notification");
                let refreshed = desktop.read(false).unwrap();
                let baseline = refreshed.positions();
                let mut repaired = baseline.clone();
                let layout = Undo {
                    display: display.clone(), view, sort_before: Vec::new(), before: old.clone(), after: target.clone(),
                    origin: original.origin, spacing: original.spacing,
                };
                if layout.repair(&refreshed, &mut repaired) {
                    commit_positions(&desktop, &refreshed, &baseline, &repaired, &refreshed.sort, || true).unwrap();
                }
                assert!(verified(&desktop, &refreshed, target), "The arranged positions did not survive refresh");
            }
            drop(watch);
            drop(desktop);
            browser.Destroy().unwrap();
            drop(browser);
            DestroyWindow(host).unwrap();
            OleUninitialize();
        }
    }

    #[test]
    fn aligns_groups_at_opposite_edges_and_leaves_the_other_monitor_alone() {
        let (display, snapshot) = fixture(600, 3, vec![
            sample("App10", Kind::Shortcut, point(322, 90)),
            sample("App2", Kind::Shortcut, point(12, 250)),
            sample("回收站", Kind::System, point(458, 45)),
            sample("资料", Kind::Folder, point(25, 50)),
            sample("a.pdf", Kind::File("pdf".into()), point(328, 45)),
            sample("b.pdf", Kind::File("pdf".into()), point(312, 65)),
            sample("图纸2.webp", Kind::File("webp".into()), point(480, 88)),
            sample("图纸10.webp", Kind::File("webp".into()), point(450, 71)),
            sample("图纸11.webp", Kind::File("webp".into()), point(375, 99)),
            sample("记事.txt", Kind::File("txt".into()), point(340, 66)),
            sample("另一屏", Kind::Folder, point(645, 25)),
        ]);
        let arranged = plan(&display, &snapshot).unwrap();
        assert_eq!(arranged["回收站"], point(0, 0));
        assert_eq!(arranged["App2"], point(0, 100));
        assert_eq!(arranged["App10"], point(0, 200));
        assert_eq!(arranged["资料"], point(500, 0));
        assert_eq!(arranged["图纸2.webp"], point(400, 0));
        assert_eq!(arranged["图纸10.webp"], point(400, 100));
        assert_eq!(arranged["a.pdf"], point(300, 0));
        assert_eq!(arranged["记事.txt"], point(200, 0));
        assert_eq!(arranged["另一屏"], point(645, 25));
        let cells: HashSet<_> = arranged.values().filter(|p| p.x < 600).map(|p| (p.x, p.y)).collect();
        assert_eq!(cells.len(), arranged.len() - 1);
        for (x, y) in cells {
            assert!(x + 100 <= 600 && y + 100 <= display.work.bottom);
        }
    }

    #[test]
    fn packs_types_if_needed_and_rejects_overflow() {
        let (mut display, snapshot) = fixture(300, 2, vec![
            sample("Folder", Kind::Folder, point(36, 68)),
            sample("a.dwg", Kind::File("dwg".into()), point(123, 42)),
            sample("b.pdf", Kind::File("pdf".into()), point(133, 54)),
            sample("c.txt", Kind::File("txt".into()), point(165, 75)),
        ]);
        let arranged = plan(&display, &snapshot).unwrap();
        assert_eq!(arranged["Folder"], point(200, 0));
        assert_eq!(arranged["a.dwg"], point(100, 0));
        assert_eq!(arranged["b.pdf"], point(100, 100));
        assert_eq!(arranged["c.txt"], point(0, 0));
        display.work.left = -200;
        assert_eq!(plan(&display, &snapshot), Err("当前屏幕空间不足"));
    }

    #[test]
    fn undo_uses_original_positions_and_respects_edits_since_arranging() {
        let (display, mut snapshot) = fixture(300, 2, vec![
            sample("Folder", Kind::Folder, point(25, 50)),
            sample("App2", Kind::Shortcut, point(75, 25)),
        ]);
        let original = snapshot.positions();
        let arranged = plan(&display, &snapshot).unwrap();
        for icon in &mut snapshot.icons { icon.position = arranged[&icon.id]; }
        let undo = Undo { display: display.clone(), view: 0, sort_before: Vec::new(), before: original.clone(), after: arranged, origin: snapshot.origin, spacing: snapshot.spacing };
        assert_eq!(undo.target(&display, &snapshot, &snapshot.positions()).unwrap(), original);
        snapshot.icons[0].position.y += 100;
        assert!(undo.target(&display, &snapshot, &snapshot.positions()).is_err());
    }

    #[test]
    fn refresh_replays_known_reversions_without_overwriting_other_changes() {
        let (display, snapshot) = fixture(400, 3, vec![
            sample("A", Kind::Shortcut, point(200, 0)),
            sample("B", Kind::Folder, point(0, 100)),
            sample("另一屏", Kind::System, point(450, 0)),
        ]);
        let before = snapshot.positions();
        let after = plan(&display, &snapshot).unwrap();
        let layout = Undo {
            display, view: 0, sort_before: Vec::new(), before: before.clone(), after: after.clone(),
            origin: snapshot.origin, spacing: snapshot.spacing,
        };
        let mut partial = before.clone();
        partial.insert("B".into(), after["B"]);
        partial.insert("另一屏".into(), point(475, 40));
        assert!(layout.repair(&snapshot, &mut partial));
        assert_eq!(partial["A"], after["A"]);
        assert_eq!(partial["另一屏"], point(475, 40));
        assert!(!layout.repair(&snapshot, &mut partial));

        let mut edited = before.clone();
        edited.insert("A".into(), point(220, 160));
        let mut blocked = before.clone();
        blocked.insert("新图标".into(), after["A"]);
        for mut current in [edited, blocked] {
            let unmodified = current.clone();
            assert!(!layout.repair(&snapshot, &mut current));
            assert_eq!(current, unmodified);
        }
    }

    #[test]
    #[ignore = "requires Explorer in an interactive Windows session; only reads the desktop"]
    fn reads_live_desktop_without_changing_icon_positions() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        {
            let desktop = Desktop::open().unwrap();
            let first = desktop.read(true).unwrap();
            let display = Display::read(crate::sys::pick_monitor(0)).unwrap();
            if let Ok(targets) = plan(&display, &first) {
                for icon in &first.icons {
                    if !contains(display.bounds, first.screen(icon.position)) {
                        assert_eq!(targets[&icon.id], icon.position);
                    }
                }
            }
            let second = desktop.read(false).unwrap();
            assert!(same_view(&first, &second));
            assert_eq!(first.positions(), second.positions());
            println!("Explorer returned {} items and a {}×{} grid", first.icons.len(), first.spacing.x, first.spacing.y);
        }
        unsafe { CoUninitialize(); }
    }
}
