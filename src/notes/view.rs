use super::*;
const LIST_Y: f32 = 94.;
const LIST_MIN: f32 = 184.;
const EDITOR_MIN: f32 = 280.;
const GUTTERS: f32 = 45.; // outer margins and the gap between panes

/// Shared by the notch, title bar and every note row.
pub(crate) fn draw_icon(g: &Gfx, r: Rect, size: f32, opacity: f32) {
    note_icon(g, r, size, Color::rgb(116, 178, 255).fade(opacity));
}

pub(super) fn note_icon(g: &Gfx, r: Rect, size: f32, color: Color) {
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

#[derive(Default)]
pub(super) struct TagsLayout {
    chips: Vec<Rect>,
    more: Option<Rect>,
    pub input: Rect,
}
fn search_box(w: f32) -> Rect {
    let width = (w - 352.).clamp(180., 314.);
    // Centre the field until the five caption buttons need the space.
    Rect::new(((w - width) * 0.5).min(w - 223. - width), 8., width, 31.)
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
        let width = self.limit_list_width(x as f32 / self.scale - self.drag_offset);
        if !self.wide && (width - (self.editor_x() - 30.)).abs() >= 0.5 {
            self.book.list_width = Some(width.round() as i32);
            self.resize();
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

    fn row_rect(&self, slot: usize, width: f32) -> Rect {
        let height = self.row_height();
        Rect::new(15., LIST_Y + slot as f32 * height, width, height - 2.)
    }

    pub(super) fn tag_anchor(&self, source: Action) -> Option<Rect> {
        match source {
            Action::Group(i) if self.tree() && !self.wide => {
                let slot = self
                    .order
                    .iter()
                    .skip(self.scroll)
                    .take(self.rows())
                    .position(|&row| row == Row::Group(i))?;
                Some(self.row_rect(slot, self.editor_x() - 30.))
            }
            Action::Chip(i) | Action::Remove(i) => self.tag_layout.chips.get(i).copied(),
            _ => None,
        }
    }

    fn measure_tags(&self, g: &Gfx, left: f32, right: f32) -> TagsLayout {
        let (mut x, mut y) = (left, 105.);
        let mut chips = Vec::new();
        let mut more = None;
        let tags = &self.book.current().tags;
        for (i, name) in tags.iter().enumerate() {
            // Use the same font and prefix as the painted label. Reserve the
            // left inset, a gap before the close button and its full hit area.
            let text = g.text_width(&format!("#{name}"), &g.fonts.tab).ceil();
            let width = (text + 8. + 5. + 23.).min((right - left).max(1.));
            if x > left && x + width > right {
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
    pub(super) fn invalidate(&self, r: Rect) {
        let region = RECT {
            left: (r.x * self.scale).floor() as i32 - 1,
            top: (r.y * self.scale).floor() as i32 - 1,
            right: ((r.x + r.w) * self.scale).ceil() as i32 + 1,
            bottom: ((r.y + r.h) * self.scale).ceil() as i32 + 1,
        };
        unsafe {
            let _ = InvalidateRect(Some(self.h), Some(&region), false);
        }
    }

    // EDIT counts display lines, including soft wraps. Read its formatting
    // rectangle and actual font height so the thumb follows reflow and DPI.
    pub(super) fn body_scroll(&self) -> Option<(Rect, i32, i32)> {
        use windows::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_GETLINECOUNT, EM_GETRECT};
        let track = self.body_track;
        if track.h <= 1. {
            return None;
        }
        let (page, lines, first) = if let Some(p) = &self.preview {
            (track.h as i32, p.height, p.scroll)
        } else {
            let mut area = RECT::default();
            send(self.body, EM_GETRECT, 0, std::ptr::from_mut(&mut area) as isize);
            let page = ((area.bottom - area.top) / self.line_height).max(1);
            let read = |msg| unsafe { SendMessageW(self.body, msg, None, None).0 as i32 };
            (page, read(EM_GETLINECOUNT), read(EM_GETFIRSTVISIBLELINE).max(0))
        };
        let max = lines - page;
        if max <= 0 {
            return None;
        }
        let height = (track.h * page as f32 / lines as f32)
            .max(24.)
            .min(track.h * 0.85);
        let y = track.y + (track.h - height) * first.min(max) as f32 / max as f32;
        let active = self.hot == Some(Action::BodyScroll) || self.pressed == Some(Action::BodyScroll);
        let width = if active { 5. } else { 3. };
        Some((Rect::new(track.cx() - width * 0.5, y, width, height), first, max))
    }

    pub(super) fn drag_body(&mut self, y: i32, start: bool) {
        let Some((thumb, first, max)) = self.body_scroll() else {
            return;
        };
        let y = y as f32 / self.scale;
        if start {
            self.drag_offset = if (thumb.y..=thumb.y + thumb.h).contains(&y) {
                y - thumb.y
            } else {
                thumb.h * 0.5
            };
        }
        let track = self.body_track;
        let fraction = ((y - self.drag_offset - track.y) / (track.h - thumb.h)).clamp(0., 1.);
        let target = (fraction * max as f32).round() as i32;
        if self.preview.is_some() {
            self.scroll_preview(target);
        } else if target != first {
            send(self.body, EM_LINESCROLL, 0, (target - first) as isize);
        }
        self.invalidate(track);
    }

    // Keep the edit controls out of the update region. BeginPaint clips the
    // final back-buffer blit to these rectangles, including at fractional DPI.
    pub(super) fn hover(&mut self, next: Option<Action>) {
        if self.hot == next {
            return;
        }
        let old = std::mem::replace(&mut self.hot, next);
        for action in [old, next].into_iter().flatten() {
            if action == Action::Splitter {
                self.invalidate(self.splitter());
            }
            for &(r, hit) in &self.hits {
                if hit == action {
                    self.invalidate(r);
                }
            }
        }
        let (pw, ph) = self.size();
        let x = self.editor_x();
        self.invalidate(Rect::new(
            x + 38.,
            ph as f32 / self.scale - 59.,
            pw as f32 / self.scale - x - 132.,
            40.,
        ));
    }

    pub(super) fn hit(&self, p: POINT) -> Option<Action> {
        if let Some(preview) = &self.preview {
            if let Some((i, j)) = preview.link_at(p.x as f32 / self.scale, p.y as f32 / self.scale) {
                return Some(Action::Link(i, j));
            }
        }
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
            .or_else(|| {
                self.preview
                    .as_ref()?
                    .contains(p.x as f32 / self.scale, p.y as f32 / self.scale)
                    .then_some(Action::PreviewText)
            })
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

    pub(super) fn refresh_fonts(&mut self, body_only: bool) {
        unsafe {
            let scale = self.scale;
            for (idx, (h, px, weight)) in [
                (self.title, 19., 600),
                (self.body, 15. * self.book.zoom as f32 / 100., 400),
                (self.search, 13., 400),
                (self.tag, 13., 400),
                (self.rename, 13., 400),
            ]
            .into_iter()
            .enumerate()
            {
                if body_only && h != self.body {
                    continue;
                }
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
                if font.is_invalid() {
                    continue;
                }
                send(h, WM_SETFONT, font.0 as usize, 0);
                if h == self.body {
                    let dc = GetDC(Some(h));
                    let old = SelectObject(dc, font.into());
                    let mut tm = TEXTMETRICW::default();
                    self.line_height = if GetTextMetricsW(dc, &mut tm).as_bool() {
                        tm.tmHeight.max(1)
                    } else {
                        lf.lfHeight.abs()
                    };
                    SelectObject(dc, old);
                    ReleaseDC(Some(h), dc);
                }
                let _ = InvalidateRect(Some(h), None, true);
                let prior = std::mem::replace(&mut self.fonts[idx], font);
                if !prior.is_invalid() {
                    let _ = DeleteObject(prior.into());
                }
            }
        }
    }

    pub(super) fn resize(&mut self) {
        let (pw, ph) = self.size();
        if pw <= 0 || ph <= 0 {
            return;
        }
        unsafe {
            if GetFocus() == self.info {
                let _ = SetFocus(Some(self.editor_target()));
            }
            let scale = (GetDpiForWindow(self.h) as f32 / 96.).max(1.);
            if scale != self.scale {
                self.scale = scale;
                self.surface = None;
                self.refresh_fonts(false);
            }
            let (w, h) = (pw as f32 / scale, ph as f32 / scale);
            let x = self.editor_x();
            // Reuse the measured rectangles for painting, popups and hit testing.
            if self.surface.is_none() {
                self.ensure_surface(pw, ph);
            }
            if let Some((_, _, g)) = &self.surface {
                self.tag_layout = self.measure_tags(g, x + 20., w - 35.);
            }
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
                let show = if hwnd == self.body && self.preview.is_some() {
                    SWP_HIDEWINDOW
                } else {
                    SWP_SHOWWINDOW
                };
                if SetWindowPos(
                    hwnd,
                    None,
                    left,
                    top,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE | show | SWP_NOREDRAW | SWP_NOCOPYBITS,
                )
                .is_ok()
                {
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
            };
            place(self.title, Rect::new(x + 20., 68., w - x - 194., 30.));
            let input = self.tag_layout.input;
            place(
                self.tag,
                Rect::new(input.x + 5., input.y + 3., input.w - 10., 21.),
            );
            let start = input.y + 55.;
            let body_height = h - start - 71.;
            place(self.body, Rect::new(x + 20., start, w - x - 55., body_height));
            self.body_track = Rect::new(w - 33., start, 14., body_height);
            let r = search_box(w);
            place(
                self.search,
                Rect::new(
                    r.x + 31.,
                    r.y + 6.,
                    r.w - if self.searching { 61. } else { 87. },
                    21.,
                ),
            );
            self.place_choices();
        }
        self.hits.clear();
        self.scroll = self.scroll.min(self.order.len().saturating_sub(self.rows()));
        self.redraw();
    }

    fn ensure_surface(&mut self, pw: i32, ph: i32) -> bool {
        // Reuse the back buffer during live resizing. Release it on hide.
        if !self
            .surface
            .as_ref()
            .is_some_and(|(x, y, _)| *x >= pw && *y >= ph)
        {
            let (x, y) = ((pw + 127) & !127, (ph + 127) & !127);
            let Ok(g) = Gfx::new(x, y, self.scale) else {
                return false;
            };
            // The cached layout holds brushes belonging to the previous render target.
            if let Some(p) = &mut self.preview {
                p.reset_layout();
            }
            self.surface = Some((x, y, g));
        }
        true
    }

    pub(super) fn paint(&mut self, dc: HDC) {
        let (pw, ph) = self.size();
        if pw <= 0 || ph <= 0 || !self.ensure_surface(pw, ph) {
            return;
        }
        let g = &self.surface.as_ref().unwrap().2;

        if g.begin(pw, ph).is_err() {
            return;
        }
        let (w, h) = (pw as f32 / self.scale, ph as f32 / self.scale);
        let x = self.editor_x();
        let f = &g.fonts;
        let colors = theme::colors();
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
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
                        colors.overlay(0.1)
                    },
                );
            }
            g.icon(
                glyph,
                r,
                &f.icon16,
                if hot && danger {
                    Color::rgb(255, 255, 255)
                } else if hot {
                    colors.text
                } else if on {
                    colors.blue
                } else {
                    colors.secondary
                },
            );
            hits.push((r, a));
        };
        g.fill_rrect(Rect::new(0., 0., w, h), 0., colors.canvas);
        note_icon(g, Rect::new(14., 0., 24., 46.), 18., colors.blue);
        g.text(
            "笔记",
            Rect::new(45., 0., 40., 46.),
            &f.menu,
            colors.text,
            Align::Left,
        );
        g.text(
            "Nock",
            Rect::new(84., 0., 70., 46.),
            &f.tab,
            colors.muted,
            Align::Left,
        );
        let top = unsafe { GetWindowLongPtrW(self.h, GWL_EXSTYLE) } & WS_EX_TOPMOST.0 as isize != 0;
        let max = unsafe { IsZoomed(self.h) }.as_bool();
        for (i, (a, c, on)) in [
            (Action::Close, '\u{E8BB}', false),
            (Action::Max, if max { '\u{E923}' } else { '\u{E922}' }, false),
            (Action::Min, '\u{E921}', false),
            (Action::Top, '\u{E718}', top),
            (Action::Theme, self.mode.icon(), false),
        ]
        .into_iter()
        .enumerate()
        {
            button(a, Rect::new(w - 47. - i as f32 * 42., 6., 40., 34.), c, on);
        }

        let sr = search_box(w);
        g.fill_rrect(sr, 9., colors.field);
        let focus = unsafe { GetFocus() };
        g.stroke_rrect(
            sr,
            9.,
            if focus == self.search {
                colors.blue.fade(0.65)
            } else {
                colors.overlay(0.07)
            },
            1.,
        );
        g.icon(
            '\u{E721}',
            Rect::new(sr.x + 6., sr.y, 23., sr.h),
            &f.icon14,
            colors.secondary,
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
            let hint = Rect::new(right - 51., sr.y + 6., 44., 19.);
            g.stroke_rrect(hint, 5., colors.overlay(0.13), 1.);
            g.text("Ctrl+F", hint, &f.small, colors.secondary, Align::Center);
        }
        let page = Rect::new(x, 50., w - x - 15., h - 65.);
        g.fill_rrect(page, 12., colors.card);
        if colors.light {
            g.stroke_rrect(page, 12., colors.overlay(0.08), 1.);
        }
        let note = self.book.current();
        button(
            Action::Preview,
            Rect::new(w - 164., 66., 31., 32.),
            if self.preview.is_some() {
                '\u{E70F}'
            } else {
                '\u{E7B3}'
            },
            self.preview.is_some(),
        );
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
        let layout = &self.tag_layout;
        for (i, &r) in layout.chips.iter().enumerate() {
            let tag = &note.tags[i];
            let color = colors.tag(self.book.tag_color(tag));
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
                Rect::new(r.x + 8., r.y, r.w - 31., r.h),
                &f.tab,
                color,
                Align::Left,
            );
            let remove = Rect::new(r.x + r.w - 23., r.y, 23., r.h);
            if self.hot == Some(Action::Remove(i)) {
                g.fill_rrect(remove, 6., colors.overlay(0.1));
            }
            g.text("×", remove, &f.menu, color, Align::Center);
            hits.push((remove, Action::Remove(i)));
            hits.push((r, Action::Chip(i)));
        }
        if let Some(r) = layout.more {
            g.fill_rrect(r, 6., colors.field);
            g.text(
                &format!("+{}", note.tags.len() - layout.chips.len()),
                r,
                &f.tab,
                colors.blue,
                Align::Center,
            );
            hits.push((r, Action::More));
        }
        if focus == self.tag {
            g.stroke_rrect(layout.input, 6., colors.blue.fade(0.55), 1.);
        }
        hits.push((layout.input, Action::AddTag));
        for y in [layout.input.y + 38., h - 62.] {
            g.line((x + 20., y), (w - 34., y), 1., colors.overlay(0.07));
        }
        let hint = match self.hot {
            Some(Action::New) => Some("新建笔记  ·  Ctrl+N"),
            Some(Action::Clear) => Some("关闭搜索  ·  Esc"),
            Some(Action::Search) => Some("搜索笔记  ·  Ctrl+F"),
            Some(Action::Chip(_)) => Some("单击定位 · 右键编辑"),
            Some(Action::More) => Some("查看或移除标签"),
            Some(Action::Remove(_)) => Some("从这篇笔记移除标签"),
            Some(Action::Group(_)) if matches!(self.pressed, Some(Action::Select(_))) => {
                Some("拖动移动标签，按住 Ctrl 添加")
            }
            Some(Action::Group(i)) if self.groups.get(i).is_some_and(|g| !g.name.is_empty()) => {
                Some("右键编辑标签")
            }
            Some(Action::Pin) => Some(if note.pinned {
                "取消笔记置顶"
            } else {
                "置顶这条笔记"
            }),
            Some(Action::Theme) => Some(self.mode.hint()),
            Some(Action::Top) => Some(if top {
                "取消窗口置顶"
            } else {
                "置顶笔记窗口"
            }),
            Some(Action::Wide) => Some(if self.wide { "显示列表" } else { "隐藏列表" }),
            Some(Action::Copy) => Some("复制整篇笔记"),
            Some(Action::Preview) => Some(if self.preview.is_some() {
                "返回编辑"
            } else {
                "Markdown 预览"
            }),
            Some(Action::Link(i, j)) => self.preview.as_ref().and_then(|p| p.link(i, j)),
            Some(Action::CodeWrap(_)) => Some("切换此代码块的自动换行"),
            Some(Action::BlockCopy(i)) => Some(if self.preview.as_ref().is_some_and(|p| p.is_table(i)) {
                "复制表格 Markdown 原文"
            } else {
                "复制代码"
            }),
            Some(Action::BlockScroll(_)) => Some("拖动或按 Shift 加滚轮横向滚动"),
            Some(Action::Wrap) => Some(if self.book.wrap {
                "关闭自动换行"
            } else {
                "开启自动换行"
            }),
            Some(Action::Properties) => Some("笔记属性"),
            Some(Action::Delete) => Some("删除当前笔记"),
            _ => None,
        };
        let saved;
        let status = if self.save_error.is_some() {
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
        let color = if self.save_error.is_some() {
            colors.error
        } else {
            colors.secondary
        };
        g.icon(
            if self.save_error.is_some() {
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
        self.draw_status(
            g,
            &mut hits,
            Rect::new(x + 40., h - 54., w - x - 134., 31.),
            status,
            color,
            self.edited || self.writing() || self.feedback.is_some() || hint.is_some(),
        );

        if !self.wide {
            let width = x - 30.;
            if self.searching {
                g.text(
                    &format!("搜索结果   {} 篇", self.order.len()),
                    Rect::new(24., 50., width - 60., 35.),
                    &f.body,
                    colors.text,
                    Align::Left,
                );
                let back = Rect::new(x - 62., 50., 47., 35.);
                g.text("返回", back, &f.body, colors.blue, Align::Center);
                hits.push((back, Action::Clear));
            } else {
                let tabs = Rect::new(15., 50., width - 42., 35.);
                g.fill_rrect(tabs, 10., colors.field);
                let half = (tabs.w - 6.) / 2.;
                for (i, act, label) in [(0, Action::All, "全部笔记"), (1, Action::Tags, "标签分类")] {
                    let r = Rect::new(18. + half * i as f32, 53., half, 29.);
                    let on = self.book.tree == (i == 1);
                    if on {
                        g.fill_rrect(r, 8., colors.active);
                    } else if self.hot == Some(act) {
                        g.fill_rrect(r, 8., colors.overlay(0.05));
                    }
                    g.text(
                        label,
                        r,
                        &f.body,
                        if on { colors.blue } else { colors.secondary },
                        Align::Center,
                    );
                    hits.push((r, act));
                }
                let add = Rect::new(x - 50., 50., 35., 35.);
                g.fill_rrect(
                    add,
                    10.,
                    if self.hot == Some(Action::New) {
                        colors.selected
                    } else {
                        colors.field
                    },
                );
                g.icon('\u{E710}', add, &f.icon16, colors.blue);
                hits.push((add, Action::New));
            }
            let rows = self.rows();
            if self.order.is_empty() {
                g.text(
                    "没有匹配的笔记",
                    Rect::new(15., LIST_Y, x - 30., 44.),
                    &f.tab,
                    colors.muted,
                    Align::Center,
                );
            }
            for (slot, &row) in self.order.iter().skip(self.scroll).take(rows).enumerate() {
                let r = self.row_rect(slot, width);
                match row {
                    Row::Group(i) => {
                        let group = &self.groups[i];
                        let open = self.book.opened.as_ref() == Some(&group.name);
                        if self.hot == Some(Action::Group(i)) {
                            g.fill_rrect(r, 7., colors.overlay(0.07));
                        }
                        g.icon(
                            if open { '\u{E70D}' } else { '\u{E76C}' },
                            Rect::new(19., r.y, 17., r.h),
                            &f.icon14,
                            colors.muted,
                        );
                        let empty = group.name.is_empty();
                        let color = if empty {
                            colors.muted
                        } else {
                            colors.tag(self.book.tag_color(&group.name))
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
                            if self.book.color(&group.name).is_some() {
                                color
                            } else {
                                colors.text
                            },
                            Align::Left,
                        );
                        g.text(
                            &group.count.to_string(),
                            Rect::new(x - 56., r.y, 31., r.h),
                            &f.small,
                            colors.secondary,
                            Align::Right,
                        );
                        hits.push((r, Action::Group(i)));
                    }
                    Row::Note(i) => {
                        let n = &self.book.notes[i];
                        let selected = i == self.book.selected;
                        if selected {
                            g.fill_rrect(r, 8., colors.selected);
                        } else if self.hot == Some(Action::Select(i)) {
                            g.fill_rrect(r, 8., colors.overlay(0.07));
                        }
                        let color = if selected { colors.blue } else { colors.secondary };
                        let icon_x = if self.tree() {
                            g.line((28., r.y - 1.), (28., r.y + r.h + 1.), 1., colors.overlay(0.15));
                            48.
                        } else {
                            24.
                        };
                        let height = if self.searching { 33. } else { r.h };
                        note_icon(g, Rect::new(icon_x, r.y, 20., height), 16., colors.blue);
                        let left = icon_x + 26.;
                        let header =
                            Rect::new(left, r.y, x - left - if n.pinned { 46. } else { 24. }, height);
                        if self.searching {
                            result(g, n, &self.query, self.body_matches[i].clone(), header, color);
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
                            g.icon(
                                '\u{E718}',
                                Rect::new(x - 44., r.y, 22., height),
                                &f.icon14,
                                colors.blue,
                            );
                        }
                        hits.push((r, Action::Select(i)));
                    }
                }
            }
            if self.order.len() > rows {
                let track = h - LIST_Y - 16.;
                let thumb = (track * rows as f32 / self.order.len() as f32).max(20.);
                let y = LIST_Y + (track - thumb) * self.scroll as f32 / (self.order.len() - rows) as f32;
                g.fill_rrect(Rect::new(x - 14., y, 3., thumb), 1.5, colors.overlay(0.27));
                hits.push((Rect::new(x - 15., LIST_Y, 6., track), Action::Scroll));
            }
            let divider = self.splitter();
            let active = self.hot == Some(Action::Splitter) || self.pressed == Some(Action::Splitter);
            let tint = if active { colors.blue } else { colors.overlay(0.22) };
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
        if let Some(preview) = &mut self.preview {
            let area = Rect::new(x + 20., self.body_track.y, w - x - 55., self.body_track.h);
            preview.draw(g, area, self.book.zoom, self.hot, &mut hits);
        }
        if let Some((thumb, _, _)) = self.body_scroll() {
            let opacity = if self.pressed == Some(Action::BodyScroll) {
                0.62
            } else if self.hot == Some(Action::BodyScroll) {
                0.46
            } else {
                0.27
            };
            g.fill_rrect(thumb, thumb.w * 0.5, colors.overlay(opacity));
            hits.push((self.body_track, Action::BodyScroll));
        }
        self.hits = hits;
        if g.end().is_ok() {
            g.blit(dc, pw, ph);
        }
    }
}

fn result(
    g: &Gfx,
    n: &book::Note,
    query: &str,
    body_hit: Option<std::ops::Range<usize>>,
    r: Rect,
    color: Color,
) {
    let colors = theme::colors();
    let tag_only = query.starts_with(['#', '＃']);
    let key = book::clean_tag(query);
    let tag = n
        .tags
        .iter()
        .find(|t| key.is_empty() || book::find_text(t, key).is_some());
    let detail = tag.map(|t| format!("#{t}"));
    let body = detail.as_deref().unwrap_or(&n.body);
    let label = n.label();
    for (s, rect, font, c, hit) in [
        (
            label,
            r,
            &g.fonts.body,
            color,
            if tag_only {
                None
            } else {
                book::find_text(label, key)
            },
        ),
        (
            body,
            Rect::new(r.x, r.y + 29., r.w, 23.),
            &g.fonts.tab,
            colors.secondary,
            if tag.is_some() {
                book::find_text(body, key)
            } else {
                body_hit
            },
        ),
    ] {
        let Some(span) = hit else {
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
                colors.mark_bg,
            );
            g.text(
                found,
                Rect::new(start, rect.y, end - start + 2., rect.h),
                font,
                colors.mark_text,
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
// field is idle so its hint remains legible in either theme.
pub(super) unsafe extern "system" fn edit_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    cue: usize,
) -> LRESULT {
    use windows::Win32::UI::Shell::DefSubclassProc;
    if msg == WM_MOUSEWHEEL {
        wheel(wp, lp);
        return LRESULT(0);
    }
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
    if matches!(id as i32, TITLE | BODY) {
        if msg == WM_CONTEXTMENU {
            edit_menu::show(h, lp);
            return LRESULT(0);
        }
        if let Some(result) = history::input(h, id as i32, msg, wp, lp) {
            return result;
        }
    }
    let result = DefSubclassProc(h, msg, wp, lp);
    if id as i32 == BODY
        && (matches!(
            msg,
            WM_KEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_LBUTTONDBLCLK | EM_SETSEL
        ) || (msg == WM_MOUSEMOVE && wp.0 & 1 != 0))
    {
        with_window(|w| w.redraw_status());
    }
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
        SetTextColor(dc, theme::native(theme::colors().muted));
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
