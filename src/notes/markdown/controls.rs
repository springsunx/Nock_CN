use super::*;

pub(super) const GAP: f32 = 10.;
pub(super) const PAD: f32 = 12.;

#[derive(Default)]
pub(super) struct Horizontal {
    pub offset: f32,
    pub overflow: f32,
}

impl Horizontal {
    pub fn resize(&mut self, overflow: f32) {
        self.overflow = overflow.max(0.);
        self.offset = self.offset.min(self.overflow);
    }

    pub fn track(r: Rect) -> Rect {
        Rect::new(r.x + PAD, r.y + r.h - GAP - PAD, (r.w - 2. * PAD).max(1.), PAD)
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

    pub fn draw(&self, g: &Gfx, r: Rect, ui: &mut Buttons, i: usize) {
        if self.overflow > 0. {
            let track = Self::track(r);
            let a = Action::BlockScroll(i);
            ui.add(track, a);
            g.fill_rrect(
                self.thumb(track),
                2.,
                theme::colors().overlay(if ui.hot == Some(a) { 0.55 } else { 0.28 }),
            );
        }
    }
}

pub(super) struct Buttons<'a> {
    pub area: Rect,
    pub hot: Option<Action>,
    pub copied: Option<usize>,
    pub selection: std::ops::Range<usize>,
    pub hits: &'a mut Vec<(Rect, Action)>,
}

impl Buttons<'_> {
    // A partially scrolled header must never intercept toolbar or status clicks.
    pub(super) fn add(&mut self, mut r: Rect, a: Action) {
        let bottom = (r.y + r.h).min(self.area.y + self.area.h);
        r.y = r.y.max(self.area.y);
        r.h = bottom - r.y;
        if r.h > 0. {
            self.hits.push((r, a));
        }
    }

    pub fn copy(&mut self, g: &Gfx, copy: Rect, i: usize, small: bool) {
        let a = Action::BlockCopy(i);
        self.add(copy, a);
        if self.hot == Some(a) {
            g.fill_rrect(copy, 6., theme::colors().overlay(0.1));
        }
        let f = &g.fonts;
        let secondary = theme::colors().secondary;
        let done = self.copied == Some(i);
        let ink = if done { theme::colors().link } else { secondary };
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
    }
}
