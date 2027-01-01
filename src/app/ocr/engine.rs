//! PP-OCRv6: BGRX screenshot -> connected text regions -> CTC text.
use super::{ort::Runtime, Frame, OcrPaths};
use crate::background::Cancellation;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Region {
    fn middle(&self) -> usize {
        self.y + self.h / 2
    }

    fn opposite(self, full: Region) -> Self {
        Self {
            x: full.w - self.x - self.w,
            y: full.h - self.y - self.h,
            ..self
        }
    }

    fn vertical(self) -> bool {
        self.h * 2 >= self.w * 3
    }

    fn read_size(self) -> (usize, usize) {
        if self.vertical() {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        }
    }

    fn transpose(&mut self) {
        std::mem::swap(&mut self.x, &mut self.y);
        std::mem::swap(&mut self.w, &mut self.h);
    }
}

// Work along the text axis. Only exchange coordinates, never rotate the image.
fn repair_lines(boxes: &mut Vec<Region>, sideways: bool, extent: usize) {
    if sideways {
        boxes.iter_mut().for_each(Region::transpose);
    }
    boxes.sort_unstable_by_key(Region::middle);
    join_initials(boxes);
    separate_overlapping_rows(boxes);
    join_fragments(boxes, extent);
    if sideways {
        boxes.iter_mut().for_each(Region::transpose);
    }
}

fn is_fragmented_line(full: Region, boxes: &[Region]) -> bool {
    let (width, height) = full.read_size();
    if !(1..=6).contains(&boxes.len()) || width < 2 * height || width > 6 * height {
        return false;
    }
    // A tightly cropped short value can leave just its middle digits
    // detected as a square. Keep the sign and unit when the axis is clear.
    if let [only] = boxes {
        if only.w.max(only.h) * 2 >= only.w.min(only.h) * 3 {
            return false;
        }
    }
    // A narrow list can fill the selection just like a vertical line. Keep
    // distinct wide rows separate, allowing for overlapping detector padding.
    if full.vertical() {
        let mut rows = boxes.iter().filter(|r| 2 * r.w >= 3 * r.h);
        if let Some(first) = rows.next() {
            if rows.any(|r| 4 * r.middle().abs_diff(first.middle()) >= 3 * r.h.max(first.h)) {
                return false;
            }
        }
    }
    let mut spans_height = false;
    let (mut start, mut end) = (width, 0);
    for &area in boxes {
        let mut r = area;
        if full.vertical() {
            r.transpose();
        }
        if (2 * r.y + r.h).abs_diff(height) * 2 > height {
            return false;
        }
        start = start.min(r.x);
        end = end.max(r.x + r.w);
        spans_height |= r.h * 3 >= height * 2;
    }
    spans_height && start * 3 <= height * 2 && (width - end) * 3 <= height * 2
}

fn join_initials(boxes: &mut Vec<Region>) {
    let mut rows = Vec::new();
    for i in 0..boxes.len() {
        let initial = boxes[i];
        if initial.w * 2 > initial.h * 3 || initial.h > initial.w * 3 {
            continue;
        }
        // One box can contain the spaced initials of several consecutive rows.
        // Extend each row separately, keeping its own baseline.
        rows.clear();
        let right = initial.x + initial.w;
        let start = boxes.partition_point(|r| r.middle() < initial.y);
        for (j, row) in boxes.iter().enumerate().skip(start) {
            if row.middle() >= initial.y + initial.h {
                break;
            }
            if row.w >= 2 * row.h
                && (right..=right + 2 * row.h).contains(&row.x)
                && (row.h..=3 * row.h).contains(&(2 * initial.w))
            {
                rows.push(j);
            }
        }
        let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
            continue;
        };
        // Leave unrelated columns intact unless every part is accounted for.
        if initial.y.abs_diff(boxes[first].y) * 2 > boxes[first].h
            || (initial.y + initial.h).abs_diff(boxes[last].y + boxes[last].h) * 2 > boxes[last].h
            || rows.windows(2).any(|pair| {
                let (a, b) = (boxes[pair[0]], boxes[pair[1]]);
                (a.y + a.h).abs_diff(b.y) * 2 > a.h.min(b.h)
            })
        {
            continue;
        }
        for &j in &rows {
            boxes[j].w += boxes[j].x - initial.x;
            boxes[j].x = initial.x;
        }
        boxes[i].w = 0;
    }
    boxes.retain(|r| r.w != 0);
}

// Strongly overlapping crops can include strokes from the adjacent row.
fn separate_overlapping_rows(boxes: &mut [Region]) {
    for i in 1..boxes.len() {
        let (a, b) = (boxes[i - 1], boxes[i]);
        let overlap = (a.y + a.h).saturating_sub(b.y);
        let height = a.h.min(b.h);
        if a.w >= 3 * a.h
            && b.w >= 3 * b.h
            && a.x.abs_diff(b.x) < height
            && overlap * 3 > height
            && overlap * 3 <= 2 * height
        {
            let boundary = ((a.middle() + b.middle()) / 2).clamp(b.y, a.y + a.h);
            boxes[i - 1].h = boundary - a.y;
            boxes[i].y = boundary;
            boxes[i].h = b.y + b.h - boundary;
        }
    }
}

// Join close neighbours from right to left, including detached punctuation.
fn join_fragments(boxes: &mut Vec<Region>, extent: usize) {
    boxes.sort_unstable_by_key(|r| r.x);
    for i in (0..boxes.len()).rev() {
        let (head, rest) = boxes.split_at_mut(i + 1);
        let row = &mut head[i];
        if row.w < 2 * row.h {
            continue;
        }
        let end = row.x + row.w;
        for part in rest {
            if part.x > end + row.h / 2 {
                break;
            }
            if part.w == 0 || part.x + row.h / 2 < end {
                continue;
            }
            let aligned = row.middle().abs_diff(part.middle()) * 4 <= row.h
                && row.h.abs_diff(part.h) * 3 <= row.h;
            let mark = part.w * 2 <= row.h
                && part.h * 2 <= row.h
                && (row.y..row.y + row.h).contains(&part.middle());
            if aligned || mark {
                row.w = end.max(part.x + part.w) - row.x;
                part.w = 0;
                break;
            }
        }
        // A line close to the image border can have punctuation just
        // outside the detector's bounding box.
        let room = extent - row.x - row.w;
        if room <= row.h {
            row.w += room.min(row.h / 6);
        }
    }
    boxes.retain(|r| r.w != 0);
}

// Split on whitespace between columns, then on gaps between stacked blocks
// (e.g. a seal spanning two narrower columns). Ignore overlapping detector margins.
fn order_columns(columns: &mut [Region]) {
    let right_first = |r: &Region| std::cmp::Reverse(r.x + r.w / 2);
    columns.sort_by_key(|r| std::cmp::Reverse(r.x + r.w - r.w / 6));
    let mut rest = columns;
    while let Some(first) = rest.first() {
        let mut left = first.x + first.w / 6;
        let mut n = 1;
        for r in &rest[1..] {
            if r.x + r.w - r.w / 6 <= left {
                break;
            }
            left = left.min(r.x + r.w / 6);
            n += 1;
        }
        let (group, next) = rest.split_at_mut(n);
        group.sort_by_key(|r| r.y);
        let mut stack = group;
        while !stack.is_empty() {
            let n = vertical_span(stack);
            let (band, tail) = stack.split_at_mut(n);
            band.sort_by_key(right_first);
            stack = tail;
        }
        rest = next;
    }
}

fn vertical_span(regions: &[Region]) -> usize {
    let mut bottom = regions[0].y + regions[0].h;
    let mut n = 1;
    for r in &regions[1..] {
        if !r.vertical() || r.y >= bottom {
            break;
        }
        bottom = bottom.max(r.y + r.h);
        n += 1;
    }
    n
}

fn reading_order(mut boxes: &mut [Region]) -> Vec<&[Region]> {
    boxes.sort_unstable_by_key(|r| if r.vertical() { r.y } else { r.middle() });
    let mut lines = Vec::new();
    while let Some(&first) = boxes.first() {
        if first.vertical() {
            let (columns, rest) = boxes.split_at_mut(vertical_span(boxes));
            order_columns(columns);
            lines.extend(columns.chunks(1));
            boxes = rest;
        } else {
            let n = boxes
                .iter()
                .take_while(|r| {
                    !r.vertical() && 2 * (r.middle() - first.middle()) < r.h.min(first.h)
                })
                .count();
            let (row, rest) = boxes.split_at_mut(n);
            row.sort_unstable_by_key(|r| r.x);
            lines.push(row);
            boxes = rest;
        }
    }
    lines
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Detection,
    Forward,
    Reverse,
}

struct Prediction {
    text: String,
    score: f32,
}

pub(super) struct Engine {
    runtime: Runtime,
    dict: Vec<String>,
    celsius: Option<usize>,
    jing: Option<(usize, usize)>,
}

impl Engine {
    pub fn load(paths: &OcrPaths) -> Result<Self, &'static str> {
        let file = std::fs::read_to_string(paths.models.join("dict.txt"))
            .map_err(|_| "无法读取 OCR 字典")?;
        let mut dict = vec![String::new()];
        dict.extend(file.lines().map(str::to_owned));
        if !matches!(dict.len(), 6905 | 18709) {
            return Err("请选择与 PP-OCRv6 模型匹配的字典");
        }
        dict.push(" ".into());
        let runtime = Runtime::load(paths).map_err(|_| "无法加载 OCR 运行库或模型")?;
        let celsius = dict.iter().position(|s| s == "℃");
        let jing = dict
            .iter()
            .position(|s| s == "净")
            .zip(dict.iter().position(|s| s == "凈"));
        Ok(Self {
            runtime,
            dict,
            celsius,
            jing,
        })
    }

    pub fn read(&self, job: &super::Job, cancel: &Cancellation) -> Result<String, &'static str> {
        let frame = &job.frame;
        let full = Region {
            x: 0,
            y: 0,
            w: frame.w as usize,
            h: frame.h as usize,
        };
        let scale = (960. / full.w.max(full.h) as f32).min(1.);
        let side = |n: usize| ((n as f32 * scale / 32.).round() as usize).max(1) * 32;
        let (w, h) = (side(full.w), side(full.h));
        let pixels = resize(frame, full, w, h, w, Input::Detection);
        let prob = self
            .runtime
            .infer(true, pixels, w, h, 0, |prob, _| prob.to_vec())
            .map_err(|_| "检测模型与 PP-OCRv6 不匹配")?;
        if job.sequence.is_none() {
            // Even a blank test image must exercise the recognizer and dictionary.
            return self.recognize(frame, full, Input::Forward).map(|p| p.text);
        }
        let mut boxes = regions(prob, w, h, full);
        // A tight single-line selection may produce one overlapping box per
        // glyph. Keep the full line for orientation and recognition.
        if is_fragmented_line(full, &boxes) {
            boxes.clear();
            boxes.push(full);
        }
        // A wide line can be upright or upside down. A tall line can read in
        // either direction too. Use a long line as evidence, and reuse its text.
        let Some(&probe) = boxes.iter().max_by_key(|r| {
            let (width, height) = r.read_size();
            width.min(height * 24)
        }) else {
            return Ok(String::new());
        };
        let (direction, prediction) = self.direction(frame, probe, cancel)?;
        if direction == Input::Reverse {
            // Sort in reading coordinates so reversing the glyphs also fixes
            // the order of the lines, their indentation and paragraph gaps.
            for r in &mut boxes {
                *r = r.opposite(full);
            }
        }
        let extent = if probe.vertical() { full.h } else { full.w };
        repair_lines(&mut boxes, probe.vertical(), extent);
        let mut output = String::new();
        let mut previous = None;
        for line in reading_order(&mut boxes) {
            let mut parts = vec![];
            for &r in line {
                if cancel.cancelled() {
                    return Err("已取消");
                }
                let source = if direction == Input::Reverse {
                    r.opposite(full)
                } else {
                    r
                };
                let text = if source == probe {
                    prediction.text.clone()
                } else {
                    self.recognize(frame, source, direction)?.text
                };
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            if !parts.is_empty() {
                let mut text = parts.join(" ");
                compact_field_name(&mut text);
                let start = line[0];
                if let Some(last) = previous {
                    output.push_str(separator(job.layout, last, start, &output, &text));
                }
                output.push_str(&text);
                previous = Some(start);
            }
        }
        Ok(output)
    }

    fn direction(
        &self,
        frame: &Frame,
        area: Region,
        cancel: &Cancellation,
    ) -> Result<(Input, Prediction), &'static str> {
        if cancel.cancelled() {
            return Err("已取消");
        }
        let normal = self.recognize(frame, area, Input::Forward)?;
        // Short upside-down numbers can still get a high mean score.
        let (w, h) = area.read_size();
        if normal.score < 0.85 || (w <= 6 * h && normal.score < 0.90) {
            if cancel.cancelled() {
                return Err("已取消");
            }
            let reverse = self.recognize(frame, area, Input::Reverse)?;
            if reverse.score >= 0.65 && reverse.score > normal.score + 0.08 {
                return Ok((Input::Reverse, reverse));
            }
        }
        Ok((Input::Forward, normal))
    }

    fn recognize(
        &self,
        frame: &Frame,
        area: Region,
        direction: Input,
    ) -> Result<Prediction, &'static str> {
        let (width, height) = area.read_size();
        let w = (width * 48).div_ceil(height).clamp(1, 3200);
        let stride = w.max(320);
        let pixels = resize(frame, area, w, 48, stride, direction);
        self.runtime
            .infer(
                false,
                pixels,
                stride,
                48,
                self.dict.len(),
                |scores, input| self.decode(scores, width, height, input, stride),
            )
            .map_err(|_| "识别模型与字典不匹配")
    }

    fn decode(
        &self,
        scores: &[f32],
        width: usize,
        height: usize,
        input: &[f32],
        stride: usize,
    ) -> Prediction {
        let mut text = String::new();
        let (mut prev, mut count, mut confidence) = (0, 0, 0.);
        let steps = scores.chunks_exact(self.dict.len());
        let count_steps = steps.len();
        for (step, row) in steps.enumerate() {
            let mut best = 0;
            for (i, &p) in row.iter().enumerate() {
                if p > row[best] {
                    best = i;
                }
            }
            let (best, score) = resolve_jing(row, best, self.jing);
            if best != 0 && best != prev {
                let symbol = &self.dict[best];
                let degree = symbol == "C"
                    && text.ends_with(|c: char| c.is_ascii_digit())
                    && has_degree_mark(input, stride, (2 * step + 1) * stride / (2 * count_steps));
                append_symbol(
                    &mut text,
                    symbol,
                    self.celsius.map_or(0., |id| row[id]),
                    degree,
                );
                confidence += score;
                count += 1;
            }
            prev = best;
        }
        let mean = confidence / count.max(1) as f32;
        if mean < 0.5 {
            text.clear();
        }
        // A few confident symbols in an otherwise blank long line are weak
        // evidence of direction. Do not change the normal text filter for this.
        let symbols = text.chars().filter(|c| !c.is_whitespace()).count();
        let coverage = (1.5 * symbols as f32 * height as f32 / width as f32).min(1.);
        Prediction {
            text,
            score: mean * coverage,
        }
    }
}

// PP-OCR can split one glyph's probability between 净 and 凈. Resolve the
// competing forms before CTC repeat suppression, leaving 淨 and 浄 alone.
fn resolve_jing(row: &[f32], best: usize, pair: Option<(usize, usize)>) -> (usize, f32) {
    if let Some((standard, variant)) = pair {
        let combined = row[standard] + row[variant];
        // Prefer the common form only if the pair dominates the alternatives
        // and the standard form has support of its own.
        if (best == standard || best == variant) && combined >= 0.90 && row[standard] >= 0.05 {
            return (standard, combined);
        }
    }
    (best, row[best])
}

// Check the upright 48-pixel recognition input immediately before a C.
// A degree sign is a separate, hollow, roughly square superscript. A full
// height digit, baseline punctuation or the two dots of a colon must not match.
fn has_degree_mark(input: &[f32], stride: usize, center: usize) -> bool {
    let left = center.saturating_sub(38);
    let right = (center + 4).min(stride);
    let plane = stride * 48;
    let gray = |x, y| {
        let i: usize = y * stride + x;
        (input[i] + 2. * input[plane + i] + input[2 * plane + i]) * 0.25
    };
    let (mut lo, mut hi) = (1f32, -1f32);
    let mut bg = 0.;
    for x in left..right {
        bg += gray(x, 1);
        for y in 2..45 {
            let v = gray(x, y);
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if hi - lo < 0.2 {
        return false;
    }
    let mid = (hi + lo) * 0.5;
    let dark = bg > mid * (right - left) as f32;
    let ink = |x, y| (gray(x, y) < mid) == dark;
    let (mut start, mut top, mut bottom) = (left, 48, 0);
    for x in left..right {
        let mut blank = true;
        for y in 2..45 {
            if ink(x, y) {
                top = top.min(y);
                bottom = bottom.max(y);
                blank = false;
            }
        }
        if !blank {
            continue;
        }
        let w = x - start;
        if start > left && (5..=18).contains(&w) && bottom <= 26 && top < bottom {
            let h = bottom + 1 - top;
            let (cx, cy) = (start + w / 2, top + h / 2);
            if w.abs_diff(h) <= w / 3
                && !ink(cx, cy)
                && (top..cy).any(|y| ink(cx, y))
                && (cy + 1..=bottom).any(|y| ink(cx, y))
                && (start..cx).any(|u| ink(u, cy))
                && (cx + 1..x).any(|u| ink(u, cy))
            {
                return true;
            }
        }
        (start, top, bottom) = (x + 1, 48, 0);
    }
    false
}

fn append_symbol(text: &mut String, symbol: &str, celsius_score: f32, degree: bool) {
    // Without a visible ring, only accept a near-tied model prediction
    // for a signed number. Leave ordinary alphanumeric codes intact.
    if symbol == "C" && (degree || (celsius_score >= 0.4 && ends_with_signed_number(text))) {
        text.push('℃');
        return;
    }
    if matches!(symbol, "℃" | "℉") && text.ends_with(['°', 'º']) {
        text.pop();
    }
    text.push_str(symbol);
}

fn ends_with_signed_number(text: &str) -> bool {
    if !text.ends_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let prefix = text.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    prefix
        .strip_suffix(['-', '+', '−'])
        .is_some_and(|before| !before.ends_with(|c: char| c.is_ascii_alphanumeric()))
}

// Only compact short Chinese keys. Spaces inside values, codes and ordinary
// prose may be meaningful.
fn field_name(line: &str) -> Option<&str> {
    let (key, _) = line.split_once([':', '：'])?;
    let mut count = 0;
    for c in key.chars().filter(|c| !c.is_whitespace()) {
        if !matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}') {
            return None;
        }
        count += 1;
    }
    (2..=12).contains(&count).then_some(key)
}

fn compact_field_name(line: &mut String) {
    if let Some(key) = field_name(line) {
        if key.contains(char::is_whitespace) {
            line.replace_range(..key.len(), &key.replace(char::is_whitespace, ""));
        }
    }
}

fn separator(layout: u16, last: Region, next: Region, text: &str, line: &str) -> &'static str {
    if layout == 0 {
        return "\r\n";
    }
    if field_name(line).is_some() {
        return if layout == 1 { "\r\n" } else { " " };
    }
    if layout == 1 {
        let height = last.read_size().1.max(next.read_size().1);
        let (gap, indented) = if last.vertical() && next.vertical() {
            (
                (last.x + last.w / 2).saturating_sub(next.x + next.w / 2),
                next.y > last.y + height,
            )
        } else {
            (
                next.middle().saturating_sub(last.middle()),
                next.x > last.x + height,
            )
        };
        let large_gap = gap * 2 > height * 3;
        let list_item = line.starts_with(['•', '·', '●']) || line.starts_with("- ");
        if last.vertical() != next.vertical()
            || large_gap
            || (indented && !text.ends_with(['、', '，', ',']))
            || list_item
            || text.ends_with(['。', '！', '？', '：', '.', '!', '?', ':'])
        {
            return "\r\n";
        }
    }
    let latin = |c: char| c.is_ascii_alphanumeric();
    if line.starts_with(latin)
        && (text.ends_with(latin) || text.ends_with([',', ';', '.', ':', '!', '?', ')', ']']))
    {
        " "
    } else {
        ""
    }
}

#[test]
fn ocr_competing_jing_forms_share_one_ctc_label() {
    let pair = Some((1, 2));
    let ambiguous = [0., 0.31, 0.69, 0.];
    assert_eq!(resolve_jing(&ambiguous, 2, pair), (1, 1.));
    assert_eq!(resolve_jing(&[0., 0.08, 0.92, 0.], 2, pair), (1, 1.));
    assert_eq!(resolve_jing(&[0., 0.1, 0.6, 0.3], 2, pair), (2, 0.6));
    assert_eq!(resolve_jing(&[0., 0.69, 0.31, 0.], 1, pair), (1, 1.));
    assert_eq!(resolve_jing(&[0., 0.01, 0.99, 0.], 2, pair), (2, 0.99));
    assert_eq!(resolve_jing(&[0., 0.2, 0.1, 0.7], 3, pair), (3, 0.7));
    assert_eq!(resolve_jing(&ambiguous, 2, None), (2, 0.69));
}

#[test]
fn ocr_degree_mark_distinguishes_rings_from_digits_and_punctuation() {
    let stride = 96;
    let sample = |y: i32, filled: bool, inverted: bool| {
        let mut input = vec![0.; 3 * 48 * stride];
        for (i, v) in input.iter_mut().enumerate() {
            let col = (i % stride) as i32;
            let row = ((i / stride) % 48) as i32;
            let radius = (col - 42).pow(2) + (row - y).pow(2);
            let mark = radius <= 36 && (filled || radius >= 12);
            let stroke = (col == 28 || col == 54) && (6..=38).contains(&row);
            *v = if (mark || stroke) ^ inverted { -1. } else { 1. };
        }
        has_degree_mark(&input, stride, 60)
    };
    for inverted in [false, true] {
        assert!(sample(12, false, inverted));
        assert!(!sample(12, true, inverted));
        assert!(!sample(30, false, inverted));
    }
    let mut value = String::from("25");
    append_symbol(&mut value, "C", 0.12, true);
    assert_eq!(value, "25℃");
}

#[test]
fn ocr_temperature_uses_model_evidence_and_preserves_codes() {
    for (prefix, symbol, score, expected) in [
        ("温度-12.5", "C", 0.45, "温度-12.5℃"),
        ("-12", "C", 0.01, "-12C"),
        ("A-12", "C", 0.45, "A-12C"),
        ("12", "C", 0.45, "12C"),
        ("12°", "℃", 0.95, "12℃"),
        ("12°", "C", 0.95, "12°C"),
        ("12°", "℉", 0., "12℉"),
    ] {
        let mut text = prefix.to_owned();
        append_symbol(&mut text, symbol, score, false);
        assert_eq!(text, expected);
    }
}

#[test]
fn ocr_fragmented_short_line_must_fill_the_selection() {
    let full = Region {
        x: 0,
        y: 0,
        w: 50,
        h: 120,
    };
    let mut parts = [
        Region {
            x: 8,
            y: 0,
            w: 36,
            h: 45,
        },
        Region {
            x: 2,
            y: 40,
            w: 46,
            h: 72,
        },
    ];
    assert!(is_fragmented_line(full, &parts));
    let middle = Region {
        x: 1,
        y: 24,
        w: 48,
        h: 65,
    };
    assert!(is_fragmented_line(full, &[middle]));
    assert!(!is_fragmented_line(full, &[Region { h: 93, ..middle }]));
    parts[1].h = 20;
    assert!(!is_fragmented_line(full, &parts));
    parts[1] = Region {
        x: 0,
        y: 45,
        w: 14,
        h: 75,
    };
    assert!(!is_fragmented_line(full, &parts));
}

#[test]
fn narrow_list_keeps_rows_but_stacked_glyphs_still_form_a_column() {
    let rect = |x, y, w, h| Region { x, y, w, h };
    let full = rect(0, 0, 83, 247);
    let mut rows = vec![
        rect(9, 0, 62, 37),
        rect(9, 31, 63, 41),
        rect(9, 66, 63, 41),
        rect(9, 102, 62, 38),
        rect(9, 136, 62, 40),
        rect(2, 204, 76, 41),
    ];
    assert!(!is_fragmented_line(full, &rows));
    repair_lines(&mut rows, false, full.w);
    assert_eq!(reading_order(&mut rows).len(), 6);

    let glyphs = [0, 61, 122, 183].map(|y| rect(10, y, 63, 64));
    assert!(is_fragmented_line(full, &glyphs));
}

#[test]
fn reading_order_joins_spaced_initials_in_both_orientations() {
    let rect = |x, y, w, h| Region { x, y, w, h };
    for sideways in [false, true] {
        for stacked in [false, true] {
            let mut boxes = vec![
                rect(52, 30, 160, 20),
                rect(50, 10, 90, 20),
                rect(10, 50, 130, 20),
            ];
            if stacked {
                boxes.push(rect(10, 9, 20, 42));
            } else {
                boxes.extend([rect(10, 29, 21, 22), rect(10, 9, 20, 22)]);
            }
            if sideways {
                for r in &mut boxes {
                    r.y = 80 - r.y - r.h;
                    r.transpose();
                }
            }
            repair_lines(&mut boxes, sideways, 250);
            let rows: Vec<_> = reading_order(&mut boxes)
                .into_iter()
                .map(|line| {
                    assert_eq!(line.len(), 1);
                    let r = line[0];
                    if sideways {
                        (r.y, r.h)
                    } else {
                        (r.x, r.w)
                    }
                })
                .collect();
            assert_eq!(rows, [(10, 130), (10, 202), (10, 130)]);
        }
    }
}

#[test]
fn reading_order_keeps_unrelated_boxes_and_joins_nearby_fragments() {
    let rect = |x, y, w, h| Region { x, y, w, h };
    let mut boxes = vec![
        rect(10, 5, 20, 40),
        rect(48, 5, 110, 20),
        rect(166, 5, 80, 20),
        rect(247, 18, 5, 5),
        rect(310, 5, 65, 20),
    ];
    repair_lines(&mut boxes, false, 400);
    let spans: Vec<_> = boxes.iter().map(|r| (r.x, r.w)).collect();
    assert_eq!(spans, [(10, 20), (48, 204), (310, 65)]);
    let mut rows = [rect(5, 5, 200, 30), rect(7, 18, 260, 40)];
    separate_overlapping_rows(&mut rows);
    assert_eq!(rows[0].y + rows[0].h, rows[1].y);
    assert_eq!(rows[1].y + rows[1].h, 58);
}

#[test]
fn vertical_reading_order_handles_stacked_and_side_by_side_columns() {
    let mut boxes = [
        Region {
            x: 10,
            y: 125,
            w: 24,
            h: 170,
        },
        Region {
            x: 32,
            y: 126,
            w: 24,
            h: 150,
        },
        Region {
            x: 70,
            y: 5,
            w: 55,
            h: 300,
        },
        Region {
            x: 9,
            y: 10,
            w: 46,
            h: 95,
        },
        Region {
            x: 60,
            y: 335,
            w: 50,
            h: 20,
        },
        Region {
            x: 10,
            y: 336,
            w: 40,
            h: 20,
        },
    ];
    let lines = reading_order(&mut boxes);
    let xs: Vec<Vec<_>> = lines
        .iter()
        .map(|line| line.iter().map(|r| r.x).collect())
        .collect();
    assert_eq!(xs, [vec![70], vec![9], vec![32], vec![10], vec![10, 60]]);
    assert_eq!(separator(0, lines[2][0], lines[3][0], "甲", "乙"), "\r\n");
    assert_eq!(separator(1, lines[2][0], lines[3][0], "甲", "乙"), "");
    assert_eq!(separator(1, lines[1][0], lines[2][0], "甲", "乙"), "\r\n");
    assert_eq!(separator(2, lines[1][0], lines[2][0], "甲", "乙"), "");
}

#[test]
fn output_layout_preserves_paragraphs_and_word_boundaries() {
    let first = Region {
        x: 0,
        y: 0,
        w: 160,
        h: 20,
    };
    let next = Region { y: 22, ..first };
    let distant = Region { y: 60, ..first };
    assert_eq!(separator(0, first, next, "第一", "行"), "\r\n");
    assert_eq!(separator(1, first, next, "一段", "中文"), "");
    assert_eq!(separator(1, first, next, "Nock", "OCR"), " ");
    assert_eq!(separator(1, first, distant, "标题", "正文"), "\r\n");
    assert_eq!(separator(1, first, next, "第一段。", "第二段"), "\r\n");
    assert_eq!(separator(2, first, distant, "第一段。", "第二段"), "");
    assert_eq!(separator(2, first, distant, "First.", "Second"), " ");
    let mut label = String::from("编 号：AB 123");
    compact_field_name(&mut label);
    assert_eq!(label, "编号：AB 123");
    assert_eq!(separator(1, first, next, "上一行", &label), "\r\n");
    assert_eq!(separator(2, first, next, "上一行", &label), " ");
    assert_eq!(
        separator(1, first, Region { x: 50, ..next }, "甲、", "乙"),
        ""
    );
    let mut latin = String::from("Part No: AB 123");
    compact_field_name(&mut latin);
    assert_eq!(latin, "Part No: AB 123");
}

// Bilinear resize to channel-first floats, with zero padding to the right.
fn resize(frame: &Frame, r: Region, w: usize, h: usize, stride: usize, input: Input) -> Vec<f32> {
    let det = input == Input::Detection;
    let bytes = &frame.bytes[54..];
    let mut data = vec![0.; 3 * stride * h];
    let coord = |i: usize, src: usize, dst: usize| {
        // Flip both axes of the active crop, never the right-hand padding.
        let i = if input == Input::Reverse {
            dst - 1 - i
        } else {
            i
        };
        let x = ((i as f32 + 0.5) * src as f32 / dst as f32 - 0.5).clamp(0., (src - 1) as f32);
        (x as usize, (x as usize + 1).min(src - 1), x.fract())
    };
    // Sample tall recognition crops 90° counterclockwise directly into the
    // input tensor. Detection always sees the original screenshot orientation.
    let vertical = !det && r.vertical();
    let (src_w, src_h) = if vertical { (r.h, r.w) } else { (r.w, r.h) };
    let pitch = frame.w as usize;
    let step = if vertical { pitch } else { 1 };
    let xs: Vec<_> = (0..w)
        .map(|x| {
            let (a, b, t) = coord(x, src_w, w);
            (4 * a * step, 4 * b * step, t)
        })
        .collect();
    let offset = |y| 4 * (r.y * pitch + r.x + if vertical { r.w - 1 - y } else { y * pitch });
    for y in 0..h {
        let (y0, y1, dy) = coord(y, src_h, h);
        let (y0, y1) = (offset(y0), offset(y1));
        for (x, &(x0, x1, dx)) in xs.iter().enumerate() {
            for c in 0..3 {
                let row =
                    |sy| (1. - dx) * bytes[sy + c + x0] as f32 + dx * bytes[sy + c + x1] as f32;
                let value = ((1. - dy) * row(y0) + dy * row(y1)) / 255.;
                data[(c * h + y) * stride + x] = if det {
                    (value - [0.485, 0.456, 0.406][c]) / [0.229, 0.224, 0.225][c]
                } else {
                    value * 2. - 1.
                };
            }
        }
    }
    data
}

fn regions(mut prob: Vec<f32>, w: usize, h: usize, full: Region) -> Vec<Region> {
    let mut boxes = vec![];
    let mut queue = vec![];
    for i in 0..prob.len() {
        if prob[i] <= 0.2 {
            continue;
        }
        let (mut left, top) = (i % w, i / w);
        let (mut right, mut bottom) = (left, top);
        let mut score = prob[i];
        prob[i] = 0.;
        queue.clear();
        queue.push(i);
        let mut pos = 0;
        while pos < queue.len() {
            let (x, y) = (queue[pos] % w, queue[pos] / w);
            pos += 1;
            left = left.min(x);
            right = right.max(x);
            bottom = bottom.max(y);
            for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let next = yy * w + xx;
                    if prob[next] > 0.2 {
                        score += prob[next];
                        prob[next] = 0.;
                        queue.push(next);
                    }
                }
            }
        }
        let (bw, bh) = (right + 1 - left, bottom + 1 - top);
        if bw.min(bh) < 3 || score < 0.45 * queue.len() as f32 {
            continue;
        }
        let pad = 0.7 * (bw * bh) as f32 / (bw + bh) as f32;
        let project = |start: usize, end: usize, src: usize, dst: usize| {
            let scale = dst as f32 / src as f32;
            let origin = ((start as f32 - pad) * scale) as usize;
            let limit = (((end as f32 + 1. + pad) * scale).ceil() as usize).min(dst);
            (origin, limit - origin)
        };
        let (x, width) = project(left, right, w, full.w);
        let (y, height) = project(top, bottom, h, full.h);
        // Long columns get generous padding from the detector. Keep adjacent
        // strokes out of the crop, but never trim a tightly selected edge.
        let trim = if height >= 4 * width && x > 0 && x + width < full.w {
            width / 16
        } else {
            0
        };
        boxes.push(Region {
            x: x + trim,
            y,
            w: width - trim * 2,
            h: height,
        });
        if boxes.len() == 3000 {
            break;
        }
    }
    boxes
}
