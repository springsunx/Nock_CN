//! Tags belong to notes. The sidebar and completion menu are derived views.
use super::*;
use crate::gfx::{name_color, NAME_COLORS};
use crate::ui::T1;

const ITEM: f32 = 31.;
pub(super) struct Choice {
    name: String,
    create: bool,
}

const EDIT_HEIGHT: f32 = 142.;
const AUTO: Rect = Rect::new(8., 71., 41., 25.);
const CANCEL: Rect = Rect::new(9., 107., 96., 27.);
const APPLY: Rect = Rect::new(114., 107., 96., 27.);

enum Change<'a> {
    Invalid(&'static str),
    Rename,
    Merge(&'a str),
}

enum Submit {
    Cancel,
    Enter,
    Click,
}

pub(super) struct Edit {
    source: Action,
    original: String,
    color: Option<u8>,
    count: usize,
}

fn edit_origin(anchor: Rect, width: f32, height: f32) -> (f32, f32) {
    const GAP: f32 = 5.;
    const EDGE: f32 = 8.;
    let right = (width - 220. - EDGE).max(EDGE);
    let bottom = (height - EDIT_HEIGHT - EDGE).max(EDGE);
    let x = anchor.x.clamp(EDGE, right);
    let below = anchor.y + anchor.h + GAP;
    let above = anchor.y - GAP - EDIT_HEIGHT;
    if below <= bottom {
        return (x, below);
    }
    if above >= EDGE {
        return (x, above);
    }
    // A short window may have no room above or below a middle row.
    let side = anchor.x + anchor.w + GAP;
    let x = if side <= right {
        side
    } else if anchor.x >= EDGE + 220. + GAP {
        anchor.x - 220. - GAP
    } else {
        x
    };
    (x, (anchor.cy() - EDIT_HEIGHT / 2.).clamp(EDGE, bottom))
}

fn swatch(i: usize) -> Rect {
    Rect::new(55. + i as f32 * 26., 72., 23., 23.)
}

impl Window {
    pub(super) fn edit_tag(&mut self, source: Action) {
        let group = match source {
            Action::Group(i) => self.groups.get(i),
            Action::Chip(i) | Action::Remove(i) => self
                .book
                .current()
                .tags
                .get(i)
                .and_then(|name| self.groups.iter().find(|g| &g.name == name)),
            _ => None,
        };
        let Some(g) = group.filter(|g| !g.name.is_empty()) else {
            return;
        };
        self.tag_edit = Some(Edit {
            source,
            original: g.name.clone(),
            color: self.book.colors.get(&g.name).copied(),
            count: g.count,
        });
        self.choices.clear();
        set_text(self.rename, &g.name);
        self.place_choices();
        if self.tag_edit.is_some() {
            unsafe {
                let _ = SetFocus(Some(self.rename));
            }
            send(self.rename, EM_SETSEL, 0, -1);
        }
    }

    fn change(&self, old: &str, name: &str) -> Change<'_> {
        if name.is_empty() {
            return Change::Invalid("请输入标签名称");
        }
        if matches!(name, "全部笔记" | "未分类") {
            return Change::Invalid("该名称已保留");
        }
        let key = name.to_lowercase();
        match self
            .groups
            .iter()
            .find(|g| g.name != old && g.name.to_lowercase() == key)
        {
            Some(g) => Change::Merge(&g.name),
            None => Change::Rename,
        }
    }

    fn finish_edit(&mut self, submit: Submit) {
        let Some(edit) = &self.tag_edit else {
            return;
        };
        let save = !matches!(submit, Submit::Cancel);
        if save {
            let input = text(self.rename);
            let name = book::clean_tag(&input);
            match self.change(&edit.original, name) {
                Change::Invalid(_) => return,
                Change::Merge(target) => {
                    // Enter and Ctrl+S must never silently merge two groups.
                    if !matches!(submit, Submit::Click) {
                        return;
                    }
                    let target = target.to_owned();
                    let color = self.book.colors.get(&target).copied();
                    self.book.edit_tag(&edit.original, &target, color);
                }
                Change::Rename => self.book.edit_tag(&edit.original, name, edit.color),
            }
        }
        self.dismiss_tags();
        unsafe {
            let _ = SetFocus(Some(self.editor_target()));
        }
        if save {
            self.refresh_groups();
            self.resize();
            self.filter(false);
            self.commit();
        }
    }

    fn edit_click(&mut self, x: f32, y: f32) {
        if APPLY.contains(x, y) {
            return self.finish_edit(Submit::Click);
        }
        if CANCEL.contains(x, y) {
            return self.finish_edit(Submit::Cancel);
        }
        let Some(edit) = &self.tag_edit else {
            return;
        };
        if matches!(
            self.change(&edit.original, book::clean_tag(&text(self.rename))),
            Change::Merge(_)
        ) {
            return;
        }
        let edit = self.tag_edit.as_mut().unwrap();
        if AUTO.contains(x, y) {
            edit.color = None;
        } else if let Some(i) = (0..NAME_COLORS.len()).find(|&i| swatch(i).contains(x, y)) {
            edit.color = Some(i as u8);
        }
        unsafe {
            let _ = InvalidateRect(Some(self.popup), None, false);
        }
    }

    fn paint_edit(&self, g: &Gfx, edit: &Edit) {
        let input = text(self.rename);
        let name = book::clean_tag(&input);
        let change = self.change(&edit.original, name);
        let title = format!("编辑标签  ·  共 {} 篇笔记", edit.count);
        let warning = Color::rgb(255, 190, 119);
        let (label, color) = match change {
            Change::Invalid(reason) => (reason, Color::rgb(255, 149, 149)),
            Change::Rename => (title.as_str(), T1),
            Change::Merge(_) => ("标签已存在，合并后自动去重", warning),
        };
        g.text(
            label,
            Rect::new(11., 5., 198., 25.),
            &g.fonts.tab,
            color,
            Align::Left,
        );
        let field = Rect::new(9., 32., 201., 30.);
        g.fill_rrect(field, 6., Color::rgb(28, 31, 37));
        g.stroke_rrect(field, 6., Color::rgb(86, 141, 208), 1.);
        if let Change::Merge(target) = change {
            g.text(
                &format!("合并到  #{target}"),
                Rect::new(11., 67., 198., 28.),
                &g.fonts.body,
                self.book.tag_color(target),
                Align::Left,
            );
        } else {
            let accent = name_color(name);
            if edit.color.is_none() {
                g.fill_rrect(AUTO, 6., accent.fade(0.16));
            }
            g.text("自动", AUTO, &g.fonts.tab, accent, Align::Center);
            for (i, c) in NAME_COLORS.iter().enumerate() {
                let r = swatch(i);
                if edit.color == Some(i as u8) {
                    g.stroke_rrect(r, 11.5, *c, 1.5);
                }
                g.fill_rrect(Rect::new(r.x + 4., r.y + 4., 15., 15.), 7.5, *c);
            }
        }
        let enabled = !matches!(change, Change::Invalid(_));
        let merge = matches!(change, Change::Merge(_));
        g.fill_rrect(CANCEL, 6., Color::white(0.07));
        g.text("取消", CANCEL, &g.fonts.tab, T1, Align::Center);
        g.fill_rrect(
            APPLY,
            6.,
            if merge {
                Color::rgb(141, 82, 30)
            } else if enabled {
                Color::rgb(46, 96, 161)
            } else {
                Color::white(0.04)
            },
        );
        g.text(
            if merge { "合并" } else { "保存" },
            APPLY,
            &g.fonts.tab,
            T1.fade(if enabled { 1. } else { 0.4 }),
            Align::Center,
        );
    }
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
        self.tag_edit = None;
        self.choices.clear();
        set_text(self.tag, "");
        unsafe {
            let _ = ShowWindow(self.rename, SW_HIDE);
            let _ = ShowWindow(self.popup, SW_HIDE);
        }
        self.redraw();
    }

    pub(super) fn suggest(&mut self) {
        if self.tag_edit.is_some() {
            return;
        }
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

    fn popup_height(&self) -> f32 {
        if self.tag_edit.is_some() {
            EDIT_HEIGHT
        } else {
            self.visible_choices() as f32 * ITEM + 10.
        }
    }

    pub(super) fn place_choices(&mut self) {
        self.scroll_choices();
        unsafe {
            if self.choices.is_empty() && self.tag_edit.is_none() {
                let _ = ShowWindow(self.popup, SW_HIDE);
                return;
            }
            let px = |v: f32| (v * self.scale).round() as i32;
            let (pw, ph) = self.size();
            let (left, top) = if let Some(edit) = &self.tag_edit {
                let Some(anchor) = self.tag_anchor(edit.source) else {
                    self.dismiss_tags();
                    let _ = SetFocus(Some(self.editor_target()));
                    return;
                };
                let (x, y) = edit_origin(anchor, pw as f32 / self.scale, ph as f32 / self.scale);
                let _ = SetWindowPos(
                    self.rename,
                    None,
                    px(16.),
                    px(37.),
                    px(187.),
                    px(21.),
                    SWP_NOZORDER | SWP_SHOWWINDOW | SWP_NOACTIVATE,
                );
                (px(x), px(y))
            } else {
                let input = self.tag_layout().input;
                (px(input.x).min(pw - px(252.)), px(input.y + 30.))
            };
            let _ = SetWindowPos(
                self.popup,
                Some(HWND_TOP),
                left,
                top,
                px(220.),
                px(self.popup_height()),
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
        if self.tag_edit.is_some() {
            if key == VK_RETURN || key == VK_ESCAPE {
                self.finish_edit(if key == VK_RETURN {
                    Submit::Enter
                } else {
                    Submit::Cancel
                });
                return true;
            }
            return false;
        }
        match key {
            VK_ESCAPE => {
                self.dismiss_tags();
                unsafe {
                    let _ = SetFocus(Some(self.editor_target()));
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
        if rows == 0 && self.tag_edit.is_none() {
            return;
        }
        let h = self.popup_height();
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
        if let Some(edit) = &self.tag_edit {
            self.paint_edit(&g, edit);
        }
        let start = self.first_choice;
        for (j, c) in self.choices.iter().skip(start).take(rows).enumerate() {
            let r = Rect::new(5., 5. + j as f32 * ITEM, 210., ITEM);
            if start + j == self.choice {
                g.fill_rrect(r, 6., Color::rgb(43, 69, 103));
            }
            let accent = if c.create {
                Color::rgb(116, 178, 255)
            } else {
                self.book.tag_color(&c.name)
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
                if c.create || self.book.colors.contains_key(&c.name) {
                    accent
                } else {
                    T1
                },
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
        WM_COMMAND if wp.0 as u16 as i32 == RENAME => match (wp.0 >> 16) as u32 {
            EN_CHANGE => {
                let _ = InvalidateRect(Some(h), None, false);
            }
            EN_KILLFOCUS => {
                with_window(|w| w.dismiss_tags());
            }
            _ => {}
        },
        WM_CTLCOLOREDIT => {
            let dc = HDC(wp.0 as _);
            let bg = COLORREF(0x00251f1c);
            SetTextColor(dc, COLORREF(0x00f6f3f1));
            SetBkColor(dc, bg);
            SetDCBrushColor(dc, bg);
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            with_window(|w| w.paint_choices(dc));
            let _ = EndPaint(h, &ps);
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE => {
            with_window(|w| {
                let y = (lp.0 >> 16) as i16 as f32 / w.scale;
                if w.tag_edit.is_some() {
                    if m == WM_LBUTTONDOWN {
                        w.edit_click(lp.0 as i16 as f32 / w.scale, y);
                    }
                    return;
                }
                let y = y - 5.;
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
            Action::Group(i) => {
                let mut items = vec!["在此新建笔记".into(), "全部折叠".into()];
                if !w.groups.get(i)?.name.is_empty() {
                    items.push("编辑标签…".into());
                }
                items
            }
            Action::Chip(_) | Action::Remove(_) => vec!["编辑标签…".into()],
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
        (Action::Group(_), 3) | (Action::Chip(_) | Action::Remove(_), 1) => w.edit_tag(action),
        (Action::Group(i), 1) => {
            w.book.opened = w.groups.get(i).map(|g| g.name.clone());
            w.action(Action::New);
        }
        (Action::Group(_), 2) => {
            w.book.opened = None;
            w.filter(false);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_stays_near_tag_and_inside_client_edges() {
        for scale in [1., 1.25, 1.5, 2.] {
            let (width, height) = (1080. / scale, 640. / scale);
            for anchor in [
                Rect::new(width - 110., 105., 76., 25.),
                Rect::new(15., height - 48., 184., 29.),
                Rect::new(15., height / 2. - 14., 184., 29.),
            ] {
                let (x, y) = edit_origin(anchor, width, height);
                assert!(x >= 0. && y >= 0. && x + 220. <= width && y + EDIT_HEIGHT <= height);
                assert!(y >= anchor.y + anchor.h || y + EDIT_HEIGHT <= anchor.y || x >= anchor.x + anchor.w);
            }
        }
    }
}
