//! Preview offsets count UTF-16 units in rendered text, including a single
//! separator between layouts. No second copy of the entire note is kept.
use super::*;
use std::ops::Range;

impl TextLayout {
    pub(super) fn find(&self, query: &str) -> Option<((usize, usize), f32)> {
        let text = String::from_utf16_lossy(&self.doc.text);
        let range = book::find_text(&text, query)?;
        let start = text[..range.start].encode_utf16().count();
        let end = start + text[range].encode_utf16().count();
        let mut run = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            self.layout
                .as_ref()?
                .HitTestTextPosition(start as u32, false, &mut 0., &mut 0., &mut run)
                .ok()?;
        }
        Some(((self.base + start, self.base + end), run.top))
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<(DWRITE_HIT_TEST_METRICS, bool, bool)> {
        let mut hit = DWRITE_HIT_TEST_METRICS::default();
        let mut inside = windows::core::BOOL::default();
        let mut trailing = windows::core::BOOL::default();
        unsafe {
            self.layout
                .as_ref()?
                .HitTestPoint(x, y, &mut trailing, &mut inside, &mut hit)
                .ok()?;
        }
        Some((hit, trailing.as_bool(), inside.as_bool()))
    }

    pub(super) fn offset_at(&self, r: Rect, x: f32, y: f32) -> usize {
        let len = self.doc.text.len();
        if y < r.y {
            return self.base;
        }
        if y >= r.y + r.h {
            return self.base + len;
        }
        let Some((hit, trailing, _)) = self.hit(x - r.x, y - r.y) else {
            return self.base;
        };
        let pos = hit.textPosition + if trailing { hit.length } else { 0 };
        self.base + len.min(pos as usize)
    }

    pub(super) fn highlight(&self, g: &Gfx, r: Rect, area: Rect, range: &Range<usize>) {
        let Some(layout) = &self.layout else { return };
        let mut start = range.start.max(self.base);
        let mut end = range.end.min(self.base + self.doc.text.len());
        if start >= end {
            return;
        }
        // Limit HitTestTextRange to visible lines for long selections.
        if r.h > area.h * 2. {
            start = start.max(self.offset_at(r, r.x - 1., area.y - 1.));
            end = end.min(self.offset_at(r, r.x + 1e7, area.y + area.h + 1.));
            if start >= end {
                return;
            }
        }
        let query = |runs: &mut [DWRITE_HIT_TEST_METRICS], n: &mut u32| unsafe {
            layout.HitTestTextRange(
                (start - self.base) as u32,
                (end - start) as u32,
                r.x,
                r.y,
                Some(runs),
                n,
            )
        };
        let mut stack = [DWRITE_HIT_TEST_METRICS::default(); 16];
        let mut count = 0;
        let mut extra;
        let runs = if query(&mut stack, &mut count).is_ok() {
            &stack[..count as usize]
        } else {
            if count <= stack.len() as u32 {
                return;
            }
            extra = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
            if query(&mut extra, &mut count).is_err() {
                return;
            }
            &extra[..count as usize]
        };
        for hit in runs {
            g.fill_rrect(
                Rect::new(hit.left, hit.top, hit.width.max(2.), hit.height),
                1.,
                Color::rgb(72, 148, 249).fade(0.38),
            );
        }
    }
}

impl Preview {
    pub(in crate::notes) fn search(&mut self, query: &str) {
        self.pending_query = Some(query.to_owned());
    }

    // Search the displayed label, not the Markdown delimiters or link target.
    pub(super) fn reveal_match(&mut self, query: &str) {
        for block in &self.blocks {
            let found = if let Some(table) = &block.table {
                table.find(query)
            } else {
                let r = Rect::new(0., 0., self.area.w, block.height);
                let body = if block.code.is_some() {
                    Code::body(r)
                } else {
                    block.body(r)
                };
                block.text.find(query).map(|(range, y)| (range, y + body.y))
            };
            if let Some((range, y)) = found {
                self.selection = range;
                self.scroll = (block.top + y - self.area.h / 3.).max(0.) as i32;
                return;
            }
        }
        self.selection = (0, 0);
    }

    fn parts(&mut self, visit: &mut dyn FnMut(&mut TextLayout, u16)) {
        for b in &mut self.blocks {
            if let Some(t) = &mut b.table {
                t.parts(visit);
            } else {
                visit(&mut b.text, 10);
            }
        }
    }

    pub(super) fn index_text(&mut self) {
        let mut next = 0;
        self.parts(&mut |text, _| {
            text.base = next;
            next += text.doc.text.len() + 1;
        });
        self.length = next.saturating_sub(1);
    }

    pub(super) fn range(&self) -> Range<usize> {
        let (a, b) = self.selection;
        a.min(b)..a.max(b)
    }

    pub(in crate::notes) fn has_selection(&self) -> bool {
        self.selection.0 != self.selection.1
    }

    pub(in crate::notes) fn contains(&self, x: f32, y: f32) -> bool {
        self.area.contains(x, y)
    }

    fn selected_units(&mut self) -> Option<Vec<u16>> {
        let range = self.range();
        if range.is_empty() {
            return None;
        }
        // Keep DirectWrite's UTF-16 throughout. Only insert missing CRs, including
        // at block boundaries. Code blocks may already contain CRLF.
        let mut units = Vec::with_capacity(range.len());
        let mut append = |unit| {
            if unit == 10 && units.last() != Some(&13) {
                units.push(13);
            }
            units.push(unit);
        };
        self.parts(&mut |text, sep| {
            if text.base > 0 && range.contains(&(text.base - 1)) {
                append(sep);
            }
            let start = range.start.saturating_sub(text.base);
            let end = range.end.saturating_sub(text.base).min(text.doc.text.len());
            if start < end {
                text.doc.text[start..end].iter().copied().for_each(&mut append);
            }
        });
        Some(units)
    }

    #[cfg(test)]
    pub(in crate::notes) fn selected_text(&mut self) -> Option<String> {
        Some(String::from_utf16(&self.selected_units()?).unwrap())
    }

    fn offset_at(&self, x: f32, y: f32) -> usize {
        let pos = y - self.area.y + self.scroll as f32;
        let i = self.blocks.partition_point(|b| b.top + b.height <= pos);
        let Some(b) = self.blocks.get(i) else {
            return self.length;
        };
        let r = self.rect(b);
        if let Some(t) = &b.table {
            return t.offset_at(r, x, y);
        }
        let mut body = b.body(r);
        if let Some(code) = &b.code {
            body = Code::body(r);
            body.x -= code.scroll.offset;
        }
        b.text.offset_at(body, x, y)
    }
}

impl Window {
    pub(in crate::notes) fn select_preview(&mut self, pt: POINT, start: bool) {
        let Some(p) = &mut self.preview else { return };
        let (x, y) = (pt.x as f32 / self.scale, pt.y as f32 / self.scale);
        let mut scrolled = false;
        if !start && (y < p.area.y || y > p.area.y + p.area.h) {
            let step = if y < p.area.y { -24 } else { 24 };
            let old = p.scroll;
            p.scroll = (old + step).clamp(0, (p.height - p.area.h as i32).max(0));
            scrolled = old != p.scroll;
        }
        let offset = p.offset_at(x, y.clamp(p.area.y, (p.area.y + p.area.h - 0.5).max(p.area.y)));
        let next = if start {
            (offset, offset)
        } else {
            (p.selection.0, offset)
        };
        if p.selection != next || scrolled {
            p.selection = next;
            let area = p.area;
            self.invalidate(area);
            if scrolled {
                self.invalidate(self.body_track);
            }
        }
    }

    pub(in crate::notes) fn preview_command(&mut self, command: u32) {
        let Some(p) = &mut self.preview else { return };
        match command {
            EM_SETSEL => {
                p.selection = (0, p.length);
                let area = p.area;
                self.invalidate(area);
            }
            WM_COPY => {
                if let Some(units) = p.selected_units() {
                    let ok = sys::set_clipboard_utf16(self.h, &units);
                    self.feedback(if ok { "已复制" } else { "复制失败" });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_rendered_text_across_blocks_in_either_direction() {
        let mut p = Preview::parse(concat!(
            "# 标题📝\r\n甲|乙\r\n--|--\r\n**加粗**|[链接](https://example.org)\r\n",
            "> [!TIP]\r\n> `中文`\r\n```rs\r\nfn f() {\r\n}\r\n```"
        ));
        for endpoints in [(0, p.length), (p.length, 0)] {
            p.selection = endpoints;
            assert_eq!(
                p.selected_text().as_deref(),
                Some("标题📝\r\n甲\t乙\r\n加粗\t链接\r\n中文\r\nfn f() {\r\n}")
            );
        }
        p.selection = (6, 2);
        assert_eq!(p.selected_text().as_deref(), Some("📝\r\n甲"));
    }
}
