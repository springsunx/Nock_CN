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

    pub fn draw(&self, g: &Gfx, layout: &IDWriteTextLayout, r: Rect, ui: &mut Buttons, i: usize) {
        let card = Rect::new(r.x, r.y + GAP, r.w, r.h - 2. * GAP);
        g.fill_rrect(card, 8., Color::rgb(19, 22, 28));
        g.fill_rrect(Rect::new(card.x, card.y, r.w, HEADER), 8., Color::rgb(38, 43, 52));
        g.fill_rrect(
            Rect::new(card.x, card.y + HEADER - 8., r.w, 8.),
            0.,
            Color::rgb(38, 43, 52),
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
        let text = crate::ui::T1;
        let secondary = crate::ui::SECONDARY;
        g.text(
            &self.label,
            Rect::new(r.x + PAD, card.y, (toggle.x - r.x - PAD - 4.).max(1.), HEADER),
            &f.menu,
            text,
            Align::Left,
        );
        if self.wrap {
            g.fill_rrect(toggle, 6., Color::rgb(38, 64, 93));
        }
        let a = Action::CodeWrap(i);
        ui.add(toggle, a);
        if ui.hot == Some(a) {
            g.fill_rrect(toggle, 6., Color::white(0.1));
        }
        g.text(
            if small { "换行" } else { "自动换行" },
            toggle,
            &f.small,
            if self.wrap { BLUE } else { secondary },
            Align::Center,
        );
        ui.copy(g, copy, i, small);
        let body = Rect::new(
            r.x + PAD,
            card.y + HEADER + PAD,
            Self::width(r.w),
            card.h - HEADER - 2. * PAD,
        );
        g.clipped(body, || {
            g.draw_layout(
                layout,
                body.x - self.scroll.offset,
                body.y,
                Color::rgb(220, 226, 236),
            )
        });
        self.scroll.draw(g, r, ui, i);
    }
}
