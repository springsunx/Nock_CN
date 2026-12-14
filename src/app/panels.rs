use super::*;
use crate::extras;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO,
};
impl App {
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
            _ => {}
        }
    }
    pub(crate) fn context_menu(&mut self, x: i32, y: i32) -> bool {
        if !self.expanded || self.modal_open {
            return false;
        }
        self.cancel_panel_tip();
        let act = self.hit_at(x as f32 / self.scale, y as f32 / self.scale);
        let h = self.hwnd;
        match act {
            Some(Act::TodoEdit(i) | Act::TodoToggle(i) | Act::TodoFocus(i) | Act::TodoDel(i)) => {
                self.edit_task(Some(i))
            }
            _ => return false,
        }
        self.render();
        true
    }
}
