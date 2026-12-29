use super::*;

pub(super) const SIZE: (f32, f32) = (360., 184.);
const SURFACE: Color = Color::rgb(28, 31, 37);
const RED: Color = Color::rgb(255, 129, 130);
const MUTED: Color = Color::rgb(174, 181, 194);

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

pub(super) fn paint(g: &Gfx, form: &Form) {
    let (w, h) = SIZE;
    g.fill_rrect(Rect::new(0., 0., w, h), 0., SURFACE);
    g.stroke_rrect(Rect::new(0.5, 0.5, w - 1., h - 1.), 15., Color::white(0.16), 1.);
    let badge = Rect::new(24., 18., 34., 34.);
    g.fill_rrect(badge, 10., RED.fade(0.12));
    g.icon(form.icon, badge, &g.fonts.icon18, RED);
    g.text(
        form.title,
        Rect::new(70., 16., w - 130., 38.),
        &g.fonts.title,
        TEXT,
        Align::Left,
    );
    g.text(
        form.hint,
        Rect::new(24., 62., w - 48., 24.),
        &g.fonts.body,
        TEXT,
        Align::Left,
    );
    g.text(
        "删除后无法撤销。",
        Rect::new(24., 87., w - 48., 22.),
        &g.fonts.tab,
        MUTED,
        Align::Left,
    );
}

pub(super) fn button(g: &Gfx, id: u32, title: &str, full: Rect, pressed: bool, hover: bool, focus: bool) {
    let r = Rect::new(1., 1., full.w - 2., full.h - 2.);
    g.fill_rrect(full, 0., SURFACE);
    let fill = if id == 1 {
        if pressed {
            Color::rgb(226, 101, 105)
        } else if hover {
            Color::rgb(255, 152, 151)
        } else {
            RED
        }
    } else {
        Color::white(if pressed {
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
        g.icon('\u{E711}', full, &g.fonts.icon14, MUTED);
    } else {
        g.text(
            title,
            full,
            &g.fonts.menu,
            if id == 1 { SURFACE } else { TEXT },
            Align::Center,
        );
    }
    if focus {
        g.stroke_rrect(r, 8., if id == 1 { TEXT } else { Color::rgb(113, 166, 238) }, 1.2);
    }
}
