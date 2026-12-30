//! Per-fence preview state. The UTF-16 buffer always contains the literal code,
//! without the fences or their separating newline.
use super::*;

const HEADER: f32 = 35.;
pub(super) struct Code {
    label: String,
    pub tokens: Vec<syntax::Token>,
    pub wrap: bool,
    pub scroll: Horizontal,
}

impl Code {
    pub fn new(info: &str, raw: &str) -> Self {
        let label = match info.split_once(char::is_whitespace) {
            Some((lang, name)) => format!("{}  ·  {}", name.trim(), lang),
            None if info.is_empty() => "代码".to_owned(),
            None => info.to_owned(),
        };
        Self {
            label,
            tokens: syntax::scan(info, raw),
            wrap: true,
            scroll: Horizontal::default(),
        }
    }

    pub fn width(width: f32) -> f32 {
        (width - 2. * PAD).max(1.)
    }

    pub fn measure(&mut self, width: f32, metrics: &DWRITE_TEXT_METRICS) -> f32 {
        self.scroll.resize(if self.wrap {
            0.
        } else {
            metrics.widthIncludingTrailingWhitespace - width
        });
        2. * GAP + HEADER + 2. * PAD + metrics.height.ceil()
    }

    pub fn body(r: Rect) -> Rect {
        Rect::new(
            r.x + PAD,
            r.y + GAP + HEADER + PAD,
            Self::width(r.w),
            r.h - 2. * GAP - HEADER - 2. * PAD,
        )
    }

    pub fn draw(&self, g: &Gfx, text: &TextLayout, r: Rect, ui: &mut Buttons, i: usize) {
        let colors = theme::colors();
        let card = Rect::new(r.x, r.y + GAP, r.w, r.h - 2. * GAP);
        g.fill_rrect(card, 8., colors.code_bg);
        g.fill_rrect(Rect::new(card.x, card.y, r.w, HEADER), 8., colors.code_head);
        g.fill_rrect(
            Rect::new(card.x, card.y + HEADER - 8., r.w, 8.),
            0.,
            colors.code_head,
        );
        let small = r.w < 335.;
        let copy = Rect::new(
            r.x + r.w - if small { 36. } else { 66. },
            card.y + 5.,
            if small { 30. } else { 60. },
            25.,
        );
        let width = if small { 43. } else { 68. };
        let toggle = Rect::new(copy.x - width - 4., copy.y, width, copy.h);
        let f = &g.fonts;
        let ink = colors.text;
        let secondary = colors.secondary;
        g.text(
            &self.label,
            Rect::new(r.x + PAD, card.y, (toggle.x - r.x - PAD - 4.).max(1.), HEADER),
            &f.menu,
            ink,
            Align::Left,
        );
        if self.wrap {
            g.fill_rrect(toggle, 6., colors.active);
        }
        let a = Action::CodeWrap(i);
        ui.add(toggle, a);
        if ui.hot == Some(a) {
            g.fill_rrect(toggle, 6., colors.overlay(0.1));
        }
        g.text(
            if small { "换行" } else { "自动换行" },
            toggle,
            &f.small,
            if self.wrap { colors.link } else { secondary },
            Align::Center,
        );
        ui.copy(g, copy, i, small);
        let body = Self::body(r);
        g.clipped(body, || {
            let mut origin = body;
            origin.x -= self.scroll.offset;
            if let Some(layout) = &text.layout {
                g.draw_layout(layout, origin.x, origin.y, colors.code_text);
                text.highlight(g, origin, ui.area, &ui.selection);
            }
        });
        self.scroll.draw(g, r, ui, i);
    }
}
