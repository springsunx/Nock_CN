//! OLE file drops for the app launcher and shelf. Shelf items can also be dragged out.

use std::cell::RefCell;
use std::io;
use std::path::Path;

use pinyin::ToPinyinMulti;
use crate::app::Page;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;

pub(crate) fn directory_entries(path: &Path) -> io::Result<Vec<String>> {
    let mut entries: Vec<_> = std::fs::read_dir(path)?
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            let is_file = !entry.file_type().is_ok_and(|kind| kind.is_dir());
            let name = entry.file_name().to_string_lossy().to_lowercase();
            (is_file, name, entry.path().to_string_lossy().into_owned())
        })
        .collect();
    entries.sort_unstable();
    Ok(entries.into_iter().map(|(_, _, path)| path).collect())
}

pub(crate) fn item_type(path: &Path) -> &'static str {
    if path.is_dir() {
        return "文件夹";
    }
    let extension = path.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "doc" | "docx" | "odt" | "pdf" | "rtf" => "文档",
        "xls" | "xlsx" | "ods" | "csv" => "表格",
        "txt" | "md" | "log" | "json" | "toml" | "ini" => "文本",
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" => "图片",
        "zip" | "7z" | "rar" | "tar" | "gz" => "压缩包",
        "mp3" | "flac" | "wav" | "m4a" | "ogg" => "音频",
        "mp4" | "mkv" | "avi" | "mov" | "webm" => "视频",
        "exe" | "msi" => "应用",
        "lnk" | "url" => "快捷方式",
        _ => "文件",
    }
}

fn pinyin_key(text: &str) -> String {
    text.chars().filter_map(|ch| Some(match ch {
        'ā' | 'á' | 'ǎ' | 'à' => 'a',
        'ē' | 'é' | 'ě' | 'è' => 'e',
        'ī' | 'í' | 'ǐ' | 'ì' => 'i',
        'ō' | 'ó' | 'ǒ' | 'ò' => 'o',
        'ū' | 'ú' | 'ǔ' | 'ù' | 'ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' | 'v' => 'u',
        ' ' | '\'' | '’' | '-' => return None,
        ch => ch,
    })).collect()
}

fn matches_pinyin(filename: &str, query: &str, initials: bool) -> bool {
    // Each offset is a partial match ending at the previous character. This
    // allows common polyphonic readings without expanding every combination.
    let mut offsets = vec![false; query.len()];
    let mut next = offsets.clone();
    for ch in filename.chars() {
        let mut literal = [0; 4];
        let parts: Vec<_> = if let Some(readings) = ch.to_pinyin_multi() {
            readings.into_iter().map(|reading| {
                if initials { reading.first_letter() } else { reading.plain() }
            }).collect()
        } else {
            vec![ch.encode_utf8(&mut literal)]
        };
        offsets[0] = true;
        next.fill(false);
        let mut separator = false;
        for part in parts {
            let part = pinyin_key(part);
            if part.is_empty() {
                separator = true;
                continue;
            }
            for (offset, _) in offsets.iter().enumerate().filter(|(_, matched)| **matched) {
                let remainder = &query[offset..];
                if part.starts_with(remainder) {
                    return true;
                }
                if remainder.starts_with(&part) {
                    next[offset + part.len()] = true;
                }
            }
        }
        if !separator {
            std::mem::swap(&mut offsets, &mut next);
        }
    }
    false
}

pub(crate) fn matching_indices(paths: &[String], filter: &str) -> Vec<usize> {
    let matches = name_matcher(filter);
    paths.iter().enumerate().filter_map(|(i, path)| {
        let name = Path::new(path).file_name().and_then(|name| name.to_str()).unwrap_or(path);
        matches(name).then_some(i)
    }).collect()
}

pub(crate) fn name_matcher(filter: &str) -> impl Fn(&str) -> bool {
    let query = filter.trim().to_lowercase();
    let spelling = pinyin_key(&query);
    let use_pinyin = !spelling.is_empty()
        && spelling.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.');
    move |name| {
        let name = name.to_lowercase();
        name.contains(&query) || use_pinyin && !name.is_ascii() &&
            (matches_pinyin(&name, &spelling, false) || matches_pinyin(&name, &spelling, true))
    }
}

#[test]
fn shelf_search_handles_pinyin_and_polyphonic_names() {
    let paths = ["项目资料", "E:\\文件\\重庆计划.xlsx", "E:\\文件\\绿色方案.pdf"]
        .map(str::to_owned);
    for query in ["项目", "xiang mu zi liao", "XMZL", "zǐ liào", "ziliao"] {
        assert_eq!(matching_indices(&paths, query), vec![0], "{query}");
    }
    for query in ["chongqing", "cqjh", "chongqingjihua.xlsx"] {
        assert_eq!(matching_indices(&paths, query), vec![1], "{query}");
    }
    assert_eq!(matching_indices(&paths, "lvse"), vec![2]);
    assert!(matching_indices(&paths, "项目nope").is_empty());
}

fn hdrop_format() -> FORMATETC {
    memory_format(CF_HDROP.0)
}

fn memory_format(cf_format: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: cf_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

/// Full paths of the files inside a drop.
fn paths_of(data: &IDataObject) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let Ok(mut med) = data.GetData(&hdrop_format()) else { return out };
        let hdrop = HDROP(med.u.hGlobal.0);
        let n = DragQueryFileW(hdrop, u32::MAX, None);
        for i in 0..n {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(String::from_utf16_lossy(&buf[..len]));
        }
        ReleaseStgMedium(&mut med);
    }
    out
}

#[implement(IDropTarget)]
struct Target {
    drag: RefCell<Option<FileDrag>>,
}

struct FileDrag {
    paths: Vec<String>,
    has_apps: bool,
    all_apps: bool,
    last_point: Option<(i32, i32)>,
    target: Option<Page>,
}

impl FileDrag {
    fn new(paths: Vec<String>) -> Option<Self> {
        if paths.is_empty() {
            return None;
        }
        let app_count = paths.iter().filter(|p| is_app_path(p)).count();
        Some(Self {
            has_apps: app_count > 0,
            all_apps: app_count == paths.len(),
            paths,
            last_point: None,
            target: None,
        })
    }
}

pub(crate) fn is_app_path(path: &str) -> bool {
    std::path::Path::new(path).extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("lnk"))
}

impl Target_Impl {
    fn update_hover(&self, pt: &POINTL) -> Option<Page> {
        let coords = (pt.x, pt.y);
        let mut drag = self.drag.borrow_mut();
        let file_drag = drag.as_mut()?;
        // Expansion can move a tab under a stationary pointer. Keep its first destination
        // until the pointer actually moves so releasing there still drops in the shown page.
        if file_drag.last_point == Some(coords) {
            return file_drag.target;
        }
        let app = crate::app()?;
        let target = app.file_drop_target(*pt, file_drag.has_apps, file_drag.all_apps);
        file_drag.last_point = Some(coords);
        file_drag.target = target;
        drop(drag);
        app.on_file_drag_hover(target);
        target
    }
}

#[allow(non_snake_case)]
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, pdataobj: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        // our own drag-out passing over the notch is not a new drop
        let ours = crate::app().is_some_and(|a| a.shelf_dragging());
        let drag = if ours { None } else {
            pdataobj.as_ref().and_then(|data| FileDrag::new(paths_of(data)))
        };
        *self.drag.borrow_mut() = drag;
        self.DragOver(_keys, pt, effect)
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let target = self.update_hover(pt);
        let allowed = matches!(target, Some(Page::Apps | Page::Shelf));
        unsafe { *effect &= if allowed { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if self.drag.borrow_mut().take().is_some() {
            if let Some(a) = crate::app() {
                a.on_file_drag_leave();
            }
        }
        Ok(())
    }

    fn Drop(&self, _pdataobj: Ref<'_, IDataObject>, _keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let target = self.update_hover(pt);
        let drag = self.drag.borrow_mut().take();
        let copy_allowed = unsafe { (*effect & DROPEFFECT_COPY) == DROPEFFECT_COPY };
        let mut added = false;
        if let Some(a) = crate::app() {
            if let (true, Some(target), Some(drag)) = (copy_allowed, target, drag) {
                added = a.on_file_drop(target, drag.paths);
            } else {
                a.on_file_drag_leave();
            }
        }
        unsafe { *effect = if added { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        Ok(())
    }
}

/// Let the notch window receive dropped files. Needs OleInitialize on this thread.
pub fn register(hwnd: HWND) {
    let target: IDropTarget = Target { drag: RefCell::new(None) }.into();
    unsafe {
        let _ = RegisterDragDrop(hwnd, &target);
    }
}

/// A Windows file data object, including selections across different folders.
fn file_data(paths: &[String]) -> Result<IDataObject> {
    let mut names: Vec<u16> = paths.iter()
        .flat_map(|p| p.encode_utf16().chain(std::iter::once(0)))
        .collect();
    names.push(0); // CF_HDROP requires a second terminator after the final path.
    let header_size = std::mem::size_of::<DROPFILES>();
    let data: IDataObject = unsafe { SHCreateDataObject(None, None, None::<&IDataObject>)? };
    set_file_data(&data, hdrop_format(), header_size + names.len() * 2, |buffer| unsafe {
        buffer.cast::<DROPFILES>().write_unaligned(DROPFILES {
            pFiles: header_size as u32,
            fWide: true.into(),
            ..Default::default()
        });
        std::ptr::copy_nonoverlapping(names.as_ptr(), buffer.add(header_size).cast(), names.len());
    })?;
    Ok(data)
}

fn set_file_data(data: &IDataObject, format: FORMATETC, size: usize, write: impl FnOnce(*mut u8)) -> Result<()> {
    unsafe {
        let mem = GlobalAlloc(GMEM_MOVEABLE, size)?;
        let buffer = GlobalLock(mem);
        if buffer.is_null() {
            let err = Error::from_thread();
            let _ = GlobalFree(Some(mem));
            return Err(err);
        }
        write(buffer.cast());
        let _ = GlobalUnlock(mem);
        let mut medium = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: mem },
            ..Default::default()
        };
        if let Err(err) = data.SetData(&format, &medium, true) {
            ReleaseStgMedium(&mut medium);
            return Err(err);
        }
        Ok(())
    }
}

pub fn copy_files(paths: &[String]) -> bool {
    if paths.is_empty() {
        return false;
    }
    unsafe {
        file_data(paths).and_then(|data| {
            let copy = RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT);
            if copy == 0 { return Err(Error::from_thread()); }
            set_file_data(&data, memory_format(copy as u16), std::mem::size_of::<u32>(), |buffer| {
                buffer.cast::<u32>().write(DROPEFFECT_COPY.0);
            })?;
            OleSetClipboard(&data)?;
            // Commit the file list so it is still pasteable after Nock exits.
            let _ = OleFlushClipboard();
            Ok(())
        }).is_ok()
    }
}

pub fn clipboard_files() -> Vec<String> {
    unsafe { OleGetClipboard().map(|data| paths_of(&data)).unwrap_or_default() }
}

pub fn pick_one(hwnd: HWND, icon: bool) -> Option<String> {
    unsafe {
        let dialog:IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if icon {
            use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
            dialog.SetTitle(w!("选择图标文件或图标库")).ok()?;
            dialog.SetFileTypes(&[
                COMDLG_FILTERSPEC { pszName: w!("图标文件"), pszSpec: w!("*.ico;*.png;*.exe;*.icl") },
                COMDLG_FILTERSPEC { pszName: w!("图标库 (*.icl)"), pszSpec: w!("*.icl") },
            ]).ok()?;
        }
        dialog.SetOptions(dialog.GetOptions().ok()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR).ok()?;
        dialog.Show(Some(hwnd)).ok()?;
        let path=dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let name=path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        name
    }
}

pub fn pick_files(hwnd: HWND) -> Vec<String> {
    fn pick(hwnd: HWND) -> Result<Vec<String>> {
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM
                | FOS_FILEMUSTEXIST | FOS_NOCHANGEDIR)?;
            dialog.SetTitle(w!("添加暂存文件"))?;
            dialog.SetOkButtonLabel(w!("添加"))?;
            dialog.Show(Some(hwnd))?;
            let items = dialog.GetResults()?;
            let mut paths = Vec::new();
            for index in 0..items.GetCount()? {
                if let Ok(path) = items.GetItemAt(index).and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH)) {
                    let name = path.to_string();
                    CoTaskMemFree(Some(path.0.cast()));
                    if let Ok(name) = name {
                        paths.push(name);
                    }
                }
            }
            Ok(paths)
        }
    }
    pick(hwnd).unwrap_or_default()
}

/// Drag selected shelf files into another program. Blocks until drop or cancel.
pub fn drag_out(hwnd: HWND, paths: &[String]) {
    unsafe {
        let Ok(data) = file_data(paths) else { return };
        let _ = SHDoDragDrop(Some(hwnd), &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Act, App};
    use crate::store;
    use std::{fs, path::Path, sync::atomic::Ordering};

    fn shell_data(path: &Path) -> IDataObject {
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None::<&IBindCtx>).unwrap();
            item.BindToHandler(None::<&IBindCtx>, &BHID_DataObject).unwrap()
        }
    }

    fn drop_file(target: &IDropTarget, path: &Path) -> DROPEFFECT {
        let data = shell_data(path);
        let keys = MODIFIERKEYS_FLAGS(0);
        let point = POINTL::default();
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        unsafe {
            target.DragEnter(&data, keys, point, &mut effect).unwrap();
            assert_eq!(effect, DROPEFFECT_COPY);
            target.Drop(&data, keys, point, &mut effect).unwrap();
        }
        effect
    }

    #[test]
    fn shell_file_data_supports_multiple_folders_and_unicode() {
        unsafe { OleInitialize(None).unwrap() };
        let files = vec![r"C:\用户\资料\一.txt".into(), r"D:\其他文件夹\二.txt".into()];
        let data = file_data(&files).unwrap();
        assert_eq!(paths_of(&data), files);
        drop(data);
        unsafe { OleUninitialize() };
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn pin_apps_through_native_drop_and_save_panel_preferences() {
        let root = std::path::PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
        assert_eq!(Some(root.as_os_str()), std::env::var_os("APPDATA").as_deref());
        unsafe { OleInitialize(None).unwrap() };
        let a = Box::into_raw(Box::new(App::new(HWND::default(), 1.0).unwrap()));
        assert!(crate::APP.swap(a, Ordering::Relaxed).is_null());
        let target: IDropTarget = Target { drag: RefCell::new(None) }.into();
        let exe = root.join("拖入的工具.EXE");
        fs::write(&exe, b"drop test").unwrap();
        let shortcut = root.join("快捷方式.lnk");
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(exe.as_os_str())).unwrap();
            link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(shortcut.as_os_str()), true).unwrap();
        }
        let note = root.join("暂存.txt");
        fs::write(&note, "普通文件").unwrap();

        {
            let app = crate::app().unwrap();
            app.cfg.auto_hide = false;
            app.cfg.hidden_tabs = 0;
            app.pop = crate::pop::Pop::new(HWND::default(), app.scale);
            app.render();
            let switch = app.hits.iter().find(|h| h.act == Act::AutoHide).unwrap().r;
            assert!(switch.w < 32.0);
            app.show_panel_tip("自动隐藏", 100, 34);
            assert!(app.pop.as_ref().unwrap().panel_tip);
            app.on_mouse_leave();
            assert!(!app.pop.as_ref().unwrap().panel_tip);
            app.on_lbutton_down(switch.cx().round() as i32, switch.cy().round() as i32);
            assert!(store::load_config().auto_hide);
            assert!(!app.expanded);
            app.on_lbutton_down(switch.cx().round() as i32, switch.cy().round() as i32);
            assert!(!store::load_config().auto_hide);
            app.toggle_tab(Page::Media);
            assert!(!Page::Media.visible(store::load_config().hidden_tabs));
            assert_eq!(app.page, Page::Controls);
            assert!(!crate::ui::tab_rects(&app.cfg).iter().any(|(p, _)| *p == Page::Media));
        }

        assert_eq!(drop_file(&target, &exe), DROPEFFECT_COPY);
        assert_eq!(crate::app().unwrap().page, Page::Apps);
        assert_eq!(drop_file(&target, &shortcut), DROPEFFECT_COPY);
        assert_eq!(drop_file(&target, &shortcut), DROPEFFECT_NONE);
        let apps = store::load_apps();
        assert!(apps.iter().any(|a| a.target == exe.to_string_lossy()));
        assert_eq!(apps.iter().filter(|a| a.target == shortcut.to_string_lossy()).count(), 1);

        crate::app().unwrap().set_expanded(false);
        assert_eq!(drop_file(&target, &note), DROPEFFECT_COPY);
        assert_eq!(crate::app().unwrap().page, Page::Shelf);
        assert!(store::load_shelf().iter().any(|p| p == &note.to_string_lossy()));
        crate::APP.store(std::ptr::null_mut(), Ordering::Relaxed);
        unsafe { drop(Box::from_raw(a)); }
    }
}
