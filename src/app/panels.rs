use super::*;
use crate::{extras, forms};
use windows::Win32::UI::Shell::{SHObjectProperties, SHOP_FILEPATH};

impl App {
    pub fn grid_items(&self) -> impl Iterator<Item = (usize, &AppEntry)> {
        let matches = crate::shelf::name_matcher(&self.grid_filter);
        // Typing searches all apps regardless of the active tab; the grouped
        // overview also covers all apps; otherwise 无标签 shows untagged apps
        // and a tag shows apps carrying that tag.
        let search = !self.grid_filter.is_empty();
        let all = search || self.app_all;
        let tag = if all {
            None
        } else {
            self.app_tag.and_then(|i| self.app_tags.get(i)).map(String::as_str)
        };
        let untagged = !all && self.app_tag.is_none();
        self.apps.iter().enumerate().filter(move |(_, e)| {
            let in_tab = if all {
                true
            } else if untagged {
                e.tags.is_empty()
            } else {
                tag.is_some_and(|tag| e.tags.iter().any(|t| t == tag))
            };
            in_tab && (!search || matches(&e.name))
        })
    }
    /// The grouped 全部 overview is showing (no active search filter).
    pub fn app_grouped(&self) -> bool {
        self.app_all && self.grid_filter.is_empty()
    }
    pub fn active_app_tag(&self) -> Option<&str> {
        self.app_tag.and_then(|i| self.app_tags.get(i)).map(String::as_str)
    }
    /// New apps added while a tag tab is selected inherit that tag.
    pub fn default_app_tags(&self) -> Vec<String> {
        if self.app_all {
            return Vec::new();
        }
        self.active_app_tag().map(|tag| vec![tag.to_owned()]).unwrap_or_default()
    }
    /// Global index of the pinned app tile being dragged, once the drag has started.
    pub fn dragging_app(&self) -> Option<usize> {
        match self.drag {
            Some(Drag::Reorder { source: Act::Launch(i), moved: true, .. }) => Some(i),
            _ => None,
        }
    }
    /// Tag index (0-based) currently being dragged, once the drag has started.
    pub fn dragging_app_tag(&self) -> Option<usize> {
        match self.drag {
            Some(Drag::Reorder { source: Act::AppTagTab(tab), moved: true, .. }) if tab > 0 => Some(tab - 1),
            _ => None,
        }
    }
    pub fn app_tag_cursor_x(&self) -> f32 {
        self.cursor_x
    }
    pub(super) fn sync_active_tag_cfg(&mut self) {
        let active = if self.app_all {
            crate::app::APP_TAB_ALL.to_owned()
        } else {
            self.active_app_tag().unwrap_or("").to_owned()
        };
        if self.cfg.app_tag_tab != active {
            self.cfg.app_tag_tab = active;
            store::save_config(&self.cfg);
        }
    }
    pub(super) fn edit_launcher(&mut self, index: Option<usize>) {
        if self.entry_search {
            self.finish_entry(true, false);
        }
        self.modal_open = true;
        let existing = index.and_then(|i| self.apps.get(i)).cloned();
        let default_tags = self.default_app_tags();
        let available_tags = self.app_tags.clone();
        let edited = extras::edit_app_with_tags(self.hwnd, existing.as_ref(), &default_tags, &available_tags);
        if let Some(e) = edited {
            // Tags typed in the dialog become real tabs if they are new.
            for tag in &e.tags {
                if !self.app_tags.iter().any(|known| known == tag) {
                    self.app_tags.push(tag.clone());
                }
            }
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
    fn tag_name_dialog(&mut self, title: &'static str, initial: &str, ignore: Option<usize>) -> Option<String> {
        let existing = self.app_tags.clone();
        self.modal_open = true;
        let value = forms::edit(
            self.hwnd,
            title,
            '\u{E8EC}',
            vec![forms::text("标签名称", initial)],
            "标签名不能包含 |、[、]；最多 12 个字。",
            move |v| {
                let name = v[0].trim();
                if let Some(error) = store::tag_name_error(name) {
                    return Some(error);
                }
                if existing.iter().enumerate().any(|(i, tag)| Some(i) != ignore && tag == name) {
                    return Some("标签已存在");
                }
                None
            },
        );
        self.modal_open = false;
        self.mouse_down = false;
        value.map(|mut v| v.remove(0).trim().to_owned())
    }
    fn rename_tag_dialog(&mut self, index: usize) {
        let Some(old) = self.app_tags.get(index).cloned() else { return };
        let Some(name) = self.tag_name_dialog("重命名标签", &old, Some(index)) else { return };
        if name == old {
            return;
        }
        let mut tags = self.app_tags.clone();
        tags[index] = name.clone();
        let mut apps = self.apps.clone();
        for app in &mut apps {
            if let Some(tag) = app.tags.iter_mut().find(|tag| **tag == old) {
                *tag = name.clone();
            }
        }
        if self.update_tags(tags, apps) {
            self.app_grid_row = 0;
            self.load_app_icons();
        }
        self.render();
    }
    fn delete_tag(&mut self, index: usize) {
        let Some(old) = self.app_tags.get(index).cloned() else { return };
        let mut tags = self.app_tags.clone();
        tags.remove(index);
        let mut apps = self.apps.clone();
        for app in &mut apps {
            app.tags.retain(|tag| *tag != old);
        }
        self.app_tag = match self.app_tag {
            Some(active) if active == index => None,
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        if self.update_tags(tags, apps) {
            self.app_grid_row = 0;
            self.load_app_icons();
        }
        self.render();
    }
    /// Persist an app list plus its tag order; on failure keep the old state.
    pub(super) fn update_tags(&mut self, tags: Vec<String>, apps: Vec<AppEntry>) -> bool {
        let old_tags = std::mem::replace(&mut self.app_tags, tags);
        if self.update_apps(apps) {
            self.sync_active_tag_cfg();
            true
        } else {
            self.app_tags = old_tags;
            false
        }
    }
    pub(super) fn edit_task(&mut self, index: Option<usize>) {
        self.begin_todo(index, index.is_none());
    }
    pub fn todo_items(&self) -> impl Iterator<Item = (usize, &Todo)> {
        let ordered = || (0..self.todos.len()).filter_map(|slot| {
            let i = self.todo_sort.as_ref().and_then(|s| s.order.get(slot)).copied().unwrap_or(slot);
            self.todos.get(i).map(|todo| (i,todo))
        });
        ordered().filter(|(_,t)| !t.done).chain(ordered().filter(|(_,t)| self.show_done && t.done))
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
        let mut due_tasks = Vec::new();
        for todo in &mut self.todos {
            let due=todo.schedule.due;
            if todo.schedule.tick(&mut todo.done, now) {
                due_tasks.push(alarms::DueTodo { title: todo.text.clone(), due, schedule: todo.schedule });
            }
        }
        if !due_tasks.is_empty() {
            store::save_todos(&self.todos);
            self.enqueue_alarm(alarms::Event::Todos(due_tasks));
            if self.expanded && self.page == Page::Todo {
                self.render();
            }
        }
    }
    pub fn reorder_target(&self, act: Act) -> bool {
        matches!(self.drag, Some(Drag::Reorder { moved: true, .. })) && self.hot == Some(act)
    }
    pub(super) fn scroll_reorder(&mut self) {
        if !matches!(self.drag, Some(Drag::Reorder { source: Act::Launch(_) | Act::TodoEdit(_), .. })) {
            return;
        }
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
            Page::Todo => {
                let row = self.todo_sort.as_ref().and_then(|sort| sort.rows.first().zip(sort.rows.last()))
                    .map_or_else(|| next(self.todo_row), |(first,last)| {
                        if self.cursor_y < first.y + 10. { self.todo_row.saturating_sub(1) }
                        else if self.cursor_y > last.y + last.h - 10. { self.todo_row + 1 }
                        else { self.todo_row }
                    });
                self.todo_row = row.min(self.todo_max());
                self.preview_todo_sort(self.cursor_x,self.cursor_y);
            }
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
            (Act::Player(i), Some(Act::Player(j))) => self.move_player(i, j),
            (Act::Launch(i), Some(Act::Launch(j) | Act::AppUnpin(j))) if i != j && i.max(j) < self.apps.len() => {
                let mut apps = self.apps.clone();
                move_entry(&mut apps, i, j);
                self.update_apps(apps);
            }
            (Act::Launch(i), Some(Act::AppTagTab(0))) if i < self.apps.len() => {
                // Dropping on 无标签 removes all tags from the app.
                if !self.apps[i].tags.is_empty() {
                    let mut apps = self.apps.clone();
                    apps[i].tags.clear();
                    self.update_apps(apps);
                }
            }
            (Act::Launch(i), Some(Act::AppTagTab(tab))) if tab > 0 && i < self.apps.len() => {
                let Some(tag) = self.app_tags.get(tab - 1).cloned() else { return };
                if !self.apps[i].tags.contains(&tag) {
                    let mut apps = self.apps.clone();
                    apps[i].tags.push(tag);
                    self.update_apps(apps);
                }
            }
            (Act::AppTagTab(from), Some(Act::AppTagTab(to))) if from > 0 && from - 1 < self.app_tags.len() => {
                let last = self.app_tags.len() - 1;
                let from_index = from - 1;
                let to_index = if to == 0 { 0 } else { (to - 1).min(last) };
                if from_index != to_index {
                    let active = self.active_app_tag().map(str::to_owned);
                    let mut tags = self.app_tags.clone();
                    move_entry(&mut tags, from_index, to_index);
                    if let Some(name) = active {
                        self.app_tag = tags.iter().position(|t| *t == name);
                    }
                    let apps = store::order_apps_for_tags(&self.apps, &tags);
                    self.update_tags(tags, apps);
                }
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
            3 if !root => indices.sort_by_key(|&i| std::cmp::Reverse(self.shelf_directory.info[i].size)),
            4 if !root => indices.sort_by_key(|&i| std::cmp::Reverse(self.shelf_directory.info[i].modified)),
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
    pub(crate) fn app_menu_available(&self, hwnd: HWND) -> bool {
        hwnd == self.hwnd && !self.modal_open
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
            Some(Act::Player(slot)) => {
                self.modal_open = true;
                let cmd = forms::menu(h, &[(1, "从常用播放器移除")]);
                self.modal_open = false;
                if cmd == 1 { self.remove_player(slot); }
            }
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
            Some(Act::AppTagTab(tab)) if tab > 0 => {
                let index = tab - 1;
                if index >= self.app_tags.len() {
                    return false;
                }
                self.modal_open = true;
                let cmd = forms::menu(h, &[(1, "重命名标签…"), (2, "删除标签")]);
                self.modal_open = false;
                match cmd {
                    1 => self.rename_tag_dialog(index),
                    2 => self.delete_tag(index),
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
                    self.shelf_anchor = Some(i);
                }
                self.render();
                let mut items = vec![(1, "打开"), (3, "打开所在位置"), (4, "复制文件"), (5, "复制路径"), (6, "文件信息…")];
                if self.shelf_recycling.is_none() && self.shelf_selection.iter().all(|&i| {
                    if self.shelf_folders.is_empty() {
                        self.shelf.get(i).is_some_and(|path| Path::new(path).is_file())
                    } else {
                        self.shelf_directory.info.get(i).is_some_and(|info| info.is_file)
                    }
                }) {
                    items.extend([(0, ""), (7, "移到回收站…")]);
                }
                self.modal_open = true;
                match forms::menu(h, &items) {
                    1 => self.shelf_open(self.shelf_selection.clone()),
                    3 => sys::reveal(&p, self.cfg.reveal_tc, &self.cfg.tc_path, &self.cfg.tc_args),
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
                    7 => self.recycle_shelf_files(),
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
