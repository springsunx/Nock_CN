//! Region annotations stay in monitor pixels. The toolbar never enters the exported image.
use super::*;
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_TEXT_RANGE};

const INKS: [Color; 7] = [
    Color::rgb(255, 65, 73),
    Color::rgb(255, 149, 38),
    Color::rgb(255, 217, 50),
    Color::rgb(44, 200, 108),
    Color::rgb(50, 143, 255),
    Color::rgb(255, 255, 255),
    Color::rgb(15, 16, 19),
];
const WIDTHS: [f32; 3] = [2., 4., 7.];
type Pen = (u8, u8);

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Box,
    Oval,
    Arrow,
    Brush,
    Text,
    Mosaic,
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Draw(Tool),
    Palette,
    Ink(u8),
    Width(u8),
    Undo,
    Redo,
    Save,
    Cancel,
    Copy,
}
use Button::*;
use Tool::*;

const BAR: [Button; 12] = [
    Draw(Box),
    Draw(Oval),
    Draw(Arrow),
    Draw(Brush),
    Draw(Text),
    Draw(Mosaic),
    Palette,
    Undo,
    Redo,
    Save,
    Cancel,
    Copy,
];

pub(super) enum Event {
    Idle,
    Redraw,
    Type(POINT),
    Save,
    Cancel,
    Copy,
}

struct Mark {
    tool: Tool,
    pen: Pen,
    a: POINT,
    b: POINT,
    points: Vec<POINT>,
    label: Option<IDWriteTextLayout>,
}

fn xy(p: POINT) -> (f32, f32) {
    (p.x as f32, p.y as f32)
}

fn arrow(g: &Gfx, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dy);
    if len < 1. {
        return;
    }
    let size = (width * 4.5).min(len * 0.65);
    let (x, y) = (dx * size / len, dy * size / len);
    let base = (b.0 - x, b.1 - y);
    g.line(a, (b.0 - x * 0.72, b.1 - y * 0.72), width, c);
    g.fill_poly(
        &[
            b,
            (base.0 - y * 0.44, base.1 + x * 0.44),
            (base.0 + x * 0.22, base.1 + y * 0.22),
            (base.0 + y * 0.44, base.1 - x * 0.44),
        ],
        c,
    );
}

impl Mark {
    fn new(tool: Tool, pen: Pen, a: POINT) -> Self {
        Self {
            tool,
            pen,
            a,
            b: a,
            points: Vec::new(),
            label: None,
        }
    }

    fn extend(&mut self, p: POINT) {
        if p == self.b {
            return;
        }
        if self.tool == Brush {
            // Keep corners and reversals, not every mouse sample along a straight line.
            let straight = self.points.last().is_some_and(|last| {
                let (dx, dy) = (self.b.x - last.x, self.b.y - last.y);
                let (u, v) = (p.x - self.b.x, p.y - self.b.y);
                i64::from(dx) * i64::from(v) == i64::from(dy) * i64::from(u)
                    && (dx.signum(), dy.signum()) == (u.signum(), v.signum())
            });
            if !straight {
                self.points.push(self.b);
            }
        }
        self.b = p;
    }

    fn draw(&self, g: &Gfx, editor: &Editor) {
        let c = INKS[self.pen.0 as usize];
        let width = WIDTHS[self.pen.1 as usize] * editor.scale;
        let (x, y) = xy(self.a);
        let (u, v) = xy(self.b);
        let r = Rect::new(x.min(u), y.min(v), (u - x).abs(), (v - y).abs());
        match self.tool {
            Box => g.stroke_rrect(r, 0., c, width),
            Oval => g.stroke_ellipse(r, c, width),
            Arrow => arrow(g, (x, y), (u, v), width, c),
            Brush => {
                let mut last = self.a;
                for &p in self.points.iter().skip(1).chain(std::iter::once(&self.b)) {
                    if last != p {
                        g.line(xy(last), xy(p), width, c);
                    }
                    let (a, b) = xy(last);
                    g.fill_circle(a, b, width * 0.5, c);
                    last = p;
                }
                g.fill_circle(u, v, width * 0.5, c);
            }
            Text => {
                if let Some(label) = &self.label {
                    g.draw_layout(label, x, y, c);
                }
            }
            Mosaic => {
                let region = Rect::new(r.x, r.y, r.w + 1., r.h + 1.);
                if let Some(image) = &editor.mosaic {
                    g.clipped(region, || g.draw_pixelated(image, editor.region));
                } else {
                    // Never leave the original text visible if bitmap creation failed.
                    g.fill_rrect(region, 0., INKS[6]);
                }
            }
        }
    }
}

pub(super) const TEXT_TIMER: usize = 1;

enum Tap {
    None,
    Canvas(usize), // Mark count before the first click, including possible pen jitter.
    Text(POINT),
    CopyOnRelease,
}

pub(super) struct Editor {
    region: Rect,
    scale: f32,
    tool: Tool,
    pub(super) pen: Pen,
    marks: Vec<Mark>,
    redo: Vec<Mark>,
    active: Option<Mark>,
    mosaic: Option<ID2D1Bitmap>,
    bar: Rect,
    palette: Rect,
    open: bool,
    hot: Option<Button>,
    pressed: Option<Button>,
    tap: Tap,
}

impl Editor {
    pub(super) unsafe fn input(&mut self, msg: &MSG, bounds: RECT, crosshair: Option<&Crosshair>) -> Event {
        if matches!(self.tap, Tap::Text(_))
            && matches!(
                msg.message,
                WM_TIMER | WM_KEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
            )
        {
            let _ = KillTimer(Some(msg.hwnd), TEXT_TIMER);
        }
        if msg.message == WM_TIMER {
            return self.finish_text_tap();
        }
        if msg.message == WM_KEYDOWN {
            self.tap = Tap::None;
            return self.key(
                VIRTUAL_KEY(msg.wParam.0 as u16),
                GetKeyState(VK_CONTROL.0 as i32) < 0,
            );
        }
        let p = local_point(msg.pt, bounds);
        if self.over_controls(p) && self.active.is_none() {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
        } else {
            SetCursor(
                crosshair
                    .map(|c| c.0)
                    .or_else(|| LoadCursorW(None, IDC_CROSS).ok()),
            );
        }
        let event = self.mouse(msg.message, p);
        // A modal text prompt would swallow the second click.
        if matches!(self.tap, Tap::Text(_))
            && msg.message == WM_LBUTTONUP
            && SetTimer(Some(msg.hwnd), TEXT_TIMER, GetDoubleClickTime(), None) == 0
        {
            return self.finish_text_tap();
        }
        event
    }

    fn finish_text_tap(&mut self) -> Event {
        if let Tap::Text(p) = self.tap {
            self.tap = Tap::None;
            return Event::Type(p);
        }
        Event::Idle
    }

    pub(super) fn new(area: RECT, scale: f32, pen: Pen, frame: &Frame, g: &Gfx) -> Self {
        let (w, h) = (area.right - area.left, area.bottom - area.top);
        let region = Rect::new(area.left as f32, area.top as f32, w as f32, h as f32);
        let scale = scale.min(frame.w as f32 / 436.).min(frame.h as f32 / 110.);
        let (sw, sh) = (frame.w as f32 / scale, frame.h as f32 / scale);
        let right = (area.right as f32 / scale).max(428.).min(sw - 8.);
        let bottom = area.bottom as f32 / scale;
        let top = area.top as f32 / scale;
        let y = if bottom + 58. <= sh {
            bottom + 8.
        } else if top >= 58. {
            top - 50.
        } else {
            sh - 50.
        };
        let bar = Rect::new(right - 420., y, 420., 42.);
        let palette = Rect::new(right - 308., if y >= 58. { y - 48. } else { y + 48. }, 308., 40.);
        // A single tiny bitmap for all pixelation strokes, sampled inside this selection only.
        let block = (14. * scale).round().max(1.) as i32;
        let (cols, rows) = ((w / block).max(1), (h / block).max(1));
        let mut pixels = Vec::with_capacity((cols * rows * 4) as usize);
        for j in 0..rows {
            let y = area.top + (2 * j + 1) * h / (2 * rows);
            for i in 0..cols {
                let x = area.left + (2 * i + 1) * w / (2 * cols);
                let pos = 54 + ((y * frame.w + x) * 4) as usize;
                pixels.extend_from_slice(&frame.bytes[pos..pos + 4]);
            }
        }
        let mosaic = g.bitmap_from_bgrx(cols as u32, rows as u32, &pixels).ok();
        Self {
            region,
            scale,
            tool: Box,
            pen: (pen.0.min(6), pen.1.min(2)),
            marks: Vec::new(),
            redo: Vec::new(),
            active: None,
            mosaic,
            bar,
            palette,
            open: false,
            hot: None,
            pressed: None,
            tap: Tap::None,
        }
    }

    fn buttons(&self) -> impl Iterator<Item = (Button, Rect)> + '_ {
        let main = BAR.iter().enumerate().map(|(i, &button)| {
            let gap = (i >= 7) as i32 + (i >= 9) as i32;
            (
                button,
                Rect::new(
                    self.bar.x + 6. + i as f32 * 33. + gap as f32 * 6.,
                    self.bar.y + 5.,
                    32.,
                    32.,
                ),
            )
        });
        main.chain((0..if self.open { 10 } else { 0 }).map(|i| {
            let button = if i < 7 { Ink(i) } else { Width(i - 7) };
            (
                button,
                Rect::new(
                    self.palette.x + 4. + i as f32 * 30.,
                    self.palette.y + 5.,
                    30.,
                    30.,
                ),
            )
        }))
    }

    fn over_controls(&self, p: POINT) -> bool {
        let (x, y) = (p.x as f32 / self.scale, p.y as f32 / self.scale);
        self.bar.contains(x, y) || self.open && self.palette.contains(x, y)
    }

    fn push(&mut self, mark: Mark) {
        self.marks.push(mark);
        self.redo.clear();
    }

    fn add_text(&mut self, g: &Gfx, p: POINT, text: &str) {
        let mut mark = Mark::new(Text, self.pen, p);
        let units: Vec<_> = text.encode_utf16().collect();
        let width = self.region.x + self.region.w - p.x as f32;
        if let Ok(label) = g.wrapped_layout(&units, width) {
            let size = [16., 23., 32.][self.pen.1 as usize] * self.scale;
            unsafe {
                let _ = label.SetFontSize(
                    size,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: units.len() as u32,
                    },
                );
            }
            mark.label = Some(label);
            self.push(mark);
        }
    }

    fn click(&mut self, button: Button) -> Event {
        self.open = button == Palette && !self.open;
        match button {
            Draw(t) => self.tool = t,
            Palette => {}
            Ink(i) => self.pen.0 = i,
            Width(i) => self.pen.1 = i,
            Undo => {
                if let Some(mark) = self.marks.pop() {
                    self.redo.push(mark);
                }
            }
            Redo => {
                if let Some(mark) = self.redo.pop() {
                    self.marks.push(mark);
                }
            }
            Save => return Event::Save,
            Cancel => return Event::Cancel,
            Copy => return Event::Copy,
        }
        Event::Redraw
    }

    fn key(&mut self, key: VIRTUAL_KEY, ctrl: bool) -> Event {
        if key == VK_ESCAPE {
            return Event::Cancel;
        }
        if self.active.is_some() {
            return Event::Idle;
        }
        match key {
            VK_RETURN => Event::Copy,
            VK_C if ctrl => Event::Copy,
            VK_S if ctrl => Event::Save,
            VK_Z if ctrl => self.click(Undo),
            VK_Y if ctrl => self.click(Redo),
            _ => Event::Idle,
        }
    }

    fn mouse(&mut self, m: u32, p: POINT) -> Event {
        if matches!(self.tap, Tap::CopyOnRelease) {
            if m == WM_LBUTTONUP {
                self.tap = Tap::None;
                return Event::Copy;
            }
            return Event::Idle;
        }
        let (x, y) = xy(p);
        let hot = self
            .buttons()
            .find(|(_, r)| r.contains(x / self.scale, y / self.scale))
            .map(|(b, _)| b);
        let changed = self.hot != hot;
        self.hot = hot;
        if matches!(m, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
            let first = std::mem::replace(&mut self.tap, Tap::None);
            self.pressed = hot;
            if !self.over_controls(p) {
                if m == WM_LBUTTONDBLCLK && !matches!(first, Tap::None) {
                    if let Tap::Canvas(count) = first {
                        self.marks.truncate(count);
                    }
                    self.tap = Tap::CopyOnRelease;
                    return Event::Redraw;
                }
                self.tap = Tap::Canvas(self.marks.len());
                self.open = false;
                if self.region.contains(x, y) {
                    self.active = Some(Mark::new(self.tool, self.pen, p));
                }
            }
        } else if let Some(mark) = &mut self.active {
            let r = self.region;
            let point = POINT {
                x: x.clamp(r.x, r.x + r.w - 1.) as i32,
                y: y.clamp(r.y, r.y + r.h - 1.) as i32,
            };
            if m == WM_MOUSEMOVE && point == mark.b && !changed {
                return Event::Idle;
            }
            mark.extend(point);
            if (mark.a.x - point.x).abs() > 2 || (mark.a.y - point.y).abs() > 2 {
                self.tap = Tap::None;
            }
            if m == WM_LBUTTONUP {
                let mark = self.active.take().unwrap();
                if mark.tool == Text {
                    if matches!(self.tap, Tap::None) {
                        return Event::Type(mark.a);
                    }
                    self.tap = Tap::Text(mark.a);
                    return Event::Redraw;
                }
                if mark.tool == Brush || mark.a != mark.b {
                    self.push(mark);
                }
            }
        } else if m == WM_LBUTTONUP {
            if let Some(b) = self.pressed.take().filter(|b| Some(*b) == hot) {
                return self.click(b);
            }
        } else if !changed {
            return Event::Idle;
        }
        Event::Redraw
    }

    pub(super) fn annotated(&self) -> bool {
        !self.marks.is_empty()
    }

    pub(super) fn draw_marks(&self, g: &Gfx) {
        g.clipped(self.region, || {
            for mark in self.marks.iter().chain(self.active.iter()) {
                mark.draw(g, self);
            }
        });
    }

    pub(super) fn toolbar(&self, g: &Gfx, screen: RECT) {
        g.scaled(0., 0., self.scale, self.scale, || {
            let panel = |r: Rect| {
                g.fill_rrect(r, 11., Color::rgb(27, 30, 36));
                g.stroke_rrect(r, 11., Color::white(0.19), 1.);
            };
            panel(self.bar);
            if self.open {
                panel(self.palette);
            }
            for (b, r) in self.buttons() {
                let selected = b == Draw(self.tool) || b == Palette && self.open;
                let disabled = b == Undo && self.marks.is_empty() || b == Redo && self.redo.is_empty();
                let hover = self.hot == Some(b) && self.active.is_none() && !disabled;
                if selected || hover {
                    g.fill_rrect(
                        r,
                        7.,
                        if selected {
                            DEFAULT_ACCENT.fade(0.24)
                        } else {
                            Color::white(0.12)
                        },
                    );
                }
                let c = if selected {
                    DEFAULT_ACCENT
                } else {
                    Color::white(if disabled { 0.28 } else { 0.93 })
                };
                let (x, y) = (r.cx(), r.cy());
                let icon = |s, color| g.icon(s, r, &g.fonts.icon18, color);
                let glyph = Rect::new(x - 8., y - 6., 16., 12.);
                let hint = match b {
                    Draw(Box) => {
                        g.stroke_rrect(glyph, 1., c, 1.7);
                        "矩形"
                    }
                    Draw(Oval) => {
                        g.stroke_ellipse(glyph, c, 1.7);
                        "椭圆"
                    }
                    Draw(Arrow) => {
                        arrow(g, (x - 7., y + 7.), (x + 8., y - 8.), 2., c);
                        "箭头"
                    }
                    Draw(Brush) => {
                        icon('\u{E70F}', c);
                        "画笔"
                    }
                    Draw(Text) => {
                        g.text("T", r, &g.fonts.title, c, Align::Center);
                        "文字"
                    }
                    Draw(Mosaic) => {
                        for n in 0..9 {
                            let tile = Rect::new(
                                x - 8. + (n % 3) as f32 * 5.5,
                                y - 8. + (n / 3) as f32 * 5.5,
                                5.,
                                5.,
                            );
                            g.fill_rrect(tile, 0.5, c.fade(if n % 2 == 0 { 1. } else { 0.48 }));
                        }
                        "马赛克"
                    }
                    Palette | Ink(_) => {
                        let i = if let Ink(i) = b { i } else { self.pen.0 };
                        g.fill_circle(x, y, 8., INKS[i as usize]);
                        if b == Palette || i == self.pen.0 {
                            g.stroke_ellipse(Rect::new(x - 10., y - 10., 20., 20.), Color::white(0.9), 1.2);
                        }
                        "颜色和粗细"
                    }
                    Width(i) => {
                        g.fill_circle(x, y, WIDTHS[i as usize] * 0.8 + 0.7, c);
                        if i == self.pen.1 {
                            g.stroke_ellipse(Rect::new(x - 10., y - 10., 20., 20.), DEFAULT_ACCENT, 1.5);
                        }
                        "粗细"
                    }
                    Undo => {
                        icon('\u{E7A7}', c);
                        "撤销  Ctrl+Z"
                    }
                    Redo => {
                        icon('\u{E7A6}', c);
                        "重做  Ctrl+Y"
                    }
                    Save => {
                        icon('\u{E74E}', c);
                        "另存为 PNG  Ctrl+S"
                    }
                    Cancel => {
                        icon('\u{E711}', Color::rgb(255, 132, 132));
                        "取消  Esc"
                    }
                    Copy => {
                        icon('\u{E73E}', Color::rgb(100, 225, 150));
                        "复制  Enter 或双击画面"
                    }
                };
                if matches!(b, Undo | Save) {
                    g.line((r.x - 3., y - 9.), (r.x - 3., y + 9.), 1., Color::white(0.17));
                }
                if hover && !self.open {
                    let w = g.text_width(hint, &g.fonts.small) + 20.;
                    let left = (x - w / 2.).clamp(4., screen.right as f32 / self.scale - w - 4.);
                    let top = if self.bar.y >= 36. {
                        self.bar.y - 32.
                    } else {
                        self.bar.y + 48.
                    };
                    let tip = Rect::new(left, top, w, 25.);
                    panel(tip);
                    g.text(hint, tip, &g.fonts.small, Color::white(1.), Align::Center);
                }
            }
        });
    }
}

impl Picker {
    pub(super) fn editor_dialog(&mut self, hwnd: HWND, event: Event, options: &mut EditOptions) {
        if let Event::Type(at) = event {
            let text = crate::forms::edit(
                hwnd,
                "添加文字",
                '\u{E8D2}',
                vec![crate::forms::text("文字", "")],
                "颜色和字号跟随标注工具栏的设置。",
                |v| v[0].trim().is_empty().then_some("请输入文字"),
            );
            if let (Some(text), Some(editor), Some(canvas)) = (text, &mut self.editor, &self.canvas) {
                editor.add_text(&canvas.gfx, at, &text[0]);
            }
        } else if let Event::Save = event {
            options.save = history::choose_png(hwnd);
            self.finished |= options.save.is_some();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click_button(e: &mut Editor, button: Button) -> Event {
        let (_, r) = e.buttons().find(|(b, _)| *b == button).unwrap();
        let pt = POINT {
            x: (r.cx() * e.scale) as i32,
            y: (r.cy() * e.scale) as i32,
        };
        e.mouse(WM_LBUTTONDOWN, pt);
        e.mouse(WM_LBUTTONUP, pt)
    }

    #[test]
    fn brush_keeps_turns_and_backtracking() {
        let pt = |x, y| POINT { x, y };
        let mut pen = Mark::new(Brush, (0, 0), pt(0, 0));
        for p in [pt(1, 1), pt(4, 4), pt(2, 2), pt(2, 1), pt(2, 0)] {
            pen.extend(p);
        }
        assert_eq!(pen.points, [pt(0, 0), pt(4, 4), pt(2, 2)]);
        assert_eq!(pen.b, pt(2, 0));
    }

    #[test]
    #[ignore = "Direct2D with a synthetic image, no desktop or clipboard access"]
    fn capture_editor_tools_history_and_clean_export() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut frame = Frame::new(800, 500).unwrap();
        for (i, p) in frame.bytes[54..].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (i % 800, i / 800);
            let v = if (475..670).contains(&x) && (235..280).contains(&y) {
                ((x * 11 + y * 7) % 200 + 30) as u8
            } else {
                238
            };
            p.copy_from_slice(&[v, v, v, 255]);
        }
        let mut picker = Picker::new(frame, vec![], 1.);
        picker.canvas = Some(Canvas::new(&picker.frame).unwrap());
        picker.area = Some(RECT {
            left: 80,
            top: 65,
            right: 720,
            bottom: 370,
        });
        picker.finished = true;
        assert!(!picker.begin_edit(WPARAM(0), (0, 1)));
        picker.mode = CaptureMode::Ocr;
        assert!(!picker.begin_edit(WPARAM(4), (0, 1)));
        picker.mode = CaptureMode::Region;
        picker.edit_default = true;
        assert!(!picker.begin_edit(WPARAM(4), (0, 1)));
        assert!(picker.begin_edit(WPARAM(0), (0, 1)));
        let e = picker.editor.as_mut().unwrap();
        let g = &picker.canvas.as_ref().unwrap().gfx;
        let drag = |e: &mut Editor, tool, a, b| {
            click_button(e, Draw(tool));
            e.mouse(WM_LBUTTONDOWN, a);
            e.mouse(WM_LBUTTONUP, b)
        };
        let pt = |x, y| POINT { x, y };
        drag(e, Box, pt(130, 115), pt(330, 184));
        drag(e, Arrow, pt(443, 150), pt(344, 150));
        click_button(e, Palette);
        click_button(e, Ink(6));
        drag(e, Text, pt(160, 134), pt(160, 134));
        let Event::Type(at) = e.finish_text_tap() else {
            panic!()
        };
        e.add_text(g, at, "Nock 截图标注");
        click_button(e, Palette);
        click_button(e, Ink(4));
        drag(e, Oval, pt(465, 110), pt(675, 190));
        click_button(e, Draw(Brush));
        e.mouse(WM_LBUTTONDOWN, pt(156, 250));
        e.mouse(WM_MOUSEMOVE, pt(182, 277));
        e.mouse(WM_LBUTTONUP, pt(249, 213));
        drag(e, Mosaic, pt(674, 286), pt(468, 226));
        assert_eq!(e.marks.len(), 6);
        e.key(VK_Z, true);
        click_button(e, Undo);
        assert_eq!(e.marks.len(), 4);
        e.key(VK_Y, true);
        click_button(e, Redo);
        assert_eq!(e.marks.len(), 6);
        assert!(matches!(e.key(VK_C, true), Event::Copy));
        assert!(matches!(e.key(VK_RETURN, false), Event::Copy));
        assert!(matches!(e.key(VK_ESCAPE, false), Event::Cancel));
        assert!(matches!(click_button(e, Save), Event::Save));
        // A double click on the selection or the dimmed background exports only prior marks.
        for (tool, p) in [
            (Box, pt(25, 25)),
            (Brush, pt(150, 150)),
            (Text, pt(240, 160)),
            (Brush, pt(750, 260)),
        ] {
            assert!(matches!(drag(e, tool, p, pt(p.x + 1, p.y)), Event::Redraw));
            e.mouse(WM_LBUTTONDBLCLK, p);
            assert!(matches!(e.mouse(WM_LBUTTONUP, p), Event::Copy));
            assert!(matches!(e.finish_text_tap(), Event::Idle));
            assert_eq!(e.marks.len(), 6);
        }
        let (_, r) = e.buttons().find(|(b, _)| *b == Draw(Arrow)).unwrap();
        let button = pt((r.x + 5.) as i32, (r.y + 5.) as i32);
        click_button(e, Draw(Arrow));
        e.mouse(WM_LBUTTONDBLCLK, button);
        assert!(matches!(e.mouse(WM_LBUTTONUP, button), Event::Redraw));
        e.mouse(WM_MOUSEMOVE, pt(0, 0));
        unsafe {
            let dc = CreateCompatibleDC(None);
            picker.draw(dc).unwrap();
            let _ = DeleteDC(dc);
        }
        let g = &picker.canvas.as_ref().unwrap().gfx;
        crate::app::panel_layout_tests::snapshot_gfx(g, "capture-editor", 1., 800, 500);
        for scale in [1., 1.25, 1.5, 2.] {
            let area = RECT {
                left: 5,
                top: 385,
                right: 250,
                bottom: 495,
            };
            let mut e = Editor::new(area, scale, (255, 255), &picker.frame, g);
            click_button(&mut e, Palette);
            assert!(e.open);
            assert!((e.bar.y + e.bar.h) * e.scale <= area.top as f32);
            for (_, r) in e.buttons() {
                assert!(
                    r.x >= 0. && r.y >= 0. && (r.x + r.w) * e.scale <= 800. && (r.y + r.h) * e.scale <= 500.
                );
            }
            click_button(&mut e, Width(0));
            assert_eq!(e.pen, (6, 0));
        }
        let wic = g.wic.clone();
        let result = picker.into_selection().unwrap();
        assert_eq!(result.dimensions(), (640, 305));
        let pixel = |x: usize, y: usize| {
            let pos = 54 + ((y - 65) * 640 + x - 80) * 4;
            &result.bytes[pos..pos + 3]
        };
        assert_eq!(pixel(81, 66), [238; 3]);
        assert_eq!(pixel(130, 140), [73, 65, 255]);
        assert_eq!(pixel(550, 262), pixel(551, 262));
        assert!(pixel(182, 277)[0] > pixel(182, 277)[2]);
        let dir = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(dir.clone()));
        let path = PathBuf::from(dir).join("标注.png");
        assert!(App::write_png(&path, &result.png(&wic).unwrap()));
        let saved = Frame::from_png(&wic, &fs::read(path).unwrap(), LIMIT).unwrap();
        assert_eq!(saved.dimensions(), result.dimensions());
        assert_eq!(saved.bgr(), result.bgr());
        drop(wic);
        let mut cfg = store::load_config();
        cfg.capture_edit = true;
        cfg.capture_pen = (4, 2);
        store::save_config(&cfg);
        let cfg = store::load_config();
        assert!(cfg.capture_edit);
        assert_eq!(cfg.capture_pen, (4, 2));
        unsafe {
            CoUninitialize();
        }
    }
}
