//! Read-only Markdown preview. All ranges are UTF-16 offsets in the displayed
//! text, never offsets into the EDIT control or the saved note.
use super::*;
mod alert;
mod code;
mod controls;
mod selection;
mod syntax;
mod table;
use alert::Alert;
use code::Code;
use controls::{Buttons, Horizontal, GAP, PAD};
use table::Table;
use windows::{core::Interface, Win32::Graphics::DirectWrite::*};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Style {
    Heading(u8),
    Bold,
    Italic,
    Strike,
    Marker,
    Code,
    Link,
    Quote,
    Rule,
}

#[derive(Default)]
struct Document {
    text: Vec<u16>,
    spans: Vec<(DWRITE_TEXT_RANGE, Style)>,
    links: Vec<(DWRITE_TEXT_RANGE, String)>,
}

fn web(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, host)| {
        (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
            && !host.is_empty()
            && !host.starts_with('/')
            && !url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\\'))
    })
}

fn ticks(s: &str) -> usize {
    s.bytes().take_while(|&c| c == b'`').count()
}

// Only an equally long delimiter closes a code span. Markdown removes
// one enclosing space on each side unless the content is entirely spaces.
fn code_span(s: &str, n: usize) -> Option<(&str, &str)> {
    let mut pos = 0;
    while let Some(i) = s[pos..].find('`') {
        pos += i;
        let len = ticks(&s[pos..]);
        if len == n {
            let mut body = &s[..pos];
            if body.starts_with(' ') && body.ends_with(' ') && body.bytes().any(|b| b != b' ') {
                body = &body[1..body.len() - 1];
            }
            return Some((body, &s[pos + len..]));
        }
        pos += len;
    }
    None
}

impl Document {
    fn push(&mut self, s: &str) {
        self.text.extend(s.encode_utf16());
    }

    fn mark(&mut self, start: usize, style: Style) -> DWRITE_TEXT_RANGE {
        let range = DWRITE_TEXT_RANGE {
            startPosition: start as u32,
            length: (self.text.len() - start) as u32,
        };
        if range.length != 0 {
            self.spans.push((range, style));
        }
        range
    }

    fn inline(&mut self, mut s: &str) {
        while !s.is_empty() {
            let start = self.text.len();
            if let Some(rest) = s.strip_prefix('\\') {
                if let Some(c) = rest.chars().next().filter(char::is_ascii_punctuation) {
                    self.text.push(c as u16);
                    s = &rest[1..];
                    continue;
                }
            }
            if let Some((label, tail)) = s.strip_prefix('[').and_then(|r| {
                let end = r.find(['[', ']'])?;
                Some((&r[..end], r[end..].strip_prefix("](")?))
            }) {
                if let Some((url, rest)) = tail.split_once(')') {
                    if !label.is_empty() && web(url) {
                        self.push(label);
                        let range = self.mark(start, Style::Link);
                        self.links.push((range, url.to_owned()));
                        s = rest;
                        continue;
                    }
                }
            }
            if s.starts_with('`') {
                let n = ticks(s);
                let rest = &s[n..];
                if let Some((body, tail)) = code_span(rest, n) {
                    self.push(body);
                    self.mark(start, Style::Code);
                    s = tail;
                } else {
                    self.push(&s[..n]);
                    s = rest;
                }
                continue;
            }
            let token = match s.as_bytes()[0] {
                b'*' if s.starts_with("**") => Some(("**", Style::Bold)),
                b'*' => Some(("*", Style::Italic)),
                b'_' if s.starts_with("__") => Some(("__", Style::Bold)),
                b'_' if self.text.last().is_none_or(|&c| c == 32 || c == 10) => Some(("_", Style::Italic)),
                b'~' => Some(("~~", Style::Strike)),
                _ => None,
            };
            if let Some((delim, style)) = token {
                if let Some((body, rest)) = s.strip_prefix(delim).and_then(|r| r.split_once(delim)) {
                    if !body.is_empty() && body.trim() == body {
                        self.push(body);
                        self.mark(start, style);
                        s = rest;
                        continue;
                    }
                }
            }
            let c = s.chars().next().unwrap();
            self.text.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            s = &s[c.len_utf8()..];
        }
    }

    fn parse(source: &str) -> Self {
        let mut doc = Self::default();
        for line in source.lines() {
            let start = doc.text.len();
            let trimmed = line.trim_start();
            let level = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
                doc.inline(trimmed[level + 1..].trim_start());
                doc.mark(start, Style::Heading(level as u8));
            } else if matches!(trimmed.trim_end(), "---" | "***" | "___") {
                doc.push(" ");
                doc.mark(start, Style::Rule);
            } else if let Some(rest) = trimmed.strip_prefix('>') {
                doc.push("   ");
                doc.inline(rest.trim_start());
                doc.mark(start, Style::Quote);
            } else if let Some((number, item)) = ordered(trimmed) {
                doc.push(&line[..line.len() - trimmed.len()]);
                doc.push(number);
                doc.push(".  ");
                doc.mark(start, Style::Marker);
                doc.inline(item);
            } else if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
                .or_else(|| trimmed.strip_prefix("+ "))
            {
                doc.push(&line[..line.len() - trimmed.len()]);
                let (marker, rest) = if let Some(rest) = item.strip_prefix("[ ] ") {
                    ("☐  ", rest)
                } else if let Some(rest) = item.strip_prefix("[x] ").or_else(|| item.strip_prefix("[X] ")) {
                    ("☑  ", rest)
                } else {
                    ("•  ", item)
                };
                doc.push(marker);
                doc.mark(start, Style::Marker);
                doc.inline(rest);
            } else {
                doc.inline(line);
            }
            doc.text.push(10);
        }
        doc
    }
}

fn ordered(line: &str) -> Option<(&str, &str)> {
    let n = line.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&n) {
        return None;
    }
    let rest = &line[n..];
    Some((
        &line[..n],
        rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") "))?,
    ))
}

// DirectWrite keeps the glyph runs and line breaks. Scroll and hover redraws
// reuse the layout, and only a width or zoom change requires reflow.
#[derive(Default)]
struct Block {
    text: TextLayout,
    code: Option<Code>,
    alert: Option<Alert>,
    table: Option<Box<Table>>,
    top: f32,
    height: f32,
}

impl Block {
    fn scroll_mut(&mut self) -> Option<&mut Horizontal> {
        if let Some(t) = &mut self.table {
            return Some(&mut t.scroll);
        }
        Some(&mut self.code.as_mut()?.scroll)
    }

    fn body(&self, r: Rect) -> Rect {
        if self.alert.is_some() {
            Alert::body(r)
        } else {
            r
        }
    }

    fn reflow(&mut self, g: &Gfx, width: f32, zoom: i32) -> windows::core::Result<()> {
        if let Some(t) = &mut self.table {
            self.height = t.reflow(g, width, zoom)?;
            return Ok(());
        }
        let width = if self.alert.is_some() {
            Alert::width(width)
        } else if self.code.is_some() {
            Code::width(width)
        } else {
            width
        };
        self.text.reflow(g, width, zoom, self.code.as_mut())?;
        self.height = if self.alert.is_some() {
            Alert::height(if self.text.doc.text.is_empty() {
                0.
            } else {
                self.text.height
            })
        } else {
            self.text.height
        };
        Ok(())
    }
}

// Cells share the same text renderer without carrying block controls or nested tables.
#[derive(Default)]
struct TextLayout {
    base: usize,
    doc: Document,
    layout: Option<IDWriteTextLayout>,
    decorations: Vec<(Style, f32, f32)>,
    inline: Vec<(Style, Rect)>,
    height: f32,
    width: f32,
    natural: f32,
    zoom: i32,
}

// Reserve space inside the layout so neighboring punctuation stays outside
// the background. Only the first and last character need extra spacing.
fn pad_code(
    layout: &IDWriteTextLayout1,
    range: DWRITE_TEXT_RANGE,
    text: &[u16],
    pad: f32,
) -> windows::core::Result<()> {
    let start = range.startPosition;
    let end = start + range.length;
    let first = 1 + u32::from((0xd800..=0xdbff).contains(&text[start as usize]));
    let last = 1 + u32::from((0xdc00..=0xdfff).contains(&text[end as usize - 1]));
    unsafe {
        if first == range.length {
            layout.SetCharacterSpacing(pad, pad, 0., range)
        } else {
            layout.SetCharacterSpacing(
                pad,
                0.,
                0.,
                DWRITE_TEXT_RANGE {
                    startPosition: start,
                    length: first,
                },
            )?;
            layout.SetCharacterSpacing(
                0.,
                pad,
                0.,
                DWRITE_TEXT_RANGE {
                    startPosition: end - last,
                    length: last,
                },
            )
        }
    }
}

// Compute one vertical anchor per visual line. Punctuation alone has no
// representative ink height (a backtick sits high and a comma sits low).
fn code_band(
    g: &Gfx,
    layout: &IDWriteTextLayout,
    text: &[u16],
    m: &DWRITE_HIT_TEST_METRICS,
    baseline: f32,
) -> windows::core::Result<(f32, f32, f32)> {
    let pos = m.textPosition;
    let range = DWRITE_TEXT_RANGE {
        startPosition: 0,
        length: m.length,
    };
    let part = &text[pos as usize..(pos + m.length) as usize];
    unsafe {
        let mut size = 0.;
        layout.GetFontSize(pos, &mut size, None)?;
        let height = (size * 1.32).min(m.height);
        let mut cy = baseline - size * 0.32;
        let mut dx = 0.;
        if part
            .iter()
            .any(|&ch| ch >= 128 || (ch as u8).is_ascii_alphanumeric())
        {
            let mut weight = DWRITE_FONT_WEIGHT_NORMAL;
            layout.GetFontWeight(pos, &mut weight, None)?;
            let run = g.wrapped_layout(part, m.width)?;
            run.SetMaxHeight(m.height)?;
            run.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            run.SetFontFamilyName(w!("Consolas"), range)?;
            run.SetFontSize(size, range)?;
            run.SetFontWeight(weight, range)?;
            let mut line = [DWRITE_LINE_METRICS::default()];
            run.GetLineMetrics(Some(&mut line), &mut 0)?;
            let ink = run.GetOverhangMetrics()?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            run.GetMetrics(&mut metrics)?;
            dx = ((m.width - metrics.widthIncludingTrailingWhitespace + ink.right - ink.left) * 0.5)
                .clamp(-1., 1.);
            cy = baseline - line[0].baseline + (m.height + ink.bottom - ink.top) * 0.5;
        }
        Ok((
            dx,
            m.top + (cy - height * 0.5).clamp(0., m.height - height),
            height,
        ))
    }
}

impl TextLayout {
    fn format(
        &self,
        g: &Gfx,
        width: f32,
        zoom: i32,
        code: Option<&Code>,
    ) -> windows::core::Result<IDWriteTextLayout> {
        let text = if self.doc.text.is_empty() {
            &[32u16][..]
        } else {
            &self.doc.text
        };
        let layout = g.wrapped_layout(text, width)?;
        let factor = zoom as f32 / 100.;

        let all = DWRITE_TEXT_RANGE {
            startPosition: 0,
            length: text.len() as u32,
        };
        unsafe {
            layout.SetFontSize(15. * factor, all)?;
            if let Some(fence) = code {
                layout.SetFontFamilyName(w!("Consolas"), all)?;
                if !fence.wrap {
                    layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                }
                syntax::apply(g, &layout, &fence.tokens)?;
                return Ok(layout);
            }
            if self.doc.spans.is_empty() {
                return Ok(layout);
            }
            let colors = theme::colors();
            let mut blue = None;
            let mut code = None;
            for &(range, style) in &self.doc.spans {
                match style {
                    Style::Heading(n) => {
                        layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range)?;
                        layout.SetFontSize((27. - n as f32 * 2.) * factor, range)?;
                    }
                    Style::Bold => layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range)?,
                    Style::Italic => layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, range)?,
                    Style::Marker | Style::Link => {
                        if style == Style::Link {
                            layout.SetUnderline(true, range)?;
                        }
                        let brush = match &blue {
                            Some(brush) => brush,
                            None => blue.insert(g.text_brush(colors.link)?),
                        };
                        layout.SetDrawingEffect(brush, range)?;
                    }
                    Style::Code => {
                        layout.SetFontFamilyName(w!("Consolas"), range)?;
                        let (brush, spacing) = match &code {
                            Some(pair) => pair,
                            None => code.insert((
                                g.text_brush(colors.inline_text)?,
                                layout.cast::<IDWriteTextLayout1>().ok(),
                            )),
                        };
                        layout.SetDrawingEffect(brush, range)?;
                        if let Some(spacing) = spacing {
                            pad_code(spacing, range, text, 4.5 * factor)?;
                        }
                    }
                    Style::Quote | Style::Rule | Style::Strike => {}
                }
            }
        }
        Ok(layout)
    }

    fn draw(&self, g: &Gfx, r: Rect, ui: &Buttons, layout: &IDWriteTextLayout) {
        let area = ui.area;
        let colors = theme::colors();
        let y = r.y;
        let first = self
            .decorations
            .partition_point(|&(_, _, bottom)| y + bottom < area.y);
        for &(style, top, bottom) in &self.decorations[first..] {
            let (top, bottom) = (y + top, y + bottom);
            if top > area.y + area.h {
                break;
            }
            match style {
                Style::Quote => g.fill_rrect(Rect::new(r.x, top, 3., bottom - top), 1., colors.blue),
                Style::Rule => {
                    let cy = (top + bottom) * 0.5;
                    g.line((r.x, cy), (r.x + r.w, cy), 1., colors.overlay(0.19));
                }
                _ => {}
            }
        }
        let first = self
            .inline
            .partition_point(|(_, rect)| y + rect.y + rect.h < area.y);
        let visible = self.inline[first..]
            .iter()
            .take_while(|(_, rect)| y + rect.y < area.y + area.h);
        for &(style, rect) in visible.clone() {
            if style == Style::Code {
                let bg = Rect::new(r.x + rect.x, y + rect.y, rect.w, rect.h);
                g.fill_rrect(bg, 4., colors.inline_bg);
            }
        }
        g.draw_layout(layout, r.x, y, colors.text);
        self.highlight(g, r, area, &ui.selection);
        for &(style, rect) in visible {
            if style == Style::Strike {
                let x = r.x + rect.x;
                let cy = y + rect.cy() + rect.h * 0.06;
                g.line((x, cy), (x + rect.w, cy), (rect.h * 0.078).max(1.5), colors.text);
            }
        }
    }
    fn reflow(
        &mut self,
        g: &Gfx,
        width: f32,
        zoom: i32,
        code: Option<&mut Code>,
    ) -> windows::core::Result<()> {
        if self.layout.is_some() && self.width == width && self.zoom == zoom {
            return Ok(());
        }
        let layout = if self.zoom == zoom {
            self.layout.take()
        } else {
            None
        };
        let layout = match layout {
            Some(l) => {
                unsafe { l.SetMaxWidth(width.max(1.))? };
                l
            }
            None => self.format(g, width, zoom, code.as_deref())?,
        };
        let mut metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            layout.GetMetrics(&mut metrics)?;
        }
        let hit = |pos| {
            let mut m = DWRITE_HIT_TEST_METRICS::default();
            let mut x = 0.;
            let mut y = 0.;
            unsafe {
                let _ = layout.HitTestTextPosition(pos, false, &mut x, &mut y, &mut m);
            }
            m
        };
        self.decorations.clear();
        self.inline.clear();
        let mut runs = Vec::<DWRITE_HIT_TEST_METRICS>::new();
        let mut lines = Vec::new();
        if self.doc.spans.iter().any(|(_, s)| *s == Style::Code) {
            lines.resize(metrics.lineCount as usize, DWRITE_LINE_METRICS::default());
            unsafe {
                layout.GetLineMetrics(Some(&mut lines), &mut 0)?;
            }
        }
        let mut line_start = 0;
        let mut band = None;
        let mut lines = lines.as_slice();
        for &(range, style) in &self.doc.spans {
            if matches!(style, Style::Quote | Style::Rule) {
                let first = hit(range.startPosition);
                let last = hit(range.startPosition + range.length - 1);
                self.decorations.push((style, first.top, last.top + last.height));
            } else if matches!(style, Style::Strike | Style::Code) {
                // A single span may wrap or use several fallback fonts. Cache
                // the actual visual runs, not a box between its two endpoints.
                let mut count = 0;
                let measure = |buf: &mut [DWRITE_HIT_TEST_METRICS], n: &mut u32| unsafe {
                    layout.HitTestTextRange(range.startPosition, range.length, 0., 0., Some(buf), n)
                };
                if runs.is_empty() {
                    runs.resize(4, Default::default());
                }
                if let Err(e) = measure(&mut runs, &mut count) {
                    if count as usize <= runs.len() {
                        return Err(e);
                    }
                    runs.resize(count as usize, Default::default());
                    measure(&mut runs, &mut count)?;
                }
                let mut parts = runs[..count as usize].iter().copied().peekable();
                while let Some(mut m) = parts.next() {
                    if m.width <= 0. {
                        continue;
                    }
                    while let Some(next) = parts.next_if(|n| {
                        n.top == m.top
                            && (m.left + m.width - n.left).abs() < 0.5
                            && m.textPosition + m.length == n.textPosition
                    }) {
                        m.width += next.width;
                        m.length += next.length;
                    }
                    let mut rect = Rect::new(m.left, m.top, m.width, m.height);
                    if style == Style::Code {
                        while let Some(line) = lines.first() {
                            if line_start + line.length > m.textPosition {
                                if band.is_none() {
                                    if let Ok((dx, y, height)) =
                                        code_band(g, &layout, &self.doc.text, &m, line.baseline)
                                    {
                                        rect.x += dx;
                                        band = Some((y, height));
                                    }
                                }
                                if let Some((y, h)) = band {
                                    rect.y = y;
                                    rect.h = h;
                                }
                                let gap = (zoom as f32 / 100.).min(rect.w * 0.1);
                                rect.x += gap;
                                rect.w -= 2. * gap;
                                break;
                            }
                            line_start += line.length;
                            lines = &lines[1..];
                            band = None;
                        }
                    }
                    self.inline.push((style, rect));
                }
            }
        }
        self.width = width;
        self.height = if let Some(c) = code {
            c.measure(width, &metrics)
        } else {
            metrics.height.ceil()
        };
        self.layout = Some(layout);
        self.zoom = zoom;
        Ok(())
    }

    fn link_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.doc.links.is_empty() {
            return None;
        }
        let (hit, _, inside) = self.hit(x, y)?;
        if !inside {
            return None;
        }
        let i = self
            .doc
            .links
            .partition_point(|(span, _)| span.startPosition + span.length <= hit.textPosition);
        (self.doc.links.get(i)?.0.startPosition <= hit.textPosition).then_some(i)
    }
}

#[derive(Default)]
pub(super) struct Preview {
    blocks: Vec<Block>,
    area: Rect,
    zoom: i32,
    pub scroll: i32,
    pub height: i32,
    pub copied: Option<usize>,
    length: usize,
    selection: (usize, usize),
    pending_query: Option<String>,
}

impl Preview {
    fn parse(source: &str) -> Self {
        let mut preview = Self::default();
        let mut fence = None;
        let mut start = 0;
        let mut pos = 0;
        for line in source.split_inclusive('\n') {
            let end = pos + line.len();
            let trimmed = line.trim();
            let ticks = ticks(trimmed);
            if ticks >= 3 {
                let info = trimmed[ticks..].trim();
                match fence {
                    None if !info.contains('`') => {
                        if pos > start {
                            preview.prose(&source[start..pos]);
                        }
                        fence = Some((ticks, info));
                        start = end;
                    }
                    Some((n, name)) if ticks >= n && info.is_empty() => {
                        preview.fence(name, &source[start..pos]);
                        fence = None;
                        start = end;
                    }
                    _ => {}
                }
            }
            pos = end;
        }
        if let Some((_, name)) = fence {
            preview.fence(name, &source[start..]);
        } else if start < source.len() {
            preview.prose(&source[start..]);
        }
        preview.index_text();
        preview
    }

    fn prose(&mut self, source: &str) {
        let lines: Vec<_> = source.split_inclusive('\n').collect();
        let mut start = 0;
        let mut pos = 0;
        let mut i = 0;
        while i < lines.len() {
            let rest = &lines[i..];
            if let Some((b, n)) = Alert::parse(rest).or_else(|| Table::parse(rest)) {
                // Adjacent cards already include their own vertical margins.
                if pos > start && (start == 0 || !source[start..pos].trim().is_empty()) {
                    self.paragraph(&source[start..pos]);
                }
                self.blocks.push(b);
                pos += rest[..n].iter().map(|s| s.len()).sum::<usize>();
                start = pos;
                i += n;
            } else {
                pos += lines[i].len();
                i += 1;
            }
        }
        if start < source.len() {
            self.paragraph(&source[start..]);
        }
    }

    fn paragraph(&mut self, source: &str) {
        let mut doc = Document::parse(source);
        // DirectWrite already gives the final line its full height.
        doc.text.pop();
        self.blocks.push(Block {
            text: TextLayout {
                doc,
                ..Default::default()
            },
            ..Default::default()
        });
    }

    fn fence(&mut self, info: &str, raw: &str) {
        let raw = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let mut doc = Document::default();
        doc.push(raw);
        self.blocks.push(Block {
            text: TextLayout {
                doc,
                ..Default::default()
            },
            code: Some(Code::new(info, raw)),
            ..Default::default()
        });
    }

    pub fn reset_layout(&mut self) {
        for block in &mut self.blocks {
            block.text.layout = None;
            if let Some(t) = &mut block.table {
                t.reset();
            }
        }
        self.zoom = 0;
    }

    pub fn draw(
        &mut self,
        g: &Gfx,
        area: Rect,
        zoom: i32,
        hot: Option<Action>,
        hits: &mut Vec<(Rect, Action)>,
    ) {
        if self.blocks.is_empty() {
            g.text(
                "暂无正文",
                area,
                &g.fonts.body,
                theme::colors().muted,
                Align::Center,
            );
            return;
        }
        if self.area.w != area.w || self.zoom != zoom {
            let mut y = 0.;
            for b in &mut self.blocks {
                b.top = y;
                if b.reflow(g, area.w, zoom).is_err() {
                    self.reset_layout();
                    g.text(
                        "无法预览，请返回编辑",
                        area,
                        &g.fonts.body,
                        theme::colors().muted,
                        Align::Center,
                    );
                    return;
                }
                y += b.height;
            }
            self.zoom = zoom;
            self.height = y.ceil() as i32;
        }
        self.area = area;
        if let Some(query) = self.pending_query.take() {
            self.reveal_match(&query);
        }
        self.scroll = self.scroll.min((self.height - area.h as i32).max(0));
        let mut ui = Buttons {
            area,
            hot,
            hits,
            copied: self.copied,
            selection: self.range(),
        };
        let first = self
            .blocks
            .partition_point(|b| b.top + b.height <= self.scroll as f32);
        g.clipped(area, || {
            for (i, b) in self.blocks.iter().enumerate().skip(first) {
                let r = self.rect(b);
                if r.y >= area.y + area.h {
                    break;
                }
                if let Some(t) = &b.table {
                    t.draw(g, r, &mut ui, i);
                } else if let Some(layout) = &b.text.layout {
                    if let Some(code) = &b.code {
                        code.draw(g, &b.text, r, &mut ui, i);
                    } else {
                        if let Some(a) = &b.alert {
                            a.draw(g, r);
                        }
                        b.text.draw(g, b.body(r), &ui, layout);
                    }
                }
            }
        });
    }

    fn rect(&self, b: &Block) -> Rect {
        Rect::new(
            self.area.x,
            self.area.y + b.top - self.scroll as f32,
            self.area.w,
            b.height,
        )
    }

    fn block_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.area.contains(x, y) {
            return None;
        }
        let pos = y - self.area.y + self.scroll as f32;
        let i = self.blocks.partition_point(|b| b.top + b.height <= pos);
        (i < self.blocks.len()).then_some(i)
    }

    pub fn link_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        let i = self.block_at(x, y)?;
        let b = &self.blocks[i];
        let r = self.rect(b);
        if let Some(t) = &b.table {
            return Some((i, t.link_at(r, x, y)?));
        }
        let body = b.body(r);
        Some((i, b.text.link_at(x - body.x, y - body.y)?))
    }

    pub fn link(&self, i: usize, j: usize) -> Option<&str> {
        let b = self.blocks.get(i)?;
        if let Some(t) = &b.table {
            return t.link(j);
        }
        b.text.doc.links.get(j).map(|(_, url)| url.as_str())
    }

    pub fn is_table(&self, i: usize) -> bool {
        self.blocks.get(i).is_some_and(|b| b.table.is_some())
    }

    pub fn copy_text(&self, i: usize) -> Option<String> {
        let b = self.blocks.get(i)?;
        if let Some(t) = &b.table {
            return Some(t.source.clone());
        }
        b.code.as_ref()?;
        Some(String::from_utf16_lossy(&b.text.doc.text))
    }

    pub fn toggle_wrap(&mut self, i: usize) {
        if let Some(b) = self.blocks.get_mut(i) {
            if let Some(c) = &mut b.code {
                c.wrap = !c.wrap;
                c.scroll.offset = 0.;
                b.text.layout = None;
                self.zoom = 0;
            }
        }
    }

    pub fn pan(&mut self, x: f32, y: f32, delta: f32) -> bool {
        let Some(i) = self.block_at(x, y) else {
            return false;
        };
        let Some(c) = self.blocks[i].scroll_mut() else {
            return false;
        };
        if c.overflow <= 0. {
            return false;
        }
        c.offset = (c.offset + delta).clamp(0., c.overflow);
        true
    }

    pub fn drag_block(&mut self, i: usize, x: f32, grab: &mut f32, start: bool) {
        let Some(b) = self.blocks.get(i) else { return };
        let track = Horizontal::track(self.rect(b));
        let Some(c) = self.blocks[i].scroll_mut() else {
            return;
        };
        if c.overflow <= 0. {
            return;
        }
        let thumb = c.thumb(track);
        if start {
            *grab = if (thumb.x..=thumb.x + thumb.w).contains(&x) {
                x - thumb.x
            } else {
                thumb.w * 0.5
            };
        }
        c.offset = ((x - *grab - track.x) / (track.w - thumb.w).max(1.)).clamp(0., 1.) * c.overflow;
    }
}

impl Window {
    pub(super) fn editor_target(&self) -> HWND {
        if self.preview.is_some() {
            self.h
        } else {
            self.body
        }
    }

    pub(super) fn end_preview(&mut self) {
        if self.preview.take().is_some() {
            unsafe {
                let _ = ShowWindow(self.body, SW_SHOWNA);
            }
            self.redraw();
        }
    }

    pub(super) fn start_preview(&mut self) {
        self.preview = Some(Preview::parse(&self.book.current().body));
        unsafe {
            let _ = ShowWindow(self.body, SW_HIDE);
        }
        self.redraw();
    }

    pub(super) fn browse(&mut self) {
        if self.preview.is_none() && !self.book.current().body.is_empty() {
            self.start_preview();
        }
    }

    pub(super) fn toggle_preview(&mut self) {
        if self.preview.is_some() {
            self.end_preview();
        } else {
            self.sync_edits(true);
            self.start_preview();
        }
        unsafe {
            let _ = SetFocus(Some(self.editor_target()));
        }
        self.redraw();
    }

    pub(super) fn scroll_preview(&mut self, offset: i32) {
        if let Some(p) = &mut self.preview {
            let max = (p.height - self.body_track.h as i32).max(0);
            let next = offset.clamp(0, max);
            if next != p.scroll {
                p.scroll = next;
                let clip = p.area;
                self.invalidate(clip);
                self.invalidate(self.body_track);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires Windows DirectWrite"]
    fn inline_code_centers_mixed_fonts() {
        use windows::Win32::System::Com::*;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        {
            let mut preview = Preview::parse("（如 `#`, `*`, `-`, `` ` `` 等）");
            let g = Gfx::new(650, 95, 2.).unwrap();
            g.begin(650, 95).unwrap();
            g.fill_rrect(Rect::new(0., 0., 325., 47.5), 0., Color::rgb(28, 31, 37));
            preview.draw(&g, Rect::new(12., 10., 300., 35.), 100, None, &mut Vec::new());
            g.end().unwrap();
            let b = &preview.blocks[0];
            assert_eq!(
                String::from_utf16(&b.text.doc.text).unwrap(),
                "（如 #, *, -, ` 等）"
            );
            assert_eq!(b.text.inline.len(), 4);
            for (_, r) in &b.text.inline {
                assert_eq!(r.y, b.text.inline[0].1.y);
                assert_eq!(r.h, b.text.inline[0].1.h);
                assert!(r.w > 13.);
            }
        }
        let sample = "![Markdown 图标](https://example.com/logo.png \"Markdown Logo\")";
        for (dpi, zoom, sample) in [
            (1., 100, sample),
            (1., 180, sample),
            (1.25, 125, sample),
            (1.5, 100, sample),
            (1., 100, "行内代码"),
            (1.25, 160, "foo(bar)"),
            (1.5, 100, "Hello, 世界"),
        ] {
            let (width, height) = (1180, 110);
            let g = Gfx::new(width, height, dpi).unwrap();
            let mut preview = Preview::parse(&format!("`{sample}`"));
            let area = Rect::new(12., 12., width as f32 / dpi - 24., height as f32 / dpi - 12.);
            g.begin(width, height).unwrap();
            g.fill_rrect(
                Rect::new(0., 0., width as f32 / dpi, height as f32 / dpi),
                0.,
                Color::rgb(28, 31, 37),
            );
            preview.draw(&g, area, zoom, None, &mut Vec::new());
            g.end().unwrap();
            let (_, _, data) = g.snapshot();
            let bounds = |threshold| {
                let mut r = (width, height, 0, 0);
                for (i, pixel) in data.as_chunks::<4>().0.iter().enumerate() {
                    if pixel[1] > threshold {
                        let (x, y) = (i as i32 % width, i as i32 / width);
                        r = (r.0.min(x), r.1.min(y), r.2.max(x), r.3.max(y));
                    }
                }
                r
            };
            let bg = bounds(49);
            let ink = bounds(140);
            let pads = (ink.0 - bg.0, ink.1 - bg.1, bg.2 - ink.2, bg.3 - ink.3);
            assert!(ink.2 > ink.0);
            assert!(
                (pads.1 - pads.3).abs() <= 2 && (pads.0 - pads.2).abs() <= 2,
                "{sample} at {dpi}/{zoom}: {pads:?}"
            );
            assert!(pads.0 > 0 && pads.1 > 0 && pads.2 > 0 && pads.3 > 0, "{pads:?}");
        }
        unsafe { CoUninitialize() };
    }

    #[test]
    #[ignore = "requires Windows DirectWrite"]
    fn inline_marks_track_wrapped_lines_after_resize() {
        use windows::Win32::System::Com::*;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        {
            let g = Gfx::new(640, 480, 1.).unwrap();
            let mut p = Preview::parse(&format!(
                "~~{}~~\n`{}`",
                "甲乙丙📝".repeat(18),
                "foo() ".repeat(36)
            ));
            let b = &mut p.blocks[0];
            b.reflow(&g, 110., 100).unwrap();
            let rows = |b: &Block, kind| b.text.inline.iter().filter(|(k, _)| *k == kind).count();
            for kind in [Style::Code, Style::Strike] {
                assert!(rows(b, kind) > 4);
            }
            let count = b.text.inline.len();
            b.reflow(&g, 530., 100).unwrap();
            assert!(b.text.inline.len() < count);
            for kind in [Style::Code, Style::Strike] {
                assert!(rows(b, kind) >= 1);
            }
        }
        unsafe { CoUninitialize() };
    }

    #[test]
    fn copy_keeps_only_literal_code_and_wrap_is_local() {
        let mut p =
            Preview::parse("开头\r\n```rust main.rs\r\n    📝\r\n\r\n**原样**\r\n```\r\n```\r\n# 二\r\n```");
        assert_eq!(p.copy_text(1).as_deref(), Some("    📝\r\n\r\n**原样**"));
        assert_eq!(p.copy_text(2).as_deref(), Some("# 二"));
        assert!(p.copy_text(0).is_none());
        p.toggle_wrap(1);
        assert!(!p.blocks[1].code.as_ref().unwrap().wrap);
        assert!(p.blocks[2].code.as_ref().unwrap().wrap);
        assert_eq!(Preview::parse("```\n```").copy_text(0).as_deref(), Some(""));
        assert_eq!(
            Preview::parse("````md\n```\ntext").copy_text(0).as_deref(),
            Some("```\ntext")
        );
    }

    #[test]
    fn marker_ranges_are_utf16() {
        let d = Document::parse(
            "# 中文📝\r\n📝**加粗**、*斜体*、~~删除~~、`代码`\r\n- [ ] A\n- [x] B\n1. 条目\n> 引用\n---",
        );
        let text = String::from_utf16(&d.text).unwrap();
        assert_eq!(
            text,
            "中文📝\n📝加粗、斜体、删除、代码\n☐  A\n☑  B\n1.  条目\n   引用\n \n"
        );
        let span = |kind| {
            let (r, _) = d.spans.iter().find(|(_, s)| *s == kind).unwrap();
            String::from_utf16(&d.text[r.startPosition as usize..(r.startPosition + r.length) as usize])
                .unwrap()
        };
        assert_eq!(span(Style::Bold), "加粗");
        assert_eq!(span(Style::Heading(1)), "中文📝");
    }

    #[test]
    fn only_explicit_web_links_are_interactive() {
        let d=Document::parse("📝[官网](https://example.com) [本地](file:///c:/test) [脚本](javascript:alert)\n`[code](https://example.com)`\n\\*保留\\*");
        assert_eq!(d.links.len(), 1);
        assert_eq!(d.links[0].0.startPosition, 2);
        assert!(String::from_utf16(&d.text).unwrap().contains("*保留*"));
    }
}
