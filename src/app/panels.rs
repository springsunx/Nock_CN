use super::*;
use crate::{extras, forms};
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHObjectProperties, SHQueryRecycleBinW, SHOP_FILEPATH, SHQUERYRBINFO,
};

impl App {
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
        self.gfx.thumbnail(&viewer::read_image_bytes(path)?, 64).ok()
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
        self.begin_todo(index, index.is_none());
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
    pub(crate) fn context_menu(&mut self, x: i32, y: i32) -> bool {
        if self.launcher_open() {
            self.close_launcher();
        }
        if !self.expanded || self.modal_open {
            return false;
        }
        if self.preview.is_some() {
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
