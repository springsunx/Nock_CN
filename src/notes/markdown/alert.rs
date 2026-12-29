use super::*;

const INSET: f32 = 16.;
const TITLE: f32 = 35.;

pub(super) struct Alert {
    label: &'static str,
    icon: char,
    color: Color,
}

fn quoted(line: &str) -> Option<&str> {
    let s = line.trim_start().strip_prefix('>')?;
    Some(s.strip_prefix(' ').unwrap_or(s))
}

impl Alert {
    fn marker(line: &str) -> Option<Self> {
        let name = quoted(line)?.trim().strip_prefix("[!")?.strip_suffix(']')?;
        let (label, icon, color) = match name.to_ascii_uppercase().as_str() {
            "NOTE" => ("说明", '\u{E946}', Color::rgb(116, 181, 255)),
            "TIP" => ("技巧", '\u{EA80}', Color::rgb(99, 211, 156)),
            "IMPORTANT" => ("重要", '\u{E7C1}', Color::rgb(191, 156, 255)),
            "WARNING" => ("警告", '\u{E7BA}', Color::rgb(247, 194, 90)),
            "CAUTION" => ("注意", '\u{E783}', Color::rgb(255, 124, 129)),
            _ => return None,
        };
        Some(Self { label, icon, color })
    }

    pub fn parse(lines: &[&str]) -> Option<(Block, usize)> {
        let alert = Self::marker(lines[0])?;
        let mut body = String::new();
        let mut n = 1;
        for &line in &lines[1..] {
            let Some(text) = quoted(line) else { break };
            if Self::marker(line).is_some() {
                break;
            }
            body.push_str(text);
            n += 1;
        }
        let mut doc = Document::parse(&body);
        doc.text.pop();
        Some((
            Block {
                text: TextLayout {
                    doc,
                    ..Default::default()
                },
                alert: Some(alert),
                ..Default::default()
            },
            n,
        ))
    }

    pub fn width(width: f32) -> f32 {
        (width - 2. * INSET).max(1.)
    }

    pub fn height(body: f32) -> f32 {
        2. * GAP + TITLE + body + 10.
    }

    pub fn body(r: Rect) -> Rect {
        Rect::new(
            r.x + INSET,
            r.y + GAP + TITLE,
            Self::width(r.w),
            r.h - Self::height(0.),
        )
    }

    pub fn draw(&self, g: &Gfx, r: Rect) {
        let card = Rect::new(r.x, r.y + GAP, r.w, r.h - 2. * GAP);
        g.fill_rrect(card, 8., self.color.fade(0.095));
        g.fill_rrect(Rect::new(card.x, card.y + 4., 3., card.h - 8.), 1.5, self.color);
        let x = card.x + INSET;
        g.icon(
            self.icon,
            Rect::new(x, card.y + 2., 17., TITLE),
            &g.fonts.icon16,
            self.color,
        );
        g.text(
            self.label,
            Rect::new(x + 24., card.y + 2., (card.w - 45.).max(1.), TITLE),
            &g.fonts.heading,
            self.color,
            Align::Left,
        );
    }
}
