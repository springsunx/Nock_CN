use super::*;

const X: f32 = 11.;
const Y: f32 = 6.;
const COPY: f32 = 34.;

// A pipe inside a code span or escaped with a backslash belongs to the cell.
fn split(line: &str) -> Option<Vec<&str>> {
    let line = line.trim();
    let mut rest = line.strip_prefix('|').unwrap_or(line);
    let mut start = rest;
    let mut fields = Vec::new();
    let mut pipe = rest.len() != line.len();
    while let Some(pos) = rest.find(['|', '\\', '`']) {
        rest = &rest[pos..];
        match rest.as_bytes()[0] {
            b'|' => {
                fields.push(start[..start.len() - rest.len()].trim());
                rest = &rest[1..];
                start = rest;
                pipe = true;
            }
            b'\\' => {
                rest = &rest[1..];
                if rest.as_bytes().first().is_some_and(u8::is_ascii_punctuation) {
                    rest = &rest[1..];
                }
            }
            _ => {
                let n = ticks(rest);
                rest = &rest[n..];
                if let Some((_, tail)) = code_span(rest, n) {
                    rest = tail;
                }
            }
        }
    }
    if !start.is_empty() {
        fields.push(start.trim());
    }
    (pipe && !fields.is_empty()).then_some(fields)
}

fn alignment(s: &str) -> Option<DWRITE_TEXT_ALIGNMENT> {
    let dashes = s.strip_prefix(':').unwrap_or(s);
    let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
    if dashes.is_empty() || !dashes.bytes().all(|c| c == b'-') {
        return None;
    }
    Some(match (s.starts_with(':'), s.ends_with(':')) {
        (true, true) => DWRITE_TEXT_ALIGNMENT_CENTER,
        (_, true) => DWRITE_TEXT_ALIGNMENT_TRAILING,
        _ => DWRITE_TEXT_ALIGNMENT_LEADING,
    })
}

struct Column {
    align: DWRITE_TEXT_ALIGNMENT,
    natural: f32,
    left: f32,
    width: f32,
}

struct Row {
    cells: Vec<TextLayout>,
    top: f32,
    height: f32,
    first_link: usize,
}

impl Row {
    fn cell_rect(&self, origin: Rect, col: &Column, cell: &TextLayout) -> Rect {
        Rect::new(
            origin.x
                + col.left
                + X
                + match col.align {
                    DWRITE_TEXT_ALIGNMENT_CENTER => (col.width - 2. * X - cell.width) * 0.5,
                    DWRITE_TEXT_ALIGNMENT_TRAILING => col.width - 2. * X - cell.width,
                    _ => 0.,
                },
            origin.y + self.top + (self.height - cell.height) * 0.5,
            cell.width,
            cell.height,
        )
    }
}

pub(super) struct Table {
    pub source: String,
    pub scroll: Horizontal,
    columns: Vec<Column>,
    rows: Vec<Row>,
    links: Vec<(usize, usize, usize)>,
    zoom: i32,
}

impl Table {
    pub fn parse(lines: &[&str]) -> Option<(Block, usize)> {
        if !lines[0].contains('|') || lines[0].trim_start().starts_with('>') {
            return None;
        }
        let divider = lines.get(1)?.trim();
        if !divider.contains('|')
            || !divider
                .bytes()
                .all(|c| matches!(c, b'|' | b':' | b'-' | b' ' | b'\t'))
        {
            return None;
        }
        let columns = split(divider)?
            .into_iter()
            .map(|s| {
                Some(Column {
                    align: alignment(s)?,
                    natural: 0.,
                    left: 0.,
                    width: 0.,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let header = split(lines[0])?;
        if header.len() != columns.len() {
            return None;
        }
        let mut table = Self {
            columns,
            source: String::new(),
            scroll: Horizontal::default(),
            rows: Vec::new(),
            links: Vec::new(),
            zoom: 0,
        };
        table.push(header);
        let mut n = 2;
        for &line in &lines[2..] {
            if !line.contains('|') || line.trim_start().starts_with('>') {
                break;
            }
            let Some(fields) = split(line) else { break };
            if fields.len() > table.columns.len() {
                break;
            }
            table.push(fields);
            n += 1;
        }
        table.source = lines[..n].concat();
        table
            .source
            .truncate(table.source.trim_end_matches(['\r', '\n']).len());
        Some((
            Block {
                table: Some(Box::new(table)),
                ..Default::default()
            },
            n,
        ))
    }

    fn push(&mut self, fields: Vec<&str>) {
        let first_link = self.links.len();
        let row = self.rows.len();
        let mut cells = Vec::with_capacity(fields.len());
        for (j, s) in fields.into_iter().enumerate() {
            let mut doc = Document::default();
            if s.contains("\\|") && s.contains('`') {
                doc.inline(&s.replace("\\|", "|"));
            } else {
                doc.inline(s);
            }
            if row == 0 {
                doc.mark(0, Style::Bold);
            }
            self.links.extend((0..doc.links.len()).map(|k| (row, j, k)));
            cells.push(TextLayout {
                doc,
                ..Default::default()
            });
        }
        self.rows.push(Row {
            cells,
            top: 0.,
            height: 0.,
            first_link,
        });
    }

    pub fn reset(&mut self) {
        self.zoom = 0;
        for cell in self.rows.iter_mut().flat_map(|r| &mut r.cells) {
            cell.layout = None;
        }
    }

    pub fn reflow(&mut self, g: &Gfx, width: f32, zoom: i32) -> windows::core::Result<f32> {
        // Measure each formatted cell once per zoom, reusing its layout on resize.
        if self.zoom != zoom {
            for col in &mut self.columns {
                col.natural = 0.;
            }
            for row in &mut self.rows {
                for (cell, col) in row.cells.iter_mut().zip(&mut self.columns) {
                    if cell.doc.text.is_empty() {
                        continue;
                    }
                    let layout = cell.format(g, 32768., zoom, None)?;
                    let mut m = DWRITE_TEXT_METRICS::default();
                    unsafe {
                        layout.GetMetrics(&mut m)?;
                        if col.align != DWRITE_TEXT_ALIGNMENT_LEADING {
                            layout.SetTextAlignment(col.align)?;
                        }
                    }
                    col.natural = col.natural.max(m.width.ceil() + 2. * X + 1.);
                    cell.layout = Some(layout);
                    // A single line with no inline decorations is already measured.
                    // Constrain the layout only if it wraps or needs alignment.
                    cell.natural = if m.lineCount == 1 {
                        m.width.ceil() + 1.
                    } else {
                        f32::INFINITY
                    };
                    cell.width = if col.align == DWRITE_TEXT_ALIGNMENT_LEADING
                        && m.lineCount == 1
                        && !cell
                            .doc
                            .spans
                            .iter()
                            .any(|(_, s)| matches!(s, Style::Strike | Style::Code))
                    {
                        cell.natural
                    } else {
                        0.
                    };
                    cell.height = m.height.ceil();
                    cell.zoom = zoom;
                }
            }
            self.zoom = zoom;
        }
        let count = self.columns.len() as f32;
        let scale = zoom as f32 / 100.;
        let min = 2. * X + 52. * scale;
        let available = (width - COPY).max(count * min);
        let desired = |col: &Column| (col.natural - min).clamp(0., available * 0.7);
        let total: f32 = self.columns.iter().map(desired).sum();
        let extra = available - count * min;
        let mut left = 0.;
        for col in &mut self.columns {
            col.left = left;
            col.width =
                min + desired(col) * (extra / total.max(1.)).min(1.) + (extra - total).max(0.) / count;
            left += col.width;
        }
        self.scroll.resize(count * min + COPY - width);
        let mut top = GAP;
        for (i, row) in self.rows.iter_mut().enumerate() {
            row.top = top;
            row.height = (22. * scale + 2. * Y).ceil().max(if i == 0 { 35. } else { 0. });
            for (cell, col) in row.cells.iter_mut().zip(&self.columns) {
                if cell.doc.text.is_empty() {
                    continue;
                }
                cell.reflow(g, cell.natural.min(col.width - 2. * X), zoom, None)?;
                row.height = row.height.max(cell.height + 2. * Y);
            }
            top += row.height;
        }
        Ok(top + GAP + if self.scroll.overflow > 0. { PAD } else { 0. })
    }

    fn origin(&self, r: Rect) -> Rect {
        Rect::new(r.x - self.scroll.offset, r.y, r.w, r.h)
    }

    pub fn find(&self, query: &str) -> Option<((usize, usize), f32)> {
        for row in &self.rows {
            for cell in &row.cells {
                if let Some((range, y)) = cell.find(query) {
                    return Some((range, row.top + (row.height - cell.height) * 0.5 + y));
                }
            }
        }
        None
    }

    pub fn parts(&mut self, visit: &mut dyn FnMut(&mut TextLayout, u16)) {
        for row in &mut self.rows {
            for (j, cell) in row.cells.iter_mut().enumerate() {
                visit(cell, if j == 0 { 10 } else { 9 });
            }
        }
    }

    pub fn offset_at(&self, r: Rect, x: f32, y: f32) -> usize {
        let i = self
            .rows
            .partition_point(|row| r.y + row.top + row.height <= y)
            .min(self.rows.len() - 1);
        let row = &self.rows[i];
        let origin = self.origin(r);
        let j = self
            .columns
            .partition_point(|col| origin.x + col.left + col.width <= x)
            .min(row.cells.len() - 1);
        let cell = &row.cells[j];
        let rect = row.cell_rect(origin, &self.columns[j], cell);
        cell.offset_at(rect, x, y)
    }

    pub fn link(&self, index: usize) -> Option<&str> {
        let &(row, col, k) = self.links.get(index)?;
        Some(&self.rows[row].cells[col].doc.links[k].1)
    }

    pub fn link_at(&self, r: Rect, x: f32, y: f32) -> Option<usize> {
        if self.links.is_empty() {
            return None;
        }
        let i = self.rows.partition_point(|row| r.y + row.top + row.height <= y);
        let row = self.rows.get(i)?;
        if y < r.y + row.top || (i == 0 && x >= r.x + r.w - COPY) {
            return None;
        }
        let mut index = row.first_link;
        for (cell, col) in row.cells.iter().zip(&self.columns) {
            let rect = row.cell_rect(self.origin(r), col, cell);
            if rect.contains(x, y) {
                return Some(index + cell.link_at(x - rect.x, y - rect.y)?);
            }
            index += cell.doc.links.len();
        }
        None
    }

    pub fn draw(&self, g: &Gfx, r: Rect, ui: &mut Buttons, i: usize) {
        let origin = self.origin(r);
        let last = self.rows.last().unwrap();
        let grid = Rect::new(
            r.x + 0.5,
            r.y + GAP + 0.5,
            r.w - 1.,
            last.top + last.height - GAP - 1.,
        );
        let border = theme::colors().overlay(0.15);
        let header = theme::colors().table_head;
        let first = self
            .rows
            .partition_point(|row| r.y + row.top + row.height <= ui.area.y);
        let bottom = ui.area.y + ui.area.h;
        let mut copy = None;
        for (k, row) in self.rows.iter().enumerate().skip(first) {
            let y = r.y + row.top;
            if y >= bottom {
                break;
            }
            let mut w = r.w;
            if k == 0 {
                g.fill_rrect(Rect::new(r.x, y, r.w, row.height), 7., header);
                if self.rows.len() > 1 {
                    g.fill_rrect(Rect::new(r.x, y + row.height - 7., r.w, 7.), 0., header);
                }
                w -= COPY;
                copy = Some(Rect::new(r.x + w, y + (row.height - 26.) * 0.5, 28., 26.));
            } else {
                g.line((r.x, y + 0.5), (r.x + r.w, y + 0.5), 1., border);
            }
            g.clipped(Rect::new(r.x, y, w.max(1.), row.height), || {
                for (j, col) in self.columns.iter().enumerate() {
                    let x = origin.x + col.left;
                    if x >= r.x + w {
                        break;
                    }
                    if x + col.width <= r.x {
                        continue;
                    }
                    if j > 0 {
                        g.line(
                            (x.floor() + 0.5, y),
                            (x.floor() + 0.5, y + row.height),
                            1.,
                            border,
                        );
                    }
                    if let Some(cell) = row.cells.get(j) {
                        if let Some(layout) = &cell.layout {
                            cell.draw(g, row.cell_rect(origin, col, cell), ui, layout);
                        }
                    }
                }
            });
        }
        g.stroke_rrect(grid, 7., border, 1.);
        if let Some(copy) = copy {
            ui.copy(g, copy, i, true);
        }
        self.scroll.draw(g, r, ui, i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_preserves_source_and_handles_escaped_pipes() {
        let raw = "项目 | 用法 | 数量\r\n:--|:-:|--:\r\nA \\| B | `x|y` | 12\r\n| **新** | `a\\|b` |";
        let p = Preview::parse(&format!("前文\r\n{raw}\r\n后文"));
        assert_eq!(p.blocks.len(), 3);
        let t = p.blocks[1].table.as_ref().unwrap();
        assert_eq!(p.copy_text(1).as_deref(), Some(raw));
        assert_eq!(t.columns[0].align, DWRITE_TEXT_ALIGNMENT_LEADING);
        assert_eq!(t.columns[1].align, DWRITE_TEXT_ALIGNMENT_CENTER);
        assert_eq!(t.columns[2].align, DWRITE_TEXT_ALIGNMENT_TRAILING);
        let value = |i: usize, j: usize| String::from_utf16(&t.rows[i].cells[j].doc.text).unwrap();
        assert_eq!(value(1, 0), "A | B");
        assert_eq!(value(1, 1), "x|y");
        assert_eq!(value(2, 1), "a|b");
        assert_eq!(t.rows[2].cells[0].doc.spans[0].1, Style::Bold);
    }

    #[test]
    fn markers_in_fences_and_invalid_blocks_stay_literal() {
        for source in [
            "a|b\n---",
            "a|b\n--|--|--",
            "a|b\n--|:-x",
            "> [!OTHER]\n> 引用",
            "```md\na|b\n--|--\n> [!NOTE]\n```",
        ] {
            let p = Preview::parse(source);
            assert_eq!(p.blocks.len(), 1);
            assert!(!p.is_table(0) && p.blocks[0].alert.is_none());
        }
        let p = Preview::parse("> [!tip]\r\n> 一\r\n>\r\n> **二**\r\n> [!NOTE]\r\n> 三\r\n正文");
        assert_eq!(p.blocks.len(), 3);
        assert!(p.blocks[0].alert.is_some() && p.blocks[1].alert.is_some());
        assert_eq!(String::from_utf16_lossy(&p.blocks[0].text.doc.text), "一\n\n二");
    }

    #[test]
    #[ignore = "requires Windows DirectWrite"]
    fn table_and_alert_layout_and_scrolling() {
        use windows::Win32::System::Com::*;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        {
            let sample = include_str!("../../../docs/notes-markdown.md")
                .split_once("## 表格与提示块")
                .unwrap()
                .1
                .split_once("## 宽表格")
                .unwrap()
                .0
                .trim();
            let mut p = Preview::parse(sample);
            assert_eq!(p.blocks.iter().filter(|b| b.alert.is_some()).count(), 5);
            let g = Gfx::new(690, 680, 1.).unwrap();
            let mut hits = Vec::new();
            let mut draw = |p: &mut Preview, w: f32, zoom: i32| {
                hits.clear();
                g.begin(690, 680).unwrap();
                g.fill_rrect(Rect::new(0., 0., 690., 680.), 0., Color::rgb(28, 31, 37));
                p.draw(&g, Rect::new(20., 10., w, 660.), zoom, None, &mut hits);
                g.end().unwrap();
                hits.clone()
            };
            let buttons = draw(&mut p, 650., 100);
            assert!(buttons.iter().any(|(_, a)| *a == Action::BlockCopy(0)));
            assert!(!buttons.iter().any(|(_, a)| *a == Action::BlockScroll(0)));
            assert_eq!(p.link(0, 0), Some("https://example.com"));
            let t = p.blocks[0].table.as_ref().unwrap();
            let row = &t.rows[2];
            let rect = row.cell_rect(p.rect(&p.blocks[0]), &t.columns[2], &row.cells[2]);
            assert_eq!(p.link_at(rect.x + 4., rect.cy()), Some((0, 0)));
            let body = Alert::body(p.rect(&p.blocks[1]));
            assert_eq!(p.link(1, 0), Some("https://example.org"));
            assert!((0..640).any(|x| p.link_at(body.x + x as f32, body.y + body.h - 9.) == Some((1, 0))));
            let height = p.blocks[0].height;
            let buttons = draw(&mut p, 220., 125);
            assert!(p.blocks[0].height > height);
            let track = buttons
                .iter()
                .find(|(_, a)| *a == Action::BlockScroll(0))
                .unwrap()
                .0;
            assert!(p.pan(track.cx(), track.cy(), 20.));
            p.drag_block(0, track.x + track.w, &mut 0., true);
            let t = p.blocks[0].table.as_ref().unwrap();
            assert_eq!(t.scroll.offset, t.scroll.overflow);
            let row = &t.rows[2];
            let rect = row.cell_rect(t.origin(p.rect(&p.blocks[0])), &t.columns[2], &row.cells[2]);
            assert_eq!(p.link_at(rect.x + 4., rect.y + 12.), Some((0, 0)));
            p.reset_layout();
            draw(&mut p, 650., 100);
            assert_eq!(p.blocks[0].height, height);
            let mut links = Preview::parse("左|中|右\n:-|:-:|-:\n短|[中](https://a.com)|[右](https://b.com)");
            for width in [650., 310., 600.] {
                draw(&mut links, width, 100);
                let b = &links.blocks[0];
                let t = b.table.as_ref().unwrap();
                let row = &t.rows[1];
                for j in 1..=2 {
                    let col = &t.columns[j];
                    let r = row.cell_rect(links.rect(b), col, &row.cells[j]);
                    assert_eq!(links.link_at(r.cx(), r.cy()), Some((0, j - 1)));
                    let edge = links.rect(b).x + col.left;
                    if j == 1 {
                        assert!((r.cx() - edge - col.width / 2.).abs() < 1.);
                    } else {
                        assert!((r.x + r.w - edge - col.width + X).abs() < 1.);
                    }
                }
            }
            let mut long = Preview::parse(&format!("a|b\n--|--\n{}", "甲|乙\n".repeat(400)));
            draw(&mut long, 300., 100);
            long.scroll = long.height;
            assert!(draw(&mut long, 300., 100).is_empty());
            assert!(long.scroll > 10000);
            let mut search = Preview::parse(&format!("{}\n甲|乙\n--|--\nA|**关键词**", "前文\n".repeat(75)));
            search.search("关键词");
            draw(&mut search, 300., 100);
            assert!(search.scroll > 0);
            assert_eq!(search.selected_text().as_deref(), Some("关键词"));
        }
        unsafe { CoUninitialize() };
    }
}
