use super::*;
use crate::ui::{MUTED, SECONDARY, T1};

const BLUE: Color = Color::rgb(116, 178, 255);
const CARD: Color = Color::rgb(28, 31, 37);
const FIELD: Color = Color::rgb(34, 38, 45);
const LIST_Y: f32 = 94.;
const LIST_MIN: f32 = 184.;
const EDITOR_MIN: f32 = 280.;
const GUTTERS: f32 = 45.; // outer margins and the gap between panes

/// Shared by the notch, title bar and every note row.
pub(crate) fn draw_icon(g: &Gfx, r: Rect, size: f32, opacity: f32) {
    let color = BLUE.fade(opacity);
    let k = size / 24.;
    let (x, y) = (r.cx() - size / 2., r.cy() - size / 2.);
    let point = |a: f32, b: f32| (x + a * k, y + b * k);
    let rect = |a: f32, b: f32, w: f32, h: f32| Rect::new(x + a * k, y + b * k, w * k, h * k);
    let weight = 1.8 * k;
    let outline = || g.stroke_rrect(rect(3., 3., 18., 18.), 3. * k, color, weight);
    g.clipped(rect(0., 0., 24., 14.), outline);
    g.clipped(rect(0., 14., 14., 10.), outline);
    g.line(point(13.5, 21.5), point(21.5, 13.5), weight, color);
    g.clipped(rect(12., 12., 9., 9.), || {
        g.stroke_rrect(rect(14., 14., 11., 11.), 2. * k, color, weight)
    });
    g.line(point(7., 8.), point(17., 8.), weight, color);
    g.line(point(7., 12.), point(11., 12.), weight, color);
}

pub(super) struct TagsLayout {
    chips: Vec<Rect>,
    more: Option<Rect>,
    pub input: Rect,
}
fn search_box(w: f32) -> Rect {
    let width = (w - 360.).clamp(160., 314.);
    Rect::new((w - width) / 2., 8., width, 31.)
}

impl Window {
    pub(super) fn size(&self) -> (i32, i32) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.h, &mut r);
        }
        (r.right, r.bottom)
    }

    fn limit_list_width(&self, width: f32) -> f32 {
        let available = self.size().0 as f32 / self.scale - GUTTERS - EDITOR_MIN;
        width.clamp(LIST_MIN, available.max(LIST_MIN))
    }

    pub(super) fn editor_x(&self) -> f32 {
        if self.wide {
            15.
        } else {
            let width = self.book.list_width.map_or_else(
                || ((self.size().0 as f32 / self.scale - 30.) * 0.305).min(290.),
                |width| width as f32,
            );
            self.limit_list_width(width) + 30.
        }
    }

    fn splitter(&self) -> Rect {
        Rect::new(
            self.editor_x() - 9.,
            50.,
            9.,
            self.size().1 as f32 / self.scale - 65.,
        )
    }

    pub(super) fn drag_splitter(&mut self, x: i32) {
        let width = self.limit_list_width(x as f32 / self.scale - self.split_offset);
        if !self.wide && (width - (self.editor_x() - 30.)).abs() >= 0.5 {
            self.book.list_width = Some(width.round() as i32);
            self.resize();
            self.schedule();
        }
    }

    fn row_height(&self) -> f32 {
        if self.searching {
            60.
        } else if self.tree() {
            31.
        } else {
            40.
        }
    }

    pub(super) fn tag_layout(&self) -> TagsLayout {
        let left = self.editor_x() + 20.;
        let right = self.size().0 as f32 / self.scale - 35.;
        let (mut x, mut y) = (left, 105.);
        let mut chips = Vec::new();
        let mut more = None;
        let tags = &self.book.current().tags;
        for (i, name) in tags.iter().enumerate() {
            let width = (name
                .chars()
                .map(|c| if c.is_ascii() { 8. } else { 13. })
                .sum::<f32>()
                + 42.)
                .min(162.);
            if x + width > right {
                x = left;
                y += 31.;
            }
            if y >= 136. && x + width + if i + 1 < tags.len() { 142. } else { 94. } > right {
                more = Some(Rect::new(x, y, 44., 25.));
                x += 50.;
                break;
            }
            chips.push(Rect::new(x, y, width, 25.));
            x += width + 6.;
        }
        if right - x < 86. {
            x = left;
            y += 31.;
        }
        TagsLayout {
            chips,
            more,
            input: Rect::new(x, y, (right - x).clamp(84., 165.), 25.),
        }
    }

    pub(super) fn rows(&self) -> usize {
        (((self.size().1 as f32 / self.scale - LIST_Y - 10.) / self.row_height()) as usize).max(1)
    }
    pub(super) fn scroll_to(&mut self, y: i32) {
        let h = self.size().1 as f32 / self.scale - LIST_Y - 16.;
        self.scroll = (((y as f32 / self.scale - LIST_Y) / h * self.order.len() as f32) as usize)
            .saturating_sub(self.rows() / 2)
            .min(self.order.len().saturating_sub(self.rows()));
        self.redraw();
    }
    pub(super) fn hit(&self, p: POINT) -> Option<Action> {
        if !self.wide
            && self
                .splitter()
                .contains(p.x as f32 / self.scale, p.y as f32 / self.scale)
        {
            return Some(Action::Splitter);
        }
        self.hits
            .iter()
            .find(|(r, _)| r.contains(p.x as f32 / self.scale, p.y as f32 / self.scale))
            .map(|(_, a)| *a)
    }
    pub(super) fn non_client(&self, p: POINT) -> u32 {
        let (w, h) = self.size();
        let b = (6. * self.scale).round() as i32;
        if !unsafe { IsZoomed(self.h) }.as_bool() {
            match (p.x < b, p.x >= w - b, p.y < b, p.y >= h - b) {
                (true, _, true, _) => return HTTOPLEFT,
                (_, true, true, _) => return HTTOPRIGHT,
                (true, _, _, true) => return HTBOTTOMLEFT,
                (_, true, _, true) => return HTBOTTOMRIGHT,
                (true, _, _, _) => return HTLEFT,
                (_, true, _, _) => return HTRIGHT,
                (_, _, true, _) => return HTTOP,
                (_, _, _, true) => return HTBOTTOM,
                _ => {}
            }
        }
        if (p.y as f32) < 46. * self.scale
            && !search_box(w as f32 / self.scale).contains(p.x as f32 / self.scale, p.y as f32 / self.scale)
            && self.hit(p).is_none()
        {
            HTCAPTION
        } else {
            HTCLIENT
        }
    }

    pub(super) fn resize(&mut self) {
        let (pw, ph) = self.size();
        if pw <= 0 || ph <= 0 {
            return;
        }
        unsafe {
            if GetFocus() == self.info {
                let _ = SetFocus(Some(self.body));
            }
            let scale = (GetDpiForWindow(self.h) as f32 / 96.).max(1.);
            if scale != self.scale {
                self.scale = scale;
                self.surface = None;
                let mut fonts = Vec::new();
                for (h, px, weight) in [
                    (self.title, 19., 600),
                    (self.body, 15., 400),
                    (self.search, 13., 400),
                    (self.tag, 13., 400),
                ] {
                    let mut lf = LOGFONTW {
                        lfHeight: -(px * scale).round() as i32,
                        lfWeight: weight,
                        lfCharSet: DEFAULT_CHARSET,
                        ..Default::default()
                    };
                    for (dst, c) in lf.lfFaceName.iter_mut().zip("Microsoft YaHei UI".encode_utf16()) {
                        *dst = c;
                    }
                    let font = CreateFontIndirectW(&lf);
                    send(h, WM_SETFONT, font.0 as usize, 0);
                    let _ = InvalidateRect(Some(h), None, true);
                    fonts.push(font);
                }
                for old in self.fonts.drain(..) {
                    let _ = DeleteObject(old.into());
                }
                self.fonts = fonts;
            }
            let (w, h) = (pw as f32 / scale, ph as f32 / scale);
            let x = self.editor_x();
            let px = |v: f32| (v * scale).round() as i32;
            let mut origin = POINT::default();
            let mapped = ClientToScreen(self.h, &mut origin).as_bool();
            let place = |hwnd: HWND, r: Rect| {
                let (left, top) = (px(r.x), px(r.y));
                let (width, height) = (px(r.w.max(1.)), px(r.h.max(1.)));
                let mut old = RECT::default();
                if mapped
                    && GetWindowRect(hwnd, &mut old).is_ok()
                    && old.left == origin.x + left
                    && old.top == origin.y + top
                    && old.right - old.left == width
                    && old.bottom - old.top == height
                {
                    return;
                }
                // Do not expose intermediate layouts or copy stale lines while
                // the multiline edit is rewrapping. Paint after all fields move.
                if SetWindowPos(
                    hwnd,
                    None,
                    left,
                    top,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOREDRAW | SWP_NOCOPYBITS,
                )
                .is_ok()
                {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
            };
            place(self.title, Rect::new(x + 20., 68., w - x - 159., 30.));
            let input = self.tag_layout().input;
            place(
                self.tag,
                Rect::new(input.x + 5., input.y + 3., input.w - 10., 21.),
            );
            let start = input.y + 55.;
            place(self.body, Rect::new(x + 20., start, w - x - 55., h - start - 71.));
            let r = search_box(w);
            place(
                self.search,
                Rect::new(
                    r.x + 31.,
                    r.y + 6.,
                    r.w - if self.searching { 61. } else { 80. },
                    21.,
                ),
            );
            self.place_choices();
        }
        self.hits.clear();
        self.scroll = self.scroll.min(self.order.len().saturating_sub(self.rows()));
        self.redraw();
    }

    pub(super) fn paint(&mut self, dc: HDC) {
        let (pw, ph) = self.size();
        if pw <= 0 || ph <= 0 {
            return;
        }
        // Reuse the back buffer during live resizing. Release it on hide.
        if !self
            .surface
            .as_ref()
            .is_some_and(|(x, y, _)| *x >= pw && *y >= ph)
        {
            let (x, y) = ((pw + 127) & !127, (ph + 127) & !127);
            let Ok(g) = Gfx::new(x, y, self.scale) else {
                return;
            };
            self.surface = Some((x, y, g));
        }
        let g = &self.surface.as_ref().unwrap().2;
        if g.begin(pw, ph).is_err() {
            return;
        }
        let (w, h) = (pw as f32 / self.scale, ph as f32 / self.scale);
        let x = self.editor_x();
        let f = &g.fonts;
        let mut hits = Vec::new();
        let mut button = |a: Action, r: Rect, glyph: char, on: bool| {
            let hot = self.hot == Some(a);
            let danger = matches!(a, Action::Close | Action::Delete);
            if hot {
                g.fill_rrect(
                    r,
                    7.,
                    if danger {
                        Color::rgb(151, 51, 58)
                    } else {
                        Color::white(0.1)
                    },
                );
            }
            g.icon(
                glyph,
                r,
                &f.icon16,
                if hot {
                    T1
                } else if on {
                    BLUE
                } else {
                    SECONDARY
                },
            );
            hits.push((r, a));
        };
        g.fill_rrect(Rect::new(0., 0., w, h), 0., Color::rgb(18, 20, 24));
        draw_icon(g, Rect::new(14., 0., 24., 46.), 18., 1.);
        g.text("笔记", Rect::new(45., 0., 40., 46.), &f.menu, T1, Align::Left);
        g.text("Nock", Rect::new(84., 0., 70., 46.), &f.tab, MUTED, Align::Left);
        let top = unsafe { GetWindowLongPtrW(self.h, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
        let max = unsafe { IsZoomed(self.h) }.as_bool();
        for (i, (a, c, on)) in [
            (Action::Close, '\u{E8BB}', false),
            (Action::Max, if max { '\u{E923}' } else { '\u{E922}' }, false),
            (Action::Min, '\u{E921}', false),
            (Action::Top, '\u{E718}', top),
        ]
        .into_iter()
        .enumerate()
        {
            button(a, Rect::new(w - 47. - i as f32 * 42., 6., 40., 34.), c, on);
        }

        let sr = search_box(w);
        g.fill_rrect(sr, 9., FIELD);
        let focus = unsafe { GetFocus() };
        g.stroke_rrect(
            sr,
            9.,
            if focus == self.search {
                BLUE.fade(0.65)
            } else {
                Color::white(0.07)
            },
            1.,
        );
        g.icon(
            '\u{E721}',
            Rect::new(sr.x + 6., sr.y, 23., sr.h),
            &f.icon14,
            SECONDARY,
        );
        let right = sr.x + sr.w;
        if self.searching {
            button(
                Action::Clear,
                Rect::new(right - 29., sr.y + 2., 27., 27.),
                '\u{E711}',
                false,
            );
        } else {
            let hint = Rect::new(right - 44., sr.y + 6., 37., 19.);
            g.stroke_rrect(hint, 5., Color::white(0.13), 1.);
            g.text("Ctrl F", hint, &f.small, SECONDARY, Align::Center);
        }
        g.fill_rrect(Rect::new(x, 50., w - x - 15., h - 65.), 12., CARD);
        let note = self.book.current();
        button(
            Action::Pin,
            Rect::new(w - 129., 66., 31., 32.),
            '\u{E718}',
            note.pinned,
        );
        button(Action::Copy, Rect::new(w - 94., 66., 31., 32.), '\u{E8C8}', false);
        button(
            Action::Wide,
            Rect::new(w - 59., 66., 31., 32.),
            if self.wide { '\u{E73F}' } else { '\u{E740}' },
            false,
        );
        button(
            Action::Properties,
            Rect::new(w - 94., h - 54., 31., 31.),
            '\u{E946}',
            focus == self.info,
        );
        button(
            Action::Delete,
            Rect::new(w - 59., h - 54., 31., 31.),
            '\u{E74D}',
            false,
        );
        hits.push((sr, Action::Search));
        let layout = self.tag_layout();
        for (i, &r) in layout.chips.iter().enumerate() {
            let tag = &note.tags[i];
            let color = crate::gfx::name_color(tag);
            g.fill_rrect(
                r,
                6.,
                color.fade(if self.hot == Some(Action::Chip(i)) {
                    0.22
                } else {
                    0.115
                }),
            );
            g.text(
                &format!("#{tag}"),
                Rect::new(r.x + 8., r.y, r.w - 30., r.h),
                &f.tab,
                color,
                Align::Left,
            );
            let remove = Rect::new(r.x + r.w - 23., r.y, 23., r.h);
            if self.hot == Some(Action::Remove(i)) {
                g.fill_rrect(remove, 6., Color::white(0.1));
            }
            g.text("×", remove, &f.menu, color, Align::Center);
            hits.push((remove, Action::Remove(i)));
            hits.push((r, Action::Chip(i)));
        }
        if let Some(r) = layout.more {
            g.fill_rrect(r, 6., FIELD);
            g.text(
                &format!("+{}", note.tags.len() - layout.chips.len()),
                r,
                &f.tab,
                BLUE,
                Align::Center,
            );
            hits.push((r, Action::More));
        }
        if focus == self.tag {
            g.stroke_rrect(layout.input, 6., BLUE.fade(0.55), 1.);
        }
        hits.push((layout.input, Action::AddTag));
        for y in [layout.input.y + 38., h - 62.] {
            g.line((x + 20., y), (w - 34., y), 1., Color::white(0.07));
        }
        let hint = match self.hot {
            Some(Action::New) => Some("新建笔记  ·  Ctrl+N"),
            Some(Action::Clear) => Some("关闭搜索  ·  Esc"),
            Some(Action::Search) => Some("搜索笔记  ·  Ctrl+F"),
            Some(Action::Chip(_)) => Some("在标签分类中定位"),
            Some(Action::More) => Some("查看或移除标签"),
            Some(Action::Remove(_)) => Some("从这篇笔记移除标签"),
            Some(Action::Group(_)) if matches!(self.pressed, Some(Action::Select(_))) => {
                Some("拖动移动标签，按住 Ctrl 添加")
            }
            Some(Action::Pin) => Some(if note.pinned {
                "取消笔记置顶"
            } else {
                "置顶这条笔记"
            }),
            Some(Action::Top) => Some(if top {
                "取消窗口置顶"
            } else {
                "置顶笔记窗口"
            }),
            Some(Action::Wide) => Some(if self.wide { "显示列表" } else { "隐藏列表" }),
            Some(Action::Copy) => Some("复制整篇笔记"),
            Some(Action::Properties) => Some("笔记属性"),
            Some(Action::Delete) => Some("删除当前笔记"),
            _ => None,
        };
        let saved;
        let status = if self.failed {
            "保存失败，按 Ctrl+S 重试"
        } else if self.edited {
            "编辑中…"
        } else if self.writing() {
            "保存中…"
        } else if let Some(s) = self.feedback.or(hint) {
            s
        } else if note.modified == 0 {
            "新笔记"
        } else {
            let (now, offset) = crate::cal::now();
            let t = (note.modified / 1000) as i64 + offset;
            if t / 86400 == now / 86400 {
                saved = format!("已保存    {:02}:{:02}", t / 3600 % 24, t / 60 % 60);
                &saved
            } else {
                "已保存"
            }
        };
        let color = if self.failed {
            Color::rgb(255, 139, 139)
        } else {
            SECONDARY
        };
        g.icon(
            if self.failed {
                '\u{E7BA}'
            } else if self.edited || self.writing() {
                '\u{E895}'
            } else {
                '\u{E73E}'
            },
            Rect::new(x + 18., h - 61., 18., 45.),
            &f.icon14,
            color,
        );
        let mut status_width = w - x - 140.;
        if !self.failed && (hint.is_none() || self.hot == Some(Action::Properties)) {
            let count = format!("{} 字", self.characters);
            let width = g.text_width(&count, &f.tab).ceil() + 12.;
            if status_width - width >= g.text_width(status, &f.tab) + 8. {
                let r = Rect::new(w - 94. - width, h - 54., width, 31.);
                g.text(
                    &count,
                    r,
                    &f.tab,
                    if self.hot == Some(Action::Properties) {
                        BLUE
                    } else {
                        MUTED
                    },
                    Align::Center,
                );
                hits.push((r, Action::Properties));
                status_width -= width;
            }
        }
        g.text(
            status,
            Rect::new(x + 40., h - 61., status_width, 45.),
            &f.tab,
            color,
            Align::Left,
        );

        if !self.wide {
            let width = x - 30.;
            if self.searching {
                g.text(
                    &format!("搜索结果   {} 篇", self.order.len()),
                    Rect::new(24., 50., width - 60., 35.),
                    &f.body,
                    T1,
                    Align::Left,
                );
                let back = Rect::new(x - 62., 50., 47., 35.);
                g.text("返回", back, &f.body, BLUE, Align::Center);
                hits.push((back, Action::Clear));
            } else {
                let tabs = Rect::new(15., 50., width - 42., 35.);
                g.fill_rrect(tabs, 10., FIELD);
                let half = (tabs.w - 6.) / 2.;
                for (i, act, label) in [(0, Action::All, "全部笔记"), (1, Action::Tags, "标签分类")] {
                    let r = Rect::new(18. + half * i as f32, 53., half, 29.);
                    let on = self.book.tree == (i == 1);
                    if on {
                        g.fill_rrect(r, 8., Color::rgb(37, 60, 87));
                    } else if self.hot == Some(act) {
                        g.fill_rrect(r, 8., Color::white(0.05));
                    }
                    g.text(
                        label,
                        r,
                        &f.body,
                        if on { BLUE } else { SECONDARY },
                        Align::Center,
                    );
                    hits.push((r, act));
                }
                let add = Rect::new(x - 50., 50., 35., 35.);
                g.fill_rrect(
                    add,
                    10.,
                    if self.hot == Some(Action::New) {
                        Color::rgb(35, 50, 73)
                    } else {
                        FIELD
                    },
                );
                g.icon('\u{E710}', add, &f.icon16, BLUE);
                hits.push((add, Action::New));
            }
            let rows = self.rows();
            if self.order.is_empty() {
                g.text(
                    "没有匹配的笔记",
                    Rect::new(15., LIST_Y, x - 30., 44.),
                    &f.tab,
                    MUTED,
                    Align::Center,
                );
            }
            let row_h = self.row_height();
            for (slot, &row) in self.order.iter().skip(self.scroll).take(rows).enumerate() {
                let r = Rect::new(15., LIST_Y + slot as f32 * row_h, width, row_h - 2.);
                match row {
                    Row::Group(i) => {
                        let group = &self.groups[i];
                        let open = self.book.opened.as_ref() == Some(&group.name);
                        if self.hot == Some(Action::Group(i)) {
                            g.fill_rrect(r, 7., Color::white(0.07));
                        }
                        g.icon(
                            if open { '\u{E70D}' } else { '\u{E76C}' },
                            Rect::new(19., r.y, 17., r.h),
                            &f.icon14,
                            MUTED,
                        );
                        let empty = group.name.is_empty();
                        let color = if empty {
                            MUTED
                        } else {
                            crate::gfx::name_color(&group.name)
                        };
                        g.text(
                            "#",
                            Rect::new(40., r.y, 20., r.h),
                            &f.heading,
                            color,
                            Align::Center,
                        );
                        if empty {
                            g.line((43., r.y + 7.), (57., r.y + r.h - 7.), 1.5, color);
                        }
                        g.text(
                            if empty { "未分类" } else { &group.name },
                            Rect::new(66., r.y, r.w - 94., r.h),
                            &f.body,
                            T1,
                            Align::Left,
                        );
                        g.text(
                            &group.count.to_string(),
                            Rect::new(x - 56., r.y, 31., r.h),
                            &f.small,
                            SECONDARY,
                            Align::Right,
                        );
                        hits.push((r, Action::Group(i)));
                    }
                    Row::Note(i) => {
                        let n = &self.book.notes[i];
                        let selected = i == self.book.selected;
                        if selected {
                            g.fill_rrect(r, 8., Color::rgb(29, 50, 78));
                        } else if self.hot == Some(Action::Select(i)) {
                            g.fill_rrect(r, 8., Color::white(0.07));
                        }
                        let color = if selected { BLUE } else { SECONDARY };
                        let icon_x = if self.tree() {
                            g.line((28., r.y - 1.), (28., r.y + row_h - 1.), 1., Color::white(0.15));
                            48.
                        } else {
                            24.
                        };
                        let height = if self.searching { 33. } else { r.h };
                        draw_icon(g, Rect::new(icon_x, r.y, 20., height), 16., 1.);
                        let left = icon_x + 26.;
                        let header =
                            Rect::new(left, r.y, x - left - if n.pinned { 46. } else { 24. }, height);
                        if self.searching {
                            result(g, n, &self.query, header, color);
                        } else {
                            g.text(
                                &crate::app::ellipsize(n.label(), 80),
                                header,
                                &f.body,
                                color,
                                Align::Left,
                            );
                        }
                        if n.pinned {
                            g.icon('\u{E718}', Rect::new(x - 44., r.y, 22., height), &f.icon14, BLUE);
                        }
                        hits.push((r, Action::Select(i)));
                    }
                }
            }
            if self.order.len() > rows {
                let track = h - LIST_Y - 16.;
                let thumb = (track * rows as f32 / self.order.len() as f32).max(20.);
                let y = LIST_Y + (track - thumb) * self.scroll as f32 / (self.order.len() - rows) as f32;
                g.fill_rrect(Rect::new(x - 14., y, 3., thumb), 1.5, Color::white(0.27));
                hits.push((Rect::new(x - 15., LIST_Y, 6., track), Action::Scroll));
            }
            let divider = self.splitter();
            let active = self.hot == Some(Action::Splitter) || self.pressed == Some(Action::Splitter);
            let tint = if active { BLUE } else { Color::white(0.22) };
            g.fill_rrect(
                Rect::new(divider.cx() - 0.5, divider.y + 7., 1., divider.h - 14.),
                0.5,
                tint.fade(0.36),
            );
            g.fill_rrect(
                Rect::new(divider.cx() - 1.5, divider.cy() - 15., 3., 30.),
                1.5,
                tint,
            );
        }
        self.hits = hits;
        if g.end().is_ok() {
            g.blit(dc, pw, ph);
        }
    }
}

fn result(g: &Gfx, n: &book::Note, query: &str, r: Rect, color: Color) {
    let tag_only = query.starts_with(['#', '＃']);
    let key = book::clean_tag(query);
    let tag = n.tags.iter().find(|t| t.to_lowercase().contains(key));
    let detail = tag.map(|t| format!("#{t}"));
    let body = detail.as_deref().unwrap_or(&n.body);
    for (s, rect, font, c, needle) in [
        (
            n.label(),
            r,
            &g.fonts.body,
            color,
            if tag_only { "" } else { key },
        ),
        (
            body,
            Rect::new(r.x, r.y + 29., r.w, 23.),
            &g.fonts.tab,
            SECONDARY,
            key,
        ),
    ] {
        let Some(span) = book::find_text(s, needle) else {
            g.text(
                &crate::app::ellipsize(s.trim(), 60).replace(['\r', '\n'], " "),
                rect,
                font,
                c,
                Align::Left,
            );
            continue;
        };
        let before = &s[..span.start];
        let offset = before.char_indices().rev().nth(6).map_or(0, |(i, _)| i);
        let prefix = format!(
            "{}{}",
            if offset > 0 { "…" } else { "" },
            before[offset..].replace(['\r', '\n'], " ")
        );
        let found = &s[span.clone()];
        let after = crate::app::ellipsize(&s[span.end..], 60).replace(['\r', '\n'], " ");
        let start = rect.x + g.text_width(&prefix, font);
        let end = start + g.text_width(found, font);
        g.clipped(rect, || {
            g.text(&prefix, rect, font, c, Align::Left);
            g.fill_rrect(
                Rect::new(start, rect.cy() - 8., end - start, 16.),
                3.,
                Color::rgb(126, 85, 34),
            );
            g.text(
                found,
                Rect::new(start, rect.y, end - start + 2., rect.h),
                font,
                Color::rgb(255, 222, 150),
                Align::Left,
            );
            if end < rect.x + rect.w {
                g.text(
                    &after,
                    Rect::new(end, rect.y, rect.x + rect.w - end, rect.h),
                    font,
                    c,
                    Align::Left,
                );
            }
        });
    }
}

// The standard edit cue depends on visual styles. Draw our own when the
// field is idle so its hint remains legible in the dark editor.
pub(super) unsafe extern "system" fn edit_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    cue: usize,
) -> LRESULT {
    use windows::Win32::UI::Shell::DefSubclassProc;
    if matches!(id as i32, TITLE | BODY)
        && (msg == WM_PASTE || (msg == WM_CHAR && wp.0 == crate::text_input::PASTE_CHAR as usize))
    {
        if let Some(body) = with_window(|w| w.body) {
            if let Some(s) = sys::clipboard_text_with_limit(h, usize::MAX) {
                paste_text(h, body, &s);
                return LRESULT(0);
            }
        }
    }
    let result = DefSubclassProc(h, msg, wp, lp);
    if cue == 0 {
        return result;
    }
    if matches!(msg, WM_KILLFOCUS | WM_SETFOCUS) {
        let _ = InvalidateRect(Some(h), None, true);
    }
    if matches!(msg, WM_PAINT | WM_PRINTCLIENT) && GetFocus() != h && GetWindowTextLengthW(h) == 0 {
        let dc = if msg == WM_PRINTCLIENT {
            HDC(wp.0 as _)
        } else {
            GetDC(Some(h))
        };
        let mut rect = RECT::default();
        let _ = GetClientRect(h, &mut rect);
        let state = SaveDC(dc);
        let font = SendMessageW(h, WM_GETFONT, None, None);
        SelectObject(dc, HGDIOBJ(font.0 as _));
        SetTextColor(dc, COLORREF(0x00b5a799));
        SetBkMode(dc, TRANSPARENT);
        let mut label = PCWSTR(cue as _).as_wide().to_vec();
        DrawTextW(
            dc,
            &mut label,
            &mut rect,
            DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        let _ = RestoreDC(dc, state);
        if msg == WM_PAINT {
            ReleaseDC(Some(h), dc);
        }
    }
    result
}
