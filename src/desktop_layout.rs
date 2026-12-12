//! Plan arrangements in screen coordinates and commit them through Explorer.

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
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, PostMessageW, WM_APP};

pub(crate) const WM_FINISHED: u32 = WM_APP + 18;
const UNAVAILABLE: &str = "无法读取 Windows 桌面视图";
const CHANGED: &str = "桌面或显示器已变化，请重试";
const AUTO_ARRANGE: &str = "请先关闭桌面「查看 → 自动排列图标」";
type LayoutResult<T> = Result<T, &'static str>;
type Positions = BTreeMap<String, POINT>;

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

    fn unchanged(&self) -> bool {
        let center = POINT {
            x: self.bounds.left + (self.bounds.right - self.bounds.left) / 2,
            y: self.bounds.top + (self.bounds.bottom - self.bounds.top) / 2,
        };
        Self::read(unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONULL) }).as_ref() == Some(self)
    }
}

#[derive(Clone)]
pub(crate) struct Undo {
    pub(crate) display: Display,
    before: Positions,
    after: Positions,
    origin: POINT,
    spacing: POINT,
}

impl Undo {
    fn target(&self, display: &Display, current: &Snapshot, positions: &Positions) -> LayoutResult<Positions> {
        if &self.display != display || self.origin != current.origin || self.spacing != current.spacing || &self.after != positions {
            return Err("桌面布局已变化，无法安全撤销");
        }
        Ok(self.before.clone())
    }
}

pub(crate) enum Finished {
    Arranged(usize, Undo),
    Unchanged,
    Restored(Display),
    Failed(&'static str),
}

pub(crate) fn start(hwnd: HWND, display: Display, undo: Option<Undo>) -> std::io::Result<Receiver<Finished>> {
    let hwnd = hwnd.0 as isize;
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new().name("desktop-layout".into()).spawn(move || {
        let finished = if unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok() {
            let result = run(&display, undo).unwrap_or_else(Finished::Failed);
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
}

impl Snapshot {
    fn positions(&self) -> Positions {
        self.icons.iter().map(|icon| (icon.id.clone(), icon.position)).collect()
    }

    fn screen(&self, local: POINT) -> POINT {
        POINT { x: local.x + self.origin.x, y: local.y + self.origin.y }
    }

    fn local(&self, screen: POINT) -> POINT {
        POINT { x: screen.x - self.origin.x, y: screen.y - self.origin.y }
    }
}

struct Desktop {
    folder: IFolderView2,
    root: Pidl,
    list: HWND,
}

impl Desktop {
    fn open() -> LayoutResult<Self> {
        unsafe {
            let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).map_err(|_| UNAVAILABLE)?;
            let dispatch = shell.FindWindowSW(&VARIANT::from(0i32), &VARIANT::default(), SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)
                .map_err(|_| UNAVAILABLE)?;
            let provider = dispatch.cast::<IServiceProvider>().map_err(|_| UNAVAILABLE)?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).map_err(|_| UNAVAILABLE)?;
            let view = browser.QueryActiveShellView().map_err(|_| UNAVAILABLE)?;
            let view_window = view.GetWindow().map_err(|_| UNAVAILABLE)?;
            let list = FindWindowExW(Some(view_window), None, windows::core::w!("SysListView32"), PCWSTR::null()).unwrap_or(view_window);
            let folder = view.cast::<IFolderView2>().map_err(|_| UNAVAILABLE)?;
            let root = Pidl::new(SHGetSpecialFolderLocation(None, CSIDL_DESKTOP as i32).map_err(|_| UNAVAILABLE)?)?;
            Ok(Self { folder, root, list })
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
            let mut snapshot = Snapshot { icons: Vec::new(), children: Vec::new(), origin, spacing, flags };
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

fn run(display: &Display, undo: Option<Undo>) -> LayoutResult<Finished> {
    let desktop = Desktop::open()?;
    let initial = desktop.read(undo.is_none())?;
    if initial.flags & FWF_AUTOARRANGE.0 as u32 != 0 { return Err(AUTO_ARRANGE); }
    let before = initial.positions();
    let desired = match &undo {
        Some(saved) => saved.target(display, &initial, &before)?,
        None => plan(display, &initial)?,
    };
    let changed = before.iter().filter(|(id, position)| desired.get(*id) != Some(*position)).count();
    if changed == 0 { return Ok(Finished::Unchanged); }
    let checked = desktop.read(false)?;
    if !display.unchanged() || !same_view(&initial, &checked) || checked.positions() != before { return Err(CHANGED); }
    let written = desktop.write(&checked, &desired).is_ok();
    if written && verified(&desktop, &initial, &desired) && display.unchanged() {
        return Ok(if undo.is_some() { Finished::Restored(display.clone()) } else {
            Finished::Arranged(changed, Undo { display: display.clone(), before, after: desired, origin: initial.origin, spacing: initial.spacing })
        });
    }
    let restored = display.unchanged() && desktop.read(false).is_ok_and(|after| {
        same_view(&initial, &after) && after.positions().keys().eq(before.keys())
            && desktop.write(&after, &before).is_ok()
            && verified(&desktop, &initial, &before)
    });
    Err(if restored { "图标未按预期落位，已恢复原位" } else { "图标整理未完成，原位恢复未能确认" })
}

fn same_view(a: &Snapshot, b: &Snapshot) -> bool {
    a.origin == b.origin && a.spacing == b.spacing && a.flags == b.flags
}

fn verified(desktop: &Desktop, original: &Snapshot, desired: &Positions) -> bool {
    for wait in [0, 45, 90] {
        if wait != 0 { std::thread::sleep(Duration::from_millis(wait)); }
        if desktop.read(false).is_ok_and(|after| same_view(original, &after) && after.positions() == *desired) {
            return true;
        }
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

    fn point(x: i32, y: i32) -> POINT { POINT { x, y } }

    fn sample(label: &str, kind: Kind, position: POINT) -> Icon {
        Icon { id: label.into(), name: label.into(), kind, position }
    }

    fn fixture(width: i32, rows: i32, icons: Vec<Icon>) -> (Display, Snapshot) {
        let bounds = RECT { left: -width, top: 0, right: 0, bottom: (rows + 1) * 100 };
        let work = RECT { bottom: rows * 100, ..bounds };
        let display = Display { device: [0; 32], bounds, work };
        let snapshot = Snapshot { icons, children: Vec::new(), origin: point(-width, 0), spacing: point(100, 100), flags: 0 };
        (display, snapshot)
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
        let undo = Undo { display: display.clone(), before: original.clone(), after: arranged, origin: snapshot.origin, spacing: snapshot.spacing };
        assert_eq!(undo.target(&display, &snapshot, &snapshot.positions()).unwrap(), original);
        snapshot.icons[0].position.y += 100;
        assert!(undo.target(&display, &snapshot, &snapshot.positions()).is_err());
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
