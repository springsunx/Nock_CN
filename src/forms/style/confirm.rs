use super::*;

use crate::notes::theme;

const ROW: f32 = 56.;

impl Confirmation {
    pub(super) fn size(&self) -> (f32, f32) {
        match self {
            Self::DeleteNote => (360., 184.),
            Self::Recycle { files, total } => {
                let extra = if *total > files.len() { 28. } else { 0. };
                (448., 166. + ROW * files.len() as f32 + extra)
            }
        }
    }

    fn palette(&self) -> &'static theme::Palette {
        match self {
            Self::DeleteNote => theme::colors(),
            Self::Recycle { .. } => &theme::DARK,
        }
    }
}

pub(super) fn position(owner: RECT, work: RECT, w: i32, h: i32) -> (i32, i32) {
    let x = owner.left + (owner.right - owner.left - w) / 2;
    let y = owner.top + (owner.bottom - owner.top - h) / 2;
    (
        x.clamp(work.left, (work.right - w).max(work.left)),
        y.clamp(work.top, (work.bottom - h).max(work.top)),
    )
}

#[test]
fn centers_on_notes_and_stays_inside_the_monitor_work_area() {
    let work = RECT {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1040,
    };
    let owner = RECT {
        left: -1400,
        top: 100,
        right: -400,
        bottom: 700,
    };
    assert_eq!(position(owner, work, 360, 184), (-1080, 308));
    let edge = RECT {
        left: -300,
        top: 850,
        right: 180,
        bottom: 1150,
    };
    assert_eq!(position(edge, work, 540, 276), (-540, 764));
}

pub(super) fn paint(g: &Gfx, form: &Form, kind: &Confirmation) {
    let p = kind.palette();
    let (w, h) = kind.size();
    g.fill_rrect(Rect::new(0., 0., w, h), 0., p.card);
    g.stroke_rrect(Rect::new(0.5, 0.5, w - 1., h - 1.), 15., p.overlay(0.16), 1.);
    let badge = Rect::new(24., 18., 34., 34.);
    g.fill_rrect(badge, 10., p.error.fade(0.12));
    g.icon(form.icon, badge, &g.fonts.icon18, p.error);
    g.text(
        form.title,
        Rect::new(70., 16., w - 130., 38.),
        &g.fonts.title,
        p.text,
        Align::Left,
    );
    if let Confirmation::Recycle { files, total } = kind {
        g.text(
            form.hint,
            Rect::new(24., 59., w - 48., 22.),
            &g.fonts.tab,
            p.secondary,
            Align::Left,
        );
        let card = Rect::new(24., 92., w - 48., h - 166.);
        g.fill_rrect(card, 10., p.canvas);
        for (index, path) in files.iter().enumerate() {
            let y = card.y + ROW * index as f32;
            if index > 0 {
                g.fill_rrect(Rect::new(38., y, w - 76., 1.), 0., p.overlay(0.07));
            }
            g.icon('\u{E8A5}', Rect::new(34., y, 26., ROW), &g.fonts.icon18, p.blue);
            let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
            let dir = path.parent().map(|p| p.to_string_lossy()).unwrap_or_default();
            let width = w - 106.;
            let name = compact(&name, |s| g.text_width(s, &g.fonts.body) <= width);
            let dir = compact(&dir, |s| g.text_width(s, &g.fonts.small) <= width);
            g.text(
                &name,
                Rect::new(68., y + 7., width, 22.),
                &g.fonts.body,
                p.text,
                Align::Left,
            );
            g.text(
                &dir,
                Rect::new(68., y + 29., width, 18.),
                &g.fonts.small,
                p.muted,
                Align::Left,
            );
        }
        if *total > files.len() {
            g.text(
                &format!("另有 {} 个文件", total - files.len()),
                Rect::new(38., card.y + card.h - 30., w - 76., 22.),
                &g.fonts.small,
                p.secondary,
                Align::Center,
            );
        }
        return;
    }
    g.text(
        form.hint,
        Rect::new(24., 62., w - 48., 24.),
        &g.fonts.body,
        p.text,
        Align::Left,
    );
    g.text(
        "删除后无法撤销。",
        Rect::new(24., 87., w - 48., 22.),
        &g.fonts.tab,
        p.secondary,
        Align::Left,
    );
}

// Keep both ends of a long file name or folder path, including the extension.
fn compact(text: &str, fits: impl Fn(&str) -> bool) -> std::borrow::Cow<'_, str> {
    if fits(text) {
        return text.into();
    }
    let chars: Vec<_> = text.chars().collect();
    let (mut low, mut high) = (0, chars.len());
    let mut best = String::from("…");
    while high > low + 1 {
        let n = (low + high) / 2;
        // File variants and version numbers are usually near the end.
        let tail = n * 3 / 5;
        let mut candidate: String = chars[..n - tail].iter().collect();
        candidate.push('…');
        candidate.extend(&chars[chars.len() - tail..]);
        if fits(&candidate) {
            low = n;
            best = candidate;
        } else {
            high = n;
        }
    }
    best.into()
}

#[test]
fn recycle_long_names_keep_the_version_and_extension() {
    let label = compact("配色方案-图标与文字稿-第3版.png", |s| {
        s.chars().count() <= 13
    });
    assert!(label.starts_with("配色") && label.ends_with("第3版.png"));
    assert_eq!(label.chars().count(), 13);
}

pub(super) fn button(
    g: &Gfx,
    id: u32,
    kind: &Confirmation,
    full: Rect,
    pressed: bool,
    hover: bool,
    focus: bool,
) {
    let p = kind.palette();
    let r = Rect::new(1., 1., full.w - 2., full.h - 2.);
    g.fill_rrect(full, 0., p.card);
    let fill = if id == 1 {
        if p.light {
            if pressed {
                Color::rgb(146, 35, 43)
            } else if hover {
                Color::rgb(202, 54, 66)
            } else {
                p.error
            }
        } else if pressed {
            Color::rgb(226, 101, 105)
        } else if hover {
            Color::rgb(255, 152, 151)
        } else {
            p.error
        }
    } else {
        p.overlay(if pressed {
            0.06
        } else if hover {
            0.14
        } else {
            0.08
        })
    };
    if id != 3 || hover || pressed {
        g.fill_rrect(r, 8., fill);
    }
    if id == 3 {
        g.icon('\u{E711}', full, &g.fonts.icon14, p.secondary);
    } else {
        g.text(
            if id == 1 { kind.action() } else { "取消" },
            full,
            &g.fonts.menu,
            if id == 1 { p.card } else { p.text },
            Align::Center,
        );
    }
    if focus {
        g.stroke_rrect(r, 8., if id == 1 { p.text } else { p.blue }, 1.2);
    }
}
