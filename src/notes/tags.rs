//! Tags belong to notes. The sidebar and completion menu are derived views.
use super::*;
use crate::gfx::name_color;
use crate::ui::T1;

const ITEM: f32 = 31.;
pub(super) struct Choice {
    name: String,
    create: bool,
}

impl Window {
    pub(super) fn tags_changed(&mut self, idx: usize) {
        if idx == self.book.selected {
            self.book.reveal();
            self.resize();
        }
        self.refresh_groups();
        self.filter(idx == self.book.selected);
        self.commit();
    }

    pub(super) fn transfer(&mut self, idx: usize, group: usize, copy: bool) {
        if !self.tree() {
            return;
        }
        if idx != self.book.selected {
            self.action(Action::Select(idx));
            if self.book.selected != idx {
                return;
            }
        }
        let Some(from) = self.book.opened.as_ref() else {
            return;
        };
        let Some(to) = self.groups.get(group).map(|g| &g.name) else {
            return;
        };
        if to == from || to.is_empty() {
            return;
        }
        let Some(note) = self.book.notes.get_mut(idx) else {
            return;
        };
        if !note.belongs(from) {
            return;
        }
        if !copy {
            note.tags.retain(|t| t != from);
        }
        if !note.belongs(to) {
            note.tags.push(to.clone());
        }
        self.book.opened = Some(to.clone());
        self.tags_changed(idx);
    }

    pub(super) fn focus_tag(&mut self) {
        unsafe {
            let _ = SetFocus(Some(self.tag));
        }
        self.suggest();
    }

    pub(super) fn dismiss_tags(&mut self) {
        self.choices.clear();
        set_text(self.tag, "");
        unsafe {
            let _ = ShowWindow(self.popup, SW_HIDE);
        }
        self.redraw();
    }

    pub(super) fn suggest(&mut self) {
        let input = text(self.tag);
        let name = book::clean_tag(&input);
        let key = name.to_lowercase();
        let matches = crate::shelf::name_matcher(name);
        let mut existing = false;
        self.choice = 0;
        self.first_choice = 0;
        self.choices.clear();
        let note = self.book.current();
        for g in &self.groups {
            if g.name.is_empty() {
                continue;
            }
            let exact = g.name.to_lowercase() == key;
            existing |= exact;
            if matches(&g.name) && !note.belongs(&g.name) {
                self.choices.push(Choice {
                    name: g.name.clone(),
                    create: false,
                });
                if exact {
                    let last = self.choices.len() - 1;
                    self.choices.swap(0, last);
                }
            }
        }
        if matches!(name, "全部笔记" | "未分类") {
            self.choices.clear();
            self.feedback("该名称已保留");
        } else if existing && note.tags.iter().any(|t| t.to_lowercase() == key) {
            self.choices.clear();
            self.feedback("已添加此标签");
        } else if !existing && !name.is_empty() {
            self.choices.push(Choice {
                name: name.to_owned(),
                create: true,
            });
        }
        self.place_choices();
        self.redraw();
    }

    fn visible_choices(&self) -> usize {
        let (_, ph) = self.size();
        let room = ph as f32 / self.scale - self.tag_layout().input.y - 45.;
        ((room / ITEM) as usize).clamp(1, 7).min(self.choices.len())
    }

    pub(super) fn place_choices(&mut self) {
        self.scroll_choices();
        unsafe {
            if self.choices.is_empty() {
                let _ = ShowWindow(self.popup, SW_HIDE);
                return;
            }
            let input = self.tag_layout().input;
            let px = |v: f32| (v * self.scale).round() as i32;
            let _ = SetWindowPos(
                self.popup,
                Some(HWND_TOP),
                px(input.x).min(self.size().0 - px(252.)),
                px(input.y + 30.),
                px(220.),
                px(self.visible_choices() as f32 * ITEM + 10.),
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(self.popup), None, false);
        }
    }

    fn scroll_choices(&mut self) {
        self.first_choice = self.first_choice.clamp(
            (self.choice + 1).saturating_sub(self.visible_choices().max(1)),
            self.choice,
        );
    }

    fn accept(&mut self) {
        if let Some(choice) = self.choices.get(self.choice) {
            let idx = self.book.selected;
            self.book.notes[idx].tags.push(choice.name.clone());
            if self.book.tree && choice.create {
                self.book.opened = Some(choice.name.clone());
            }
            self.dismiss_tags();
            self.tags_changed(idx);
            self.focus_tag();
        }
    }

    pub(super) fn tag_key(&mut self, key: VIRTUAL_KEY) -> bool {
        match key {
            VK_ESCAPE => {
                self.dismiss_tags();
                unsafe {
                    let _ = SetFocus(Some(self.body));
                }
            }
            VK_RETURN => self.accept(),
            VK_UP | VK_DOWN if !self.choices.is_empty() => {
                let n = self.choices.len();
                self.choice = (self.choice + if key == VK_UP { n - 1 } else { 1 }) % n;
                self.scroll_choices();
                unsafe {
                    let _ = InvalidateRect(Some(self.popup), None, false);
                }
            }
            _ => return false,
        }
        true
    }

    fn paint_choices(&self, dc: HDC) {
        let rows = self.visible_choices();
        if rows == 0 {
            return;
        }
        let h = rows as f32 * ITEM + 10.;
        let (pw, ph) = (
            (220. * self.scale).round() as i32,
            (h * self.scale).round() as i32,
        );
        let Ok(g) = Gfx::new(pw, ph, self.scale) else {
            return;
        };
        if g.begin(pw, ph).is_err() {
            return;
        }
        g.fill_rrect(Rect::new(0., 0., 220., h), 0., Color::rgb(28, 31, 37));
        let panel = Rect::new(0.5, 0.5, 219., h - 1.);
        g.fill_rrect(panel, 9., Color::rgb(36, 40, 48));
        g.stroke_rrect(panel, 9., Color::white(0.16), 1.);
        let start = self.first_choice;
        for (j, c) in self.choices.iter().skip(start).take(rows).enumerate() {
            let r = Rect::new(5., 5. + j as f32 * ITEM, 210., ITEM);
            if start + j == self.choice {
                g.fill_rrect(r, 6., Color::rgb(43, 69, 103));
            }
            let accent = if c.create {
                Color::rgb(116, 178, 255)
            } else {
                name_color(&c.name)
            };
            g.text(
                if c.create { "＋" } else { "#" },
                Rect::new(9., r.y, 24., r.h),
                &g.fonts.menu,
                accent,
                Align::Center,
            );
            let label = if c.create {
                format!("新建标签「{}」", c.name)
            } else {
                c.name.clone()
            };
            g.text(
                &label,
                Rect::new(37., r.y, 169., r.h),
                &g.fonts.body,
                if c.create { accent } else { T1 },
                Align::Left,
            );
        }
        if g.end().is_ok() {
            g.blit(dc, pw, ph);
        }
    }
}

pub(super) unsafe extern "system" fn popup_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            with_window(|w| w.paint_choices(dc));
            let _ = EndPaint(h, &ps);
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE => {
            with_window(|w| {
                let y = (lp.0 >> 16) as i16 as f32 / w.scale - 5.;
                let rows = w.visible_choices();
                if y >= 0. && y < rows as f32 * ITEM {
                    let idx = w.first_choice + (y / ITEM) as usize;
                    if m == WM_LBUTTONDOWN {
                        w.choice = idx;
                        w.accept();
                    } else if idx != w.choice {
                        w.choice = idx;
                        let _ = InvalidateRect(Some(h), None, false);
                    }
                }
            });
        }
        WM_MOUSEWHEEL => {
            with_window(|w| w.tag_key(if (wp.0 >> 16) as i16 > 0 { VK_UP } else { VK_DOWN }));
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

unsafe fn menu(h: HWND, pt: POINT, labels: &[String]) -> usize {
    let Ok(menu) = CreatePopupMenu() else { return 0 };
    for (i, label) in labels.iter().enumerate() {
        let _ = AppendMenuW(menu, MF_STRING, i + 1, &HSTRING::from(label.replace('&', "&&")));
    }
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, None, h, None);
    let _ = DestroyMenu(menu);
    id.0 as usize
}

pub(super) unsafe fn overflow(h: HWND) {
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let Some(labels) = with_window(|w| {
        w.book
            .current()
            .tags
            .iter()
            .map(|t| format!("移除  #{t}"))
            .collect::<Vec<_>>()
    }) else {
        return;
    };
    if let Some(i) = menu(h, pt, &labels).checked_sub(1) {
        perform(h, Action::Remove(i));
    }
}

pub(super) unsafe fn context_menu(h: HWND, mut pt: POINT) {
    let Some((action, labels)) = with_window(|w| {
        let a = w.hit(pt)?;
        let items = match a {
            Action::Group(_) => vec!["在此新建笔记".into(), "全部折叠".into()],
            Action::Select(i) => {
                let n = w.book.notes.get(i)?;
                let mut items = vec![
                    "设置标签".into(),
                    if n.pinned { "取消置顶" } else { "置顶笔记" }.into(),
                    "笔记属性".into(),
                ];
                if w.tree() && w.book.opened.as_ref().is_some_and(|t| !t.is_empty()) {
                    items.push("移除此标签".into());
                }
                items
            }
            _ => return None,
        };
        Some((a, items))
    })
    .flatten() else {
        return;
    };
    let _ = ClientToScreen(h, &mut pt);
    let id = menu(h, pt, &labels);
    with_window(|w| match (action, id) {
        (Action::Group(i), 1) => {
            w.book.opened = w.groups.get(i).map(|g| g.name.clone());
            w.action(Action::New);
        }
        (Action::Group(_), 2) => {
            w.book.opened = None;
            w.filter(false);
            w.schedule();
        }
        (Action::Select(i), 1) => {
            w.action(action);
            if w.book.selected == i {
                w.focus_tag();
            }
        }
        (Action::Select(i), 2) => w.toggle_pin(i),
        (Action::Select(i), 3) => w.properties(i),
        (Action::Select(i), 4) => {
            w.book.notes[i].tags.retain(|t| Some(t) != w.book.opened.as_ref());
            w.tags_changed(i);
        }
        _ => {}
    });
}
