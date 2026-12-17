use super::*;
use viewer::{Action, Viewer};

fn released_after_hold(start: u32, end: u32) -> bool {
    end.wrapping_sub(start) >= 750
}

impl App {
    pub(crate) fn sync_preview_hook(&mut self) {
        if !self.cfg.shell_preview {
            self.preview_hook = None;
            if self.shell_session.is_some() {
                self.close_preview();
            }
        } else if self.preview_hook.is_none() && !self.hwnd.is_invalid() {
            self.preview_hook = shell_preview::Hook::install(self.hwnd);
            if self.preview_hook.is_none() {
                self.cfg.shell_preview = false;
                crate::forms::warn(
                    self.hwnd,
                    "无法启用桌面与资源管理器空格预览，请稍后在选项中重试",
                );
            }
        }
    }
    pub(super) fn close_preview(&mut self) {
        if let Some(v) = &self.preview {
            self.preview_rect = Some(v.compact_rect());
        }
        let showing = self.preview.take().is_some();
        self.preview_hold = None;
        self.shell_session = None;
        self.preview_clip = None;
        if showing && self.can_auto_close() && !self.cursor_inside() {
            self.set_timer(T_LEAVE, 450);
        }
    }
    pub(crate) fn dismiss_image(&mut self, hwnd: HWND) {
        if self.preview.as_ref().is_some_and(|p| p.hwnd == hwnd) {
            self.close_preview();
        }
    }
    pub(crate) fn viewer_input(&mut self, hwnd: HWND, packed: isize) {
        let Some(v) = self.preview.as_mut().filter(|v| v.hwnd == hwnd) else {
            return;
        };
        let action = v.input(packed);
        let rect = v.compact_rect();
        self.preview_rect = Some(rect);
        match action {
            Some(Action::Step(d)) => self.step_preview(d),
            Some(Action::Close) => self.close_preview(),
            _ => {}
        }
    }
    pub(crate) fn shell_key(&mut self, key: usize, id: isize) {
        let vk = VIRTUAL_KEY(key as u16);
        let time = (key >> 16) as u32;
        if !self.cfg.shell_preview
            || self.modal_open
            || self.is_entering()
            || self.capturing()
            || crate::tray_menu_open()
        {
            return;
        }
        if let Some(session) = &self.shell_session {
            if session.view != id {
                return;
            }
            match vk {
                VK_SPACE | VK_ESCAPE | VK_RETURN => self.close_preview(),
                VK_LEFT => self.step_preview(-1),
                VK_RIGHT => self.step_preview(1),
                VK_PRIOR | VK_NEXT => {
                    if let Some(v) = &mut self.preview {
                        v.turn_page(if vk == VK_PRIOR { -1 } else { 1 });
                    }
                }
                VK_F11 => {
                    if let Some(v) = &mut self.preview {
                        v.toggle_full();
                    }
                }
                VIRTUAL_KEY(0) => self.preview_release(time),
                _ => {
                    let _ = session.command.send(0);
                }
            }
        } else if vk == VK_SPACE && self.preview.is_none() {
            if let Some(session) = shell_preview::Session::start(self.hwnd, id) {
                self.cancel_panel_tip();
                self.preview_hold = Some(time);
                self.shell_session = Some(session);
            }
        }
    }
    pub(crate) fn shell_ready(&mut self) {
        let Some(session) = &self.shell_session else {
            return;
        };
        let Ok(update) = session.updates.try_recv() else {
            return;
        };
        let Some((data, index, total)) = update.filter(|_| session.current()) else {
            self.close_preview();
            return;
        };
        let full = self.prefer_full();
        self.preview = Viewer::from_file(
            self.hwnd,
            session.monitor,
            data,
            full,
            (index, total),
            self.preview_rect,
        );
        if self.preview.is_none() {
            self.close_preview();
        }
    }
    pub(super) fn preview_focus_changed(&mut self) {
        if self.shell_session.as_ref().is_some_and(|s| !s.current()) {
            self.close_preview();
        }
    }
    fn prefer_full(&self) -> bool {
        self.preview.as_ref().map_or(self.cfg.preview_fullscreen, |v| v.full)
    }
    fn show_shelf_file(&mut self, index: usize) {
        let Some(path) = self.shelf_entries().get(index) else {
            return;
        };
        let Some(at) = self.shelf_indices().position(|i| i == index) else {
            return;
        };
        let Some(v) = Viewer::file(
            self.hwnd,
            self.mon,
            path,
            self.prefer_full(),
            (at + 1, self.shelf_visible_count()),
            self.preview_rect,
        ) else {
            return;
        };
        self.cancel_panel_tip();
        self.preview = Some(v);
        self.preview_clip = None;
    }
    pub(super) fn preview_picture(&mut self, index: usize) {
        if self.entry_search {
            self.finish_entry(true, false);
        }
        let view = self.clip_view();
        let Some(&(key, _)) = view.get(index) else {
            return;
        };
        let Some(p) = self.pictures.items.get(key) else {
            return;
        };
        let mut images = view
            .iter()
            .filter(|(k, _)| self.pictures.items.contains_key(*k));
        let count = images.clone().count();
        let Some(at) = images.position(|&(k, _)| k == key) else {
            return;
        };
        let Some(v) = Viewer::picture(
            self.hwnd,
            self.mon,
            p.frame.preview_bytes(),
            self.prefer_full(),
            (at + 1, count),
            self.preview_rect,
        ) else {
            return;
        };
        self.preview_clip = Some(key.to_owned());
        self.cancel_panel_tip();
        self.focus_panel();
        self.preview = Some(v);
    }
    pub(super) fn switch_panel_preview(&mut self, hit: Option<Act>) -> bool {
        if self.shell_session.is_some() || self.is_entering() {
            return false;
        }
        match hit {
            Some(Act::ShelfItem(i)) => {
                self.shelf_selection = vec![i];
                self.shelf_anchor = Some(i);
                self.show_shelf_file(i);
                self.render();
                true
            }
            Some(Act::PicturePreview(i)) => {
                self.preview_picture(i);
                true
            }
            _ => false,
        }
    }
    fn step_preview(&mut self, d: i32) {
        if let Some(v) = &self.preview {
            self.preview_rect = Some(v.compact_rect());
        }
        if let Some(session) = &self.shell_session {
            let _ = session.command.send(d);
            return;
        }
        let Some(v) = self.preview.as_ref() else {
            return;
        };
        if let Some(current) = &self.preview_clip {
            let view = self.clip_view();
            let ids: Vec<_> = view
                .iter()
                .enumerate()
                .filter(|(_, (key, _))| self.pictures.items.contains_key(*key))
                .map(|(i, _)| i)
                .collect();
            let Some(at) = ids.iter().position(|&i| view[i].0 == current) else {
                self.close_preview();
                return;
            };
            let Some(&i) = at.checked_add_signed(d as isize).and_then(|n| ids.get(n)) else {
                return;
            };
            self.clip_scroll = self.clip_scroll.clamp((i + 1).saturating_sub(CLIP_ROWS), i);
            self.preview_picture(i);
        } else {
            let Some(at) = self
                .shelf_indices()
                .position(|i| self.shelf_entries()[i] == v.path)
            else {
                self.close_preview();
                return;
            };
            let Some(next) = at.checked_add_signed(d as isize) else {
                return;
            };
            let index = self.shelf_indices().nth(next);
            let Some(i) = index else { return };
            self.show_shelf_file(i);
            self.shelf_selection = vec![i];
            self.shelf_anchor = Some(i);
            let (cols, rows) = self.shelf_shape();
            let row = next / cols;
            self.scroll_shelf_to(self.shelf_row.clamp((row + 1).saturating_sub(rows), row));
        }
        self.render();
    }
    pub(super) fn preview_release(&mut self, time: u32) {
        if self
            .preview_hold
            .take()
            .is_some_and(|t| self.cfg.hold_preview && released_after_hold(t, time))
        {
            self.close_preview();
        }
    }
    pub(crate) fn release_preview_key(&mut self) {
        self.preview_release(unsafe { GetMessageTime() } as u32);
    }
    pub(super) fn panel_preview_key(&mut self, vk: u16) -> bool {
        if self.preview.is_some() {
            match VIRTUAL_KEY(vk) {
                VK_ESCAPE | VK_SPACE => self.close_preview(),
                VK_LEFT | VK_UP => self.step_preview(-1),
                VK_RIGHT | VK_DOWN => self.step_preview(1),
                VK_PRIOR | VK_NEXT => {
                    if let Some(v) = &mut self.preview {
                        v.turn_page(if vk == VK_PRIOR.0 { -1 } else { 1 });
                    }
                }
                VK_F11 => {
                    if let Some(v) = &mut self.preview {
                        v.toggle_full();
                    }
                }
                VK_RETURN => {
                    if let Some(v) = self.preview.as_ref().filter(|v| !v.path.is_empty()) {
                        let path = v.path.clone();
                        self.close_preview();
                        if Path::new(&path).is_absolute() && Path::new(&path).exists() {
                            sys::open(&path, "");
                        }
                    }
                }
                _ => {}
            }
            return true;
        }
        if vk != VK_SPACE.0
            || !self.cfg.panel_preview
            || self.clip_press.is_some()
            || self.shelf_press.is_some()
        {
            return false;
        }
        let start = unsafe { GetMessageTime() } as u32;
        if self.page == Page::Shelf {
            let target = self.shelf_selection.first().copied().or(match self.hot {
                Some(Act::ShelfItem(i) | Act::ShelfPin(i) | Act::ShelfDel(i)) => Some(i),
                _ => None,
            });
            if let Some(i) = target {
                self.show_shelf_file(i);
            }
        } else if self.page == Page::Clipboard {
            if let Some(Act::ClipItem(i) | Act::PicturePreview(i)) = self.hot {
                self.preview_picture(i);
            }
        }
        if self.preview.is_some() {
            self.preview_hold = Some(start);
        }
        self.preview.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_tap_and_hold_use_message_time_even_when_decoding_is_slow() {
        assert!(!released_after_hold(400, 1149));
        assert!(released_after_hold(400, 1150));
        assert!(!released_after_hold(u32::MAX - 30, 40));
        assert!(released_after_hold(u32::MAX - 30, 1000));
    }
}
