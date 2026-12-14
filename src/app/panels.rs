use super::*;
use crate::{extras, forms};
use std::io::Read;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHObjectProperties, SHQueryRecycleBinW, SHOP_FILEPATH, SHQUERYRBINFO,
};

pub struct Preview {
    pub title: String,
    pub info: String,
    image: Option<ImageWindow>,
    pub lines: Vec<String>,
    pub line: usize,
}

// Only keep the layered window during a preview. UpdateLayeredWindow retains
// its surface, so the decoder and full-monitor drawing buffer can drop immediately.
struct ImageWindow(HWND);

impl Drop for ImageWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

unsafe extern "system" fn image_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP | WM_RBUTTONUP | WM_CLOSE => {
            if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                let _ = PostMessageW(Some(owner), WM_PREVIEW_CLOSE, WPARAM(hwnd.0 as usize), LPARAM(0));
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn image_rect(w: f32, h: f32, iw: f32, ih: f32) -> Rect {
    let scale = (w / iw).min(h / ih);
    let (width, height) = (iw * scale, ih * scale);
    Rect::new((w - width) / 2., (h - height) / 2., width, height)
}

impl ImageWindow {
    fn open(owner: HWND, monitor: RECT, path: &str) -> Option<Self> {
        let (w, h) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let bytes = read_image_bytes(path)?;
        let gfx = Gfx::new(w, h, 1.).ok()?;
        let image = gfx.thumbnail(&bytes, w.max(h) as u32).ok()?;
        let size = unsafe { image.GetSize() };
        if size.width <= 0. || size.height <= 0. {
            return None;
        }
        let dest = image_rect(w as f32, h as f32, size.width, size.height);
        gfx.begin(w, h).ok()?;
        gfx.fill_rrect(Rect::new(0., 0., w as f32, h as f32), 0., Color(0.045, 0.045, 0.045, 1.));
        gfx.draw_bitmap(&image, dest, 0., 1.);
        gfx.end().ok()?;
        unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?.into();
            let class = w!("NockShelfImage");
            let wc = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(image_proc),
                hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return None;
            }
            let window = Self(
                CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                    class,
                    w!(""),
                    WS_POPUP,
                    monitor.left,
                    monitor.top,
                    w,
                    h,
                    Some(owner),
                    None,
                    Some(instance),
                    None,
                )
                .ok()?,
            );
            gfx.present(window.0, monitor.left, monitor.top, w, h).ok()?;
            // Keep the owner focused to receive the matching key-up.
            if !owner.is_invalid() && IsWindowVisible(owner).as_bool() {
                let _ = ShowWindow(window.0, SW_SHOWNOACTIVATE);
            }
            Some(window)
        }
    }
}

fn read_image_bytes(path: &str) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let limit = 16 * 1024 * 1024;
    std::fs::File::open(path).ok()?.take(limit + 1).read_to_end(&mut data).ok()?;
    (data.len() <= limit as usize).then_some(data)
}

impl App {
    pub(crate) fn fullscreen_preview(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| p.image.is_some())
    }

    pub(crate) fn dismiss_image(&mut self, hwnd: HWND) {
        if self.preview.as_ref().and_then(|p| p.image.as_ref()).is_some_and(|image| image.0 == hwnd) {
            self.close_preview();
            self.render();
        }
    }

    pub fn grid_items(&self) -> impl Iterator<Item = (usize, &AppEntry)> {
        let matches = crate::shelf::name_matcher(&self.grid_filter);
        self.apps.iter().enumerate().filter(move |(_, e)| self.grid_filter.is_empty() || matches(&e.name))
    }
    pub(super) fn custom_icon(&self, path: &str) -> Option<ID2D1Bitmap> {
        let location = crate::icons::Location::parse(path)?;
        let path = location.path.as_str();
        if location.library() {
            return location.library_bitmap(&self.gfx);
        }
        if extras::extension(path) == "exe" {
            let icon = sys::file_icon(Path::new(path))?;
            let result = self.gfx.bitmap_from_hicon(icon).ok();
            unsafe {
                let _ = DestroyIcon(icon);
            }
            return result;
        }
        self.gfx.thumbnail(&read_image_bytes(path)?, 64).ok()
    }
    pub(super) fn edit_launcher(&mut self, index: Option<usize>) {
        if self.entry_search {
            self.finish_entry(true, false);
        }
        self.modal_open = true;
        let existing = index.and_then(|i| self.apps.get(i)).cloned();
        let edited = extras::edit_app(self.hwnd, existing.as_ref());
        if let Some(e) = edited {
            if let Some(i) = index {
                let mut apps = self.apps.clone();
                if let Some(item) = apps.get_mut(i) {
                    *item = e;
                    self.update_apps(apps);
                }
            } else if !self.pin_apps([e]) {
                forms::warn(self.hwnd, "网址已存在或无法保存");
            }
        }
        self.modal_open = false;
        self.mouse_down = false;
        self.render();
    }
    pub(super) fn edit_task(&mut self, index: Option<usize>) {
        if self.is_entering() {
            return;
        }
        self.modal_open = true;
        let blank = Todo { text: String::new(), done: false, schedule: Default::default() };
        let existing = index.and_then(|i| self.todos.get(i)).unwrap_or(&blank).clone();
        if let Some(t) = extras::edit_todo(self.hwnd, &existing) {
            if let Some(i) = index {
                if i < self.todos.len() {
                    self.todos[i] = t;
                }
            } else {
                self.todos.push(t);
                self.todo_row = self.todos.iter().filter(|t| !t.done).count().saturating_sub(TODO_ROWS);
            }
            store::save_todos(&self.todos);
        }
        self.modal_open = false;
        self.mouse_down = false;
        self.render();
    }
    pub fn todo_items(&self) -> impl Iterator<Item = (usize, &Todo)> {
        self.todos
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.done)
            .chain(self.todos.iter().enumerate().filter(|(_, t)| self.show_done && t.done))
    }
    pub fn todo_max(&self) -> usize {
        self.todo_items().count().saturating_sub(TODO_ROWS)
    }
    pub(super) fn undo_task(&mut self) {
        if let Some((i, t)) = self.todo_undo.take() {
            let i = i.min(self.todos.len());
            if t.done {
                self.show_done = true;
            }
            self.todos.insert(i, t);
            self.timer_todo = self.timer_todo.map(|n| n + usize::from(n >= i));
            let pos = self.todo_items().position(|(j, _)| j == i).unwrap_or_default();
            self.todo_row = pos.min(self.todo_max());
            store::save_todos(&self.todos);
        }
    }
    pub(crate) fn check_tasks(&mut self) {
        if self.modal_open || self.drag.is_some() {
            return;
        }
        let now = crate::cal::now().0;
        let mut titles = Vec::new();
        for todo in &mut self.todos {
            if todo.schedule.tick(&mut todo.done, now) {
                titles.push(todo.text.as_str());
            }
        }
        if !titles.is_empty() {
            extras::notify(self.hwnd, &titles.join("、"));
            store::save_todos(&self.todos);
            if self.expanded && self.page == Page::Todo {
                self.render();
            }
        }
    }
    pub(super) fn refresh_recycle(&mut self) {
        let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        self.recycle_available =
            unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok().map(|_| info.i64NumItems > 0);
    }

    pub(super) fn recycle(&mut self) {
        if self.modal_open || self.recycle_available != Some(true) {
            return;
        }
        self.refresh_recycle();
        if self.recycle_available == Some(true) {
            self.modal_open = true;
            // No suppression flags: the Windows shell owns confirmation, progress and sound.
            unsafe {
                let _ = SHEmptyRecycleBinW(Some(self.hwnd), PCWSTR::null(), 0);
            }
            self.modal_open = false;
            self.mouse_down = false;
            self.refresh_recycle();
        }
        self.render();
    }

    pub fn reorder_target(&self, act: Act) -> bool {
        matches!(self.drag, Some(Drag::Reorder { moved: true, .. })) && self.hot == Some(act)
    }
    pub(super) fn scroll_reorder(&mut self) {
        let top = match self.page {
            Page::Shelf => 120.,
            Page::Todo => 92.,
            _ => 50.,
        };
        let next = |row: usize| {
            if self.cursor_y < top + 12. {
                row.saturating_sub(1)
            } else if self.cursor_y > 286. {
                row + 1
            } else {
                row
            }
        };
        match self.page {
            Page::Apps => {
                self.scroll_apps_to(next(self.app_grid_row));
            }
            Page::Todo => self.todo_row = next(self.todo_row).min(self.todo_max()),
            Page::Shelf => {
                self.scroll_shelf_to(next(self.shelf_row));
            }
            _ => return,
        }
        self.render();
        self.hot = self.hit_at(self.cursor_x, self.cursor_y);
    }
    pub(super) fn reorder(&mut self, from: Act, to: Option<Act>) {
        match (from, to) {
            (Act::Launch(i), Some(Act::Launch(j) | Act::AppUnpin(j))) if i != j && i.max(j) < self.apps.len() => {
                let mut apps = self.apps.clone();
                move_entry(&mut apps, i, j);
                self.update_apps(apps);
            }
            (
                Act::TodoEdit(i),
                Some(Act::TodoEdit(j) | Act::TodoToggle(j) | Act::TodoFocus(j) | Act::TodoDel(j)),
            ) if i != j && i.max(j) < self.todos.len() => {
                if self.todos[i].done != self.todos[j].done {
                    return;
                }
                move_entry(&mut self.todos, i, j);
                self.timer_todo = self.timer_todo.map(|n| {
                    if n == i {
                        j
                    } else if i < n && n <= j {
                        n - 1
                    } else if j <= n && n < i {
                        n + 1
                    } else {
                        n
                    }
                });
                store::save_todos(&self.todos);
            }
            (Act::ShelfItem(i), Some(Act::ShelfItem(j) | Act::ShelfPin(j) | Act::ShelfDel(j)))
                if i != j && self.shelf_folders.is_empty() && i.max(j) < self.shelf.len() =>
            {
                if self.shelf_pins.contains(&self.shelf[i]) != self.shelf_pins.contains(&self.shelf[j]) {
                    return;
                }
                if self.cfg.shelf_order != 0 {
                    let from = self.shelf[i].clone();
                    let to = self.shelf[j].clone();
                    self.shelf_filter.clear();
                    let order = self.sorted_shelf().unwrap_or_default();
                    self.shelf = order.iter().map(|&k| self.shelf[k].clone()).collect();
                    self.cfg.shelf_order = 0;
                    store::save_config(&self.cfg);
                    let pos = |s: &String| self.shelf.iter().position(|p| p == s);
                    if let Some((a, b)) = pos(&from).zip(pos(&to)) {
                        move_entry(&mut self.shelf, a, b);
                    }
                } else {
                    move_entry(&mut self.shelf, i, j);
                }
                self.clear_shelf_selection();
                self.shelf_changed();
            }
            _ => {}
        }
    }
    pub(super) fn sorted_shelf(&self) -> Option<Vec<usize>> {
        let root = self.shelf_folders.is_empty();
        let paths = self.shelf_entries();
        let mut indices = if !self.shelf_filter.trim().is_empty() {
            crate::shelf::matching_indices(paths, &self.shelf_filter)
        } else if self.cfg.shelf_order == 0 && (!root || self.shelf_pins.is_empty()) {
            return None;
        } else {
            (0..paths.len()).collect()
        };
        let name =
            |i: usize| Path::new(&paths[i]).file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        match self.cfg.shelf_order {
            1 => indices.sort_by_cached_key(|&i| name(i)),
            2 => indices.sort_by_cached_key(|&i| (extras::extension(&paths[i]), name(i))),
            3 => indices
                .sort_by_cached_key(|&i| std::cmp::Reverse(std::fs::metadata(&paths[i]).map_or(0, |m| m.len()))),
            4 => indices.sort_by_cached_key(|&i| {
                std::cmp::Reverse(std::fs::metadata(&paths[i]).and_then(|m| m.modified()).ok())
            }),
            _ => {}
        }
        if root {
            indices.sort_by_key(|&i| !self.shelf_pins.contains(&paths[i]));
        }
        Some(indices)
    }
    pub(super) fn choose_sort(&mut self) {
        self.modal_open = true;
        let id = forms::menu(
            self.hwnd,
            &[(1, "默认顺序"), (2, "名称"), (3, "类型"), (4, "大小（从大到小）"), (5, "修改时间（最新优先）")],
        );
        self.mouse_down = false;
        self.modal_open = false;
        if id > 0 {
            self.cfg.shelf_order = (id - 1) as u8;
            store::save_config(&self.cfg);
            self.shelf_row = 0;
            self.clear_shelf_selection();
            self.update_shelf_matches();
            self.load_shelf_icons();
            self.render();
        }
    }
    pub(super) fn refresh_shelf(&mut self) {
        if self.entry_search {
            self.finish_entry(true, false);
        }
        let query = self.shelf_filter.clone();
        self.show_shelf_level(self.shelf_folders.len());
        self.set_shelf_filter(query);
    }
    pub(super) fn undo_shelf(&mut self) {
        if !self.shelf_folders.is_empty() || self.shelf_undo.is_empty() {
            return;
        }
        for (i, p, pinned) in self.shelf_undo.drain(..) {
            if pinned {
                self.shelf_pins.insert(p.clone());
            }
            if !self.shelf.iter().any(|q| q.eq_ignore_ascii_case(&p)) {
                self.shelf.insert(i.min(self.shelf.len()), p);
            }
        }
        self.clear_shelf_selection();
        self.shelf_changed();
    }
    pub(super) fn preview_item(&mut self, i: usize) {
        let Some(p) = self.shelf_entries().get(i) else { return };
        let path = Path::new(p);
        let title = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        let meta = path.metadata().ok();
        let info = match &meta {
            None => "路径失效或暂时不可访问".into(),
            Some(m) if m.is_dir() => "文件夹".into(),
            Some(m) => format!("{} 字节", m.len()),
        };
        let ext = extras::extension(p);
        let mut image = None;
        let mut lines = vec![p.clone(), "右键选择「文件信息」查看详细属性".into()];
        if meta.is_some_and(|m| m.is_file()) {
            if ["jpg", "jpeg", "png", "bmp", "gif", "ico", "webp", "tiff"].contains(&ext.as_str()) {
                image = ImageWindow::open(self.hwnd, self.mon, p);
                if image.is_none() {
                    lines.push("无法预览此图片（最大 16 MB）".into());
                }
            } else if [
                "txt", "md", "log", "json", "ini", "xml", "csv", "html", "rs", "py", "js", "css", "toml", "yaml",
                "yml", "ts", "sql", "srt",
            ]
            .contains(&ext.as_str())
            {
                let mut buf = vec![];
                if std::fs::File::open(p).and_then(|f| f.take(65536).read_to_end(&mut buf)).is_ok() {
                    lines.clear();
                    let content = String::from_utf8_lossy(&buf);
                    for line in content.trim_start_matches('\u{feff}').lines() {
                        let mut chunk = String::new();
                        let mut width = 0;
                        for c in line.chars() {
                            width += if c.is_ascii() { 1 } else { 2 };
                            if width > 72 {
                                lines.push(std::mem::take(&mut chunk));
                                width = 2;
                            }
                            chunk.push(c);
                        }
                        lines.push(chunk);
                    }
                    if buf.len() == 65536 {
                        lines.push("仅显示前 64 KB".into());
                    }
                }
            }
        }
        self.cancel_panel_tip();
        self.preview = Some(Preview { title, info, image, lines, line: 0 });
        self.render();
    }
    pub(crate) fn context_menu(&mut self, x: i32, y: i32) -> bool {
        if !self.expanded || self.modal_open {
            return false;
        }
        if self.preview_hold.is_some() {
            self.close_preview();
            self.render();
            return true;
        }
        self.cancel_panel_tip();
        let act = self.hit_at(x as f32 / self.scale, y as f32 / self.scale);
        let h = self.hwnd;
        match act {
            Some(Act::Launch(i) | Act::AppUnpin(i)) => {
                self.modal_open = true;
                let cmd = forms::menu(h, &[(1, "编辑应用…"), (2, "移除固定")]);
                self.modal_open = false;
                match cmd {
                    1 => self.edit_launcher(Some(i)),
                    2 => self.do_act(Act::AppUnpin(i), 0.),
                    _ => {}
                }
            }
            Some(Act::TodoEdit(i) | Act::TodoToggle(i) | Act::TodoFocus(i) | Act::TodoDel(i)) => {
                self.edit_task(Some(i))
            }
            Some(Act::ShelfItem(i) | Act::ShelfPin(i) | Act::ShelfDel(i)) => {
                if self.entry_search {
                    self.finish_entry(true, false);
                }
                self.focus_panel();
                let Some(p) = self.shelf_entries().get(i).cloned() else {
                    return true;
                };
                if !self.shelf_selection.contains(&i) {
                    self.shelf_selection = vec![i];
                }
                self.render();
                let items = [(1, "打开"), (3, "打开所在位置"), (4, "复制文件"), (5, "复制路径"), (6, "文件信息…")];
                self.modal_open = true;
                match forms::menu(h, &items) {
                    1 => self.shelf_open(self.shelf_selection.clone()),
                    3 => sys::open("explorer.exe", &format!("/select,\"{p}\"")),
                    4 => {
                        crate::shelf::copy_files(&self.selected_paths());
                    }
                    5 => {
                        sys::set_clipboard_text(h, &self.selected_paths().join("\r\n"));
                    }
                    6 => unsafe {
                        if !SHObjectProperties(Some(h), SHOP_FILEPATH, &HSTRING::from(p), PCWSTR::null()).as_bool()
                        {
                            forms::warn(h, "无法读取文件属性，路径可能已失效");
                        }
                    },
                    _ => {}
                }
                self.modal_open = false;
            }
            _ => return false,
        }
        self.render();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Uses a hidden Windows owner to verify the image overlay and native mouse messages"]
    fn preview_window_dismisses_with_right_button() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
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
            let bounds = RECT { left: 0, top: 0, right: 960, bottom: 540 };
            let window = ImageWindow::open(owner, bounds, "assets/icon256.png").unwrap();
            let hwnd = window.0;
            let mut actual = RECT::default();
            GetWindowRect(hwnd, &mut actual).unwrap();
            assert_eq!(actual, bounds);
            assert!(!IsWindowVisible(hwnd).as_bool());
            assert_eq!(GetWindow(hwnd, GW_OWNER).unwrap(), owner);
            SendMessageW(hwnd, WM_RBUTTONUP, None, None);
            let mut msg = MSG::default();
            assert!(PeekMessageW(&mut msg, Some(owner), WM_PREVIEW_CLOSE, WM_PREVIEW_CLOSE, PM_REMOVE).as_bool());
            assert_eq!(msg.wParam.0, hwnd.0 as usize);
            drop(window);
            assert!(!IsWindow(Some(hwnd)).as_bool());
            DestroyWindow(owner).unwrap();
        }
    }

    #[test]
    fn fullscreen_fit_preserves_aspect_and_centers() {
        let portrait = image_rect(1920., 1080., 1000., 2000.);
        assert_eq!((portrait.x, portrait.y, portrait.w, portrait.h), (690., 0., 540., 1080.));
        let wide = image_rect(1080., 1920., 800., 400.);
        assert_eq!((wide.x, wide.y, wide.w, wide.h), (0., 690., 1080., 540.));
    }
}
