//! Per-fence preview state. The UTF-16 buffer always contains the literal code,
//! without the fences or their separating newline.
use super::*;

const HEADER: f32 = 35.;
const PAD: f32 = 12.;
const GAP: f32 = 10.;
const BLUE: Color = Color::rgb(127, 188, 255);

pub(super) struct Code {
    label: String,
    pub tokens: Vec<syntax::Token>,
    pub wrap: bool,
    pub offset: f32,
    pub overflow: f32,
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
            offset: 0.,
            overflow: 0.,
        }
    }

    pub fn width(width: f32) -> f32 {
        (width - 2. * PAD).max(1.)
    }

    pub fn measure(&mut self, width: f32, metrics: &DWRITE_TEXT_METRICS) -> f32 {
        self.overflow = if self.wrap {
            0.
        } else {
            (metrics.widthIncludingTrailingWhitespace - width).max(0.)
        };
        self.offset = self.offset.min(self.overflow);
        2. * GAP + HEADER + 2. * PAD + metrics.height.ceil()
    }

    pub fn track(r: Rect) -> Rect {
        Rect::new(r.x + PAD, r.y + r.h - GAP - PAD, Self::width(r.w), PAD)
    }

    pub fn thumb(&self, track: Rect) -> Rect {
        let w = (track.w * track.w / (track.w + self.overflow))
            .max(25.)
            .min(track.w);
        Rect::new(
            track.x + (track.w - w) * self.offset / self.overflow,
            track.cy() - 2.,
            w,
            4.,
        )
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
        for (area, a) in [(toggle, Action::CodeWrap(i)), (copy, Action::CodeCopy(i))] {
            ui.add(area, a);
            if ui.hot == Some(a) {
                g.fill_rrect(area, 6., Color::white(0.1));
            }
        }
        g.text(
            if small { "换行" } else { "自动换行" },
            toggle,
            &f.small,
            if self.wrap { BLUE } else { secondary },
            Align::Center,
        );
        let done = ui.copied == Some(i);
        let ink = if done { BLUE } else { secondary };
        let icon = if small {
            copy
        } else {
            Rect::new(copy.x + 3., copy.y, 19., copy.h)
        };
        g.icon(if done { '\u{E73E}' } else { '\u{E8C8}' }, icon, &f.icon14, ink);
        if !small {
            g.text(
                if done { "已复制" } else { "复制" },
                Rect::new(copy.x + 22., copy.y, 38., copy.h),
                &f.small,
                ink,
                Align::Center,
            );
        }
        let body = Rect::new(
            r.x + PAD,
            card.y + HEADER + PAD,
            Self::width(r.w),
            card.h - HEADER - 2. * PAD,
        );
        g.clipped(body, || {
            g.draw_layout(layout, body.x - self.offset, body.y, Color::rgb(220, 226, 236))
        });
        if self.overflow > 0. {
            let track = Self::track(r);
            let a = Action::CodeScroll(i);
            ui.add(track, a);
            g.fill_rrect(
                self.thumb(track),
                2.,
                Color::white(if ui.hot == Some(a) { 0.55 } else { 0.28 }),
            );
        }
    }
}

pub(super) struct Buttons<'a> {
    pub area: Rect,
    pub hot: Option<Action>,
    pub copied: Option<usize>,
    pub hits: &'a mut Vec<(Rect, Action)>,
}

impl Buttons<'_> {
    // A partially scrolled header must never intercept toolbar or status clicks.
    fn add(&mut self, mut r: Rect, a: Action) {
        let bottom = (r.y + r.h).min(self.area.y + self.area.h);
        r.y = r.y.max(self.area.y);
        r.h = bottom - r.y;
        if r.h > 0. {
            self.hits.push((r, a));
        }
    }
}
