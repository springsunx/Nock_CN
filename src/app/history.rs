//! Windows clipboard history. A file selection is one entry, including after pinning.
use super::*;
use crate::store::is_clip_link;
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_HDROP};
use windows::Win32::UI::Shell::{Common::COMDLG_FILTERSPEC, *};

// NUL cannot occur in CF_UNICODETEXT or a Windows filename.
const FILES: &str = "\0文件:";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ClipCategory {
    All,
    Text,
    Link,
    Image,
    File,
    Pinned,
}

fn file_key(paths: &[String]) -> Option<String> {
    if paths.is_empty()
        || paths
            .iter()
            .any(|p| !Path::new(p).is_absolute() || p.contains(['\0', '\r', '\n', '"']))
    {
        return None;
    }
    Some(format!("{FILES}{}", paths.join("\n")))
}
pub fn file_paths(key: &str) -> Option<Vec<String>> {
    let paths = key
        .strip_prefix(FILES)?
        .split('\n')
        .map(String::from)
        .collect::<Vec<_>>();
    if paths
        .iter()
        .any(|p| !Path::new(p).is_absolute() || p.contains(['\0', '\r', '"']))
    {
        return None;
    }
    Some(paths)
}

fn link_target(text: &str) -> Option<String> {
    if !is_clip_link(text) { return None; }
    let s = text.trim();
    Some(if s.get(..4).is_some_and(|head| head.eq_ignore_ascii_case("www.")) {
        format!("https://{s}")
    } else {
        s.to_owned()
    })
}

fn limit(text: &str) -> Option<usize> {
    text.trim().parse().ok().filter(|n| (20..=500).contains(n))
}

fn image_name() -> String {
    let (y, m, d, _, hh, mm, ss, ms) = sys::local_time();
    format!("截图_{y}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}_{ms:03}.png")
}

pub(super) fn choose_png(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetTitle(w!("图片另存为")).ok()?;
        dialog
            .SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("PNG 图片 (*.png)"),
                pszSpec: w!("*.png"),
            }])
            .ok()?;
        dialog.SetDefaultExtension(w!("png")).ok()?;
        dialog.SetFileName(&HSTRING::from(image_name())).ok()?;
        dialog
            .SetOptions(
                dialog.GetOptions().ok()?
                    | FOS_FORCEFILESYSTEM
                    | FOS_NOCHANGEDIR
                    | FOS_PATHMUSTEXIST
                    | FOS_OVERWRITEPROMPT
                    | FOS_STRICTFILETYPES,
            )
            .ok()?;
        dialog.Show(Some(hwnd)).ok()?;
        let ptr = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = ptr.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(ptr.0.cast()));
        path
    }
}

pub(super) struct ClipPress {
    key: String,
    act: Act,
    x: f32,
    y: f32,
}

impl App {
    fn category(&self, key: &str) -> ClipCategory {
        if key.starts_with(FILES) {
            ClipCategory::File
        } else if key.starts_with('\0') && self.pictures.items.contains_key(key) {
            ClipCategory::Image
        } else if is_clip_link(key) {
            ClipCategory::Link
        } else {
            ClipCategory::Text
        }
    }

    pub fn clip_view(&self) -> Vec<(&str, bool)> {
        let q = self.clip_filter.trim().to_lowercase();
        self.pins
            .iter()
            .map(|s| (s.as_str(), true))
            .chain(self.clips.iter().map(|s| (s.as_str(), false)))
            .filter(|(s, pin)| {
                let matched = match self.clip_category {
                    ClipCategory::All => true,
                    ClipCategory::Pinned => *pin,
                    kind => self.category(s) == kind,
                };
                matched
                    && (q.is_empty()
                        || if let Some(pic) = self.pictures.items.get(*s) {
                            pic.label.contains(&q) || "图片".contains(&q)
                        } else {
                            s.strip_prefix(FILES).unwrap_or(s).to_lowercase().contains(&q)
                        })
            })
            .collect()
    }

    pub(super) fn clip_max(&self) -> usize {
        self.clip_view().len().saturating_sub(CLIP_ROWS)
    }

    pub(super) fn clear_clip_view(&mut self) {
        let remove = self
            .clip_view()
            .into_iter()
            .filter(|(_, pin)| !*pin)
            .map(|(key, _)| key.to_owned())
            .collect::<HashSet<_>>();
        self.clips.retain(|key| !remove.contains(key));
        self.trim_clips();
        self.persist_history(None);
        self.clip_icons.get_mut().clear();
        self.clip_scroll = 0;
        self.hot = None;
    }

    pub(super) fn remember_clip(&mut self, key: String) {
        if let Some(paths) = file_paths(&key) {
            self.clip_icons.get_mut().remove(&paths[0]);
        }
        if self.pins.contains(&key) {
            return;
        }
        self.clips.retain(|c| *c != key);
        self.clips.insert(0, key);
        self.trim_clips();
        self.persist_history(None);
        self.clip_scroll = 0;
        if self.expanded && self.page == Page::Clipboard {
            self.render()
        }
    }

    pub(super) fn capture_file_list(&mut self) -> bool {
        if unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_err() {
            return false;
        }
        let Some(key) = file_key(&crate::shelf::clipboard_files()) else {
            return false;
        };
        self.remember_clip(key);
        true
    }

    pub fn clip_file_icon(&self, path: &str) -> Option<ID2D1Bitmap> {
        if let Some(bitmap) = self.clip_icons.borrow().get(path) {
            return bitmap.clone();
        }
        // Avoid querying the network just to draw a clipboard entry.
        let bitmap = if path.starts_with(r"\\") {
            None
        } else {
            sys::file_icon(Path::new(path)).and_then(|icon| {
                let bitmap = self.gfx.bitmap_from_hicon(icon).ok();
                unsafe {
                    let _ = DestroyIcon(icon);
                }
                bitmap
            })
        };
        let mut cache = self.clip_icons.borrow_mut();
        if cache.len() >= 48 {
            cache.clear();
        }
        cache.insert(path.to_owned(), bitmap.clone());
        bitmap
    }

    pub(super) fn set_clip_limit(&mut self, n: usize) {
        self.cfg.clip_limit = n.clamp(20, 500);
        self.trim_clips();
        self.clip_scroll = self.clip_scroll.min(self.clip_max());
        store::save_config(&self.cfg);
        self.persist_history(None);
    }

    pub(super) fn edit_clip_limit(&mut self) {
        self.modal_open = true;
        let value = crate::forms::edit(
            self.hwnd,
            "剪贴板历史设置",
            '\u{E81C}',
            vec![
                crate::forms::text("保留条数", &self.cfg.clip_limit.to_string()),
                crate::forms::toggle("退出后保留", self.cfg.keep_history),
            ],
            "普通记录保留 20～500 条，超出时移除最早的记录。\n开启后在本机加密保存。关闭将清除已保存的普通历史，固定项不受影响。",
            |v| {
                if limit(&v[0]).is_some() {
                    None
                } else {
                    Some("请输入 20～500 之间的整数")
                }
            },
        );
        self.modal_open = false;
        self.mouse_down = false;
        if let Some(fields) = value {
            if let Some(n) = limit(&fields[0]) {
                self.cfg.keep_history = fields[1] == "开启";
                self.set_clip_limit(n);
            }
        }
        self.render();
    }

    pub(super) fn write_png(path: &Path, bytes: &[u8]) -> bool {
        path.extension().is_some_and(|s| s.eq_ignore_ascii_case("png")) && std::fs::write(path, bytes).is_ok()
    }

    pub(super) fn save_clip_png(&mut self, i: usize) {
        let Some(key) = self.clip_view().get(i).map(|it| it.0.to_owned()) else {
            return;
        };
        self.modal_open = true;
        // The native dialog pumps clipboard events, so snapshot the requested image first.
        let png = self.picture_png(&key);
        if let Some(path) = choose_png(self.hwnd) {
            let saved = png.is_some_and(|bytes| Self::write_png(&path, &bytes));
            if !saved {
                crate::forms::warn(self.hwnd, "未能保存图片，请检查目录权限和 .png 后缀。");
            }
        }
        self.modal_open = false;
        self.mouse_down = false;
        self.render();
    }

    pub(super) fn locate_clip(&mut self, i: usize) {
        let Some(paths) = self.clip_view().get(i).and_then(|it| file_paths(it.0)) else {
            return;
        };
        let Some(path) = paths.first() else { return };
        if !Path::new(path).exists() {
            self.modal_open = true;
            crate::forms::warn(self.hwnd, "原文件已移动或删除。");
            self.modal_open = false;
            self.mouse_down = false;
            return;
        }
        sys::reveal(path, self.cfg.reveal_tc, &self.cfg.tc_path, &self.cfg.tc_args);
    }

    pub(super) fn open_clip_link(&mut self, i: usize) {
        let Some(target) = self.clip_view().get(i).and_then(|it| link_target(it.0)) else { return };
        self.set_expanded(false);
        sys::open(&target, "");
    }

    pub(super) fn press_clip(&mut self, act: Act, x: f32, y: f32) {
        let (Act::ClipItem(i) | Act::PicturePreview(i) | Act::ClipOpenLink(i)) = act else {
            return;
        };
        let Some(key) = self.clip_view().get(i).map(|it| it.0.to_owned()) else {
            return;
        };
        self.clip_press = Some(ClipPress { key, act, x, y });
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    pub(super) fn release_clip_press(&mut self, x: f32, y: f32) -> bool {
        let Some(press) = self.clip_press.take() else {
            return false;
        };
        unsafe {
            let _ = ReleaseCapture();
        }
        if self.hit_at(x, y) == Some(press.act) {
            let (Act::ClipItem(i) | Act::PicturePreview(i) | Act::ClipOpenLink(i)) = press.act else {
                return true;
            };
            if self.clip_view().get(i).is_some_and(|it| it.0 == press.key) {
                if self.entry_search && matches!(press.act, Act::ClipItem(_)) {
                    self.finish_entry(true, true)
                }
                self.do_act(press.act, x);
            }
        }
        true
    }

    pub(super) fn move_clip_press(&mut self, x: f32, y: f32) -> bool {
        let Some(press) = &self.clip_press else { return false };
        if (x - press.x).hypot(y - press.y) < 6.0 {
            return true;
        }
        let key = self.clip_press.take().unwrap().key;
        unsafe {
            let _ = ReleaseCapture();
        }
        self.cancel_panel_tip();
        self.shelf_out = true;
        self.mouse_down = false;
        let data = match self.category(&key) {
            ClipCategory::File => file_paths(&key)
                .filter(|paths| paths.iter().all(|p| Path::new(p).exists()))
                .and_then(|paths| crate::shelf::file_data(&paths).ok()),
            ClipCategory::Image => self.picture_drag(&key, &image_name()),
            ClipCategory::Link => crate::shelf::text_data(&key, true).ok(),
            _ if !key.starts_with('\0') => crate::shelf::text_data(&key, false).ok(),
            _ => None,
        };
        if let Some(data) = data {
            crate::shelf::drag_copy(self.hwnd, &data);
        } else if self.category(&key) == ClipCategory::File {
            crate::forms::warn(self.hwnd, "无法拖出，请检查原文件是否已移动或删除。");
        }
        self.shelf_out = false;
        if !self.cursor_inside() {
            self.on_mouse_leave()
        }
        self.render();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; reads temporary files without changing the system clipboard"]
    fn clipboard_file_icon_previews_without_pasting_and_steps_group_files() {
        use windows::Win32::System::Com::*;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let root = PathBuf::from(profile);
        let image = root.join("picture.png"); let text = root.join("notes.txt"); let missing = root.join("missing.pdf");
        std::fs::copy("assets/icon256.png", &image).unwrap();
        std::fs::write(&text, "clipboard file preview text").unwrap();
        let paths: Vec<_> = [image, text, missing].iter().map(|path| path.to_string_lossy().into_owned()).collect();
        let key = file_key(&paths).unwrap();
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.clips = vec![key.clone()]; app.pins.clear();
        app.page = Page::Clipboard; app.prev_page = Page::Clipboard;
        app.expanded = true; app.sw = Spring::new(EXP_W); app.sh = Spring::new(EXP_H);
        app.render();
        let icon = app.rect_of(Act::PicturePreview(0)).expect("file icon must be a preview target");
        assert_eq!(app.hit_at(icon.cx(), icon.cy()), Some(Act::PicturePreview(0)));
        assert!(app.rect_of(Act::ClipLocate(0)).is_some());
        let wait = |app: &mut App| {
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while app.preview_loader.as_ref().is_some_and(|loader| loader.pending()) {
                app.on_preview_ready();
                assert!(Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        app.on_lbutton_down(icon.cx() as i32, icon.cy() as i32);
        app.on_lbutton_up(icon.cx() as i32, icon.cy() as i32);
        wait(&mut app);
        assert!(app.expanded && app.preview.as_ref().unwrap().has_image());
        assert_eq!(app.preview.as_ref().unwrap().path, paths[0]);
        assert_eq!(app.preview.as_ref().unwrap().position, (1, 3));
        assert_eq!(app.clips.as_slice(), std::slice::from_ref(&key));
        assert!(app.panel_preview_key(VK_RIGHT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[1]);
        assert!(app.preview.as_ref().unwrap().lines.iter().any(|line| line.contains("clipboard file preview text")));
        assert!(app.panel_preview_key(VK_RIGHT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[2]);
        assert!(!app.preview.as_ref().unwrap().has_image());
        assert!(app.panel_preview_key(VK_LEFT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[1]);
        assert!(app.panel_preview_key(VK_ESCAPE.0));
        assert!(app.preview.is_none());
        assert_eq!(app.clips.as_slice(), std::slice::from_ref(&key));
        // Pinned file groups use the same icon action and stay pinned.
        app.pins = vec![key.clone()]; app.clips.clear(); app.render();
        app.do_act(Act::PicturePreview(0), 0.); wait(&mut app);
        assert_eq!(app.pins, [key]);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[0]);
        // Independently copied files and stored pictures share one browsing sequence.
        app.close_preview(); app.pins.clear();
        let first = file_key(&[paths[0].clone()]).unwrap();
        let second = file_key(&[paths[1].clone()]).unwrap();
        app.clips = vec![first.clone(), "普通文本记录".into(), second.clone()];
        app.sample_picture();
        let image_key = app.clips[0].clone();
        app.preview_picture(0); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().position, (1, 3));
        assert_eq!(app.preview_clip.as_ref(), Some(&image_key));
        assert!(app.panel_preview_key(VK_RIGHT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[0]);
        assert_eq!(app.preview.as_ref().unwrap().position, (2, 3));
        assert!(app.panel_preview_key(VK_RIGHT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[1]);
        assert_eq!(app.preview.as_ref().unwrap().position, (3, 3));
        assert!(app.panel_preview_key(VK_RIGHT.0));
        assert_eq!(app.preview.as_ref().unwrap().position, (3, 3));
        assert!(app.panel_preview_key(VK_LEFT.0)); wait(&mut app);
        assert_eq!(app.preview.as_ref().unwrap().path, paths[0]);
        app.close_preview();
        drop(app);
        unsafe { CoUninitialize(); }
    }
    #[test]
    fn clipboard_groups_and_limits() {
        assert_eq!(limit("19"), None);
        assert_eq!(limit("20"), Some(20));
        assert_eq!(limit(" 173 "), Some(173));
        assert_eq!(limit("500"), Some(500));
        assert_eq!(limit("501"), None);
        assert_eq!(limit("1.2"), None);
        assert!(is_clip_link(" HTTPS://example.org/a?q=1 "));
        assert!(!is_clip_link("https://example.org/ 备注"));
        assert!(!is_clip_link("文档 www.example.org"));
        assert!(is_clip_link("www.example.org"));
        assert_eq!(link_target(" HTTPS://example.org/a?q=1#位置 \n").as_deref(), Some("HTTPS://example.org/a?q=1#位置"));
        assert_eq!(link_target(" www.example.org/文档?q=a%20b ").as_deref(), Some("https://www.example.org/文档?q=a%20b"));
        assert_eq!(link_target("WWW.example.org").as_deref(), Some("https://WWW.example.org"));
        for text in ["https://", "www.", "www./", "http:///path", "https://?q=1", "https://example.org/ 备注", "https://example.org/\0x", "https://example.org/\nnext", "javascript:alert(1)", "file:///C:/Windows", "普通文本"] {
            assert!(link_target(text).is_none(), "unexpected link: {text:?}");
            assert_ne!(store::clip_kind_of(text), store::ClipKind::Link);
        }
        let paths = vec![r"C:\数据\报告 1.docx".to_string(), r"D:\图\二.png".to_string()];
        assert_eq!(file_paths(&file_key(&paths).unwrap()).unwrap(), paths);
        assert!(file_key(&["..\\test.txt".to_string()]).is_none());
        assert!(file_paths(&paths[0]).is_none());
    }

    #[test]
    #[ignore = "requires an isolated NOCK_TEST_APPDATA that matches APPDATA"]
    fn history_panel_filters_and_retention() {
        use windows::Win32::System::Ole::OleInitialize;
        let root = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&root));
        unsafe { OleInitialize(None).unwrap() };
        let mut a = App::new(HWND::default(), 1.).unwrap();
        a.cfg.auto_close = false;
        a.set_clip_limit(500);
        assert_eq!(store::load_config().clip_limit, 500);
        for i in 0..510 {
            a.remember_clip(format!("记录 {i}"))
        }
        assert_eq!(a.clips.len(), 500);
        assert_eq!(a.clips.last().unwrap(), "记录 10");
        a.set_clip_limit(137);
        assert_eq!(a.clips.len(), 137);
        assert_eq!(store::load_config().clip_limit, 137);
        a.set_clip_limit(20);
        assert_eq!(a.clips.len(), 20);
        a.clips.clear();
        a.remember_clip("https://example.org/docs".into());
        a.remember_clip("周五下午三点，确认下周项目计划".into());
        let files = file_key(&[
            r"C:\Windows\System32\notepad.exe".into(),
            r"C:\Windows\explorer.exe".into(),
        ])
        .unwrap();
        a.remember_clip(files.clone());
        a.remember_clip(files.clone());
        a.sample_picture();
        a.pins = vec!["常用地址  ·  https://example.org".to_string()];
        a.page = Page::Clipboard;
        a.prev_page = a.page;
        a.page_t = 1.;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(TALL_EXP_H);
        a.snap_tab();
        let click = |a: &mut App, act: Act| {
            a.render();
            let r = a.rect_of(act).unwrap_or_else(|| panic!("missing {act:?}"));
            assert_eq!(a.hit_at(r.cx(), r.cy()), Some(act));
            a.on_lbutton_down(r.cx() as i32, r.cy() as i32);
            a.on_lbutton_up(r.cx() as i32, r.cy() as i32);
            a.render();
        };
        a.render();
        if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
            let (stride, _, buf) = a.gfx.snapshot();
            let mut out = Vec::new();
            for y in 0..a.sh.x as usize {
                let row = y * stride as usize * 4;
                out.extend_from_slice(&buf[row..row + (EXP_W as usize * 4)]);
            }
            std::fs::write(PathBuf::from(dir).join("history.raw"), out).unwrap();
        }
        assert_eq!(a.clip_view().len(), 5);
        assert!(a.rect_of(Act::ClipLimit).is_some());
        let filter = |a: &mut App, cat| click(a, Act::ClipCategory(cat));
        filter(&mut a, ClipCategory::Text);
        assert_eq!(a.clip_view().len(), 2);
        filter(&mut a, ClipCategory::Image);
        assert!(a.rect_of(Act::PicturePreview(0)).is_some());
        a.hot = Some(Act::PicturePreview(0));
        a.cfg.panel_preview = false;
        assert!(!a.on_shelf_key(VK_SPACE.0));
        a.cfg.panel_preview = true;
        a.entering = Some(Vec::new());
        assert!(!a.on_shelf_key(VK_SPACE.0));
        a.entering = None;
        assert!(a.on_shelf_key(VK_SPACE.0));
        a.cfg.hold_preview = false;
        a.preview_release(a.preview_hold.unwrap().wrapping_add(900));
        assert!(a.preview.as_ref().unwrap().full);
        assert!(a.on_shelf_key(VK_ESCAPE.0));
        assert!(a.preview.is_none());
        assert!(a.rect_of(Act::ClipSave(0)).is_some());
        let key = a.clip_view()[0].0;
        assert!(a.picture_png(key).unwrap().starts_with(b"\x89PNG"));
        let out = PathBuf::from(&root).join("测试另存为.png");
        let png = a.picture_png(key).unwrap();
        assert!(App::write_png(&out, &png));
        assert_eq!(std::fs::read(&out).unwrap(), png);
        assert!(!App::write_png(&out.with_extension("txt"), &png));
        let key = key.to_owned();
        let drag = a.picture_drag(&key, "测试.png").unwrap();
        let paths = crate::shelf::paths_of(&drag);
        assert_eq!(paths.len(), 1);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), png);
        drop(drag);
        a.clean_drag_images(false);
        assert!(Path::new(&paths[0]).exists());
        a.clean_drag_images(true);
        assert!(!Path::new(&paths[0]).exists());
        filter(&mut a, ClipCategory::File);
        assert_eq!(a.clip_view().len(), 1);
        assert!(a.rect_of(Act::ClipLocate(0)).is_some());
        click(&mut a, Act::ClipPin(0));
        a.pins = store::load_pins();
        a.load_pictures();
        assert_eq!(a.clip_view()[0], (files.as_str(), true));
        a.clip_filter = "explorer".into();
        assert_eq!(a.clip_view().len(), 1);
        a.clip_filter = "不存在".into();
        assert!(a.clip_view().is_empty());
        a.clip_filter.clear();
        filter(&mut a, ClipCategory::Pinned);
        assert_eq!(a.clip_view().len(), 2);
        assert!(a.rect_of(Act::ClipClear).is_none());
        filter(&mut a, ClipCategory::Link);
        assert_eq!(a.clip_view().len(), 1);
        let icon = a.rect_of(Act::ClipOpenLink(0)).expect("link icon opens the URL");
        let row = a.rect_of(Act::ClipItem(0)).unwrap();
        assert_eq!(a.hit_at(icon.cx(), icon.cy()), Some(Act::ClipOpenLink(0)));
        assert_eq!(a.hit_at(row.x + 100., row.cy()), Some(Act::ClipItem(0)));
        click(&mut a, Act::ClipPin(0));
        assert!(a.clip_view()[0].1);
        assert!(a.rect_of(Act::ClipOpenLink(0)).is_some());
        click(&mut a, Act::ClipPin(0));
        let clips = a.clips.clone();
        let seq = unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() };
        a.on_lbutton_down(icon.cx() as i32, icon.cy() as i32);
        assert_eq!(a.clip_press.as_ref().unwrap().act, Act::ClipOpenLink(0));
        a.remember_clip("https://example.invalid/changed-during-click".into());
        a.on_lbutton_up(icon.cx() as i32, icon.cy() as i32);
        assert!(a.clip_press.is_none() && a.expanded);
        assert_eq!(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }, seq);
        a.clips = clips;
        a.render();
        click(&mut a, Act::ClipClear);
        assert_eq!(a.clip_view().len(), 0);
        filter(&mut a, ClipCategory::All);
        assert_eq!(a.clip_view().len(), 4);
        // Changing the clipboard between pointer down/up must not paste another item.
        let hit = a.rect_of(Act::ClipItem(3)).unwrap();
        a.on_lbutton_down(hit.cx() as i32, hit.cy() as i32);
        assert!(a.clip_press.is_some());
        a.remember_clip("新内容".into());
        a.on_lbutton_up(hit.cx() as i32, hit.cy() as i32);
        assert!(a.clip_press.is_none() && a.expanded);
        for i in 0..8 {
            a.remember_clip(format!("项{i}"))
        }
        let track = a.rect_of(Act::ClipScroll).unwrap();
        a.on_lbutton_down(track.cx() as i32, track.cy() as i32);
        a.on_mouse_move(track.cx() as i32, (track.y + track.h) as i32);
        a.on_lbutton_up(track.cx() as i32, (track.y + track.h) as i32);
        assert_eq!(a.clip_scroll, a.clip_max());
        assert!(a.clip_scroll > 0);
    }
}
