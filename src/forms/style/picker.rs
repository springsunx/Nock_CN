//! Reminder selection is a draft until the user confirms. Store local wall-clock
//! minutes in the same epoch as Schedule, independent of the system UTC offset.
use super::*;
use crate::{cal, extras::Schedule};
use std::cell::Cell;
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const DAY: i64 = 86400;
const CALENDAR: u32 = 4;
const HOUR: u32 = 5;
const MINUTE: u32 = 6;
const WEEK: [&str; 7] = ["一", "二", "三", "四", "五", "六", "日"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pick {
    Month(i32),
    Day(i64),
    Relative(i64),
    Step(u32, i64),
}
pub(in crate::forms) struct Picker {
    due: Cell<i64>,
    hover: Cell<Option<Pick>>,
    scroll: Cell<(u32, i32)>,
}

impl Picker {
    pub(in crate::forms) fn new(text: &str, now: i64) -> Self {
        let due = Schedule::parse(text, 0, now).filter(|s| s.due > 0).map_or((now / 60 + 10) * 60, |s| s.due);
        Self { due: Cell::new(due), hover: Cell::new(None), scroll: Cell::new((0, 0)) }
    }
    fn schedule(&self) -> Schedule {
        Schedule { due: self.due.get(), ..Default::default() }
    }
    pub(in crate::forms) fn text(&self) -> String {
        self.schedule().datetime()
    }
    fn adjust(&self, op: Pick) {
        let due = self.due.get();
        let time = due % DAY;
        let next = match op {
            Pick::Day(d) => d * DAY + time,
            Pick::Relative(d) => (cal::now().0 / DAY + d) * DAY + time,
            Pick::Month(delta) => {
                let (year, month, day) = self.schedule().date();
                let n = (year * 12 + month as i32 - 1 + delta).clamp(1970 * 12, 9999 * 12 + 11);
                let (y, m) = (n / 12, (n % 12 + 1) as u32);
                let d = day.min(cal::days_in_month(y, m));
                cal::days_from_civil(y as i64, m as i64, d as i64) * DAY + time
            }
            Pick::Step(CALENDAR, days) => due + days * DAY,
            Pick::Step(id, delta) => {
                let (unit, count) = if id == HOUR { (3600, 24) } else { (60, 60) };
                let old = due / unit % count;
                due + ((old + delta).rem_euclid(count) - old) * unit
            }
        };
        if (60..253402300800).contains(&next) {
            self.due.set(next);
        }
    }

    // Draw and hit-test from the same grid, including months with six rows.
    fn cells(&self, id: u32, mut visit: impl FnMut(Rect, Pick)) {
        if id == CALENDAR {
            visit(Rect::new(4., 3., 34., 30.), Pick::Month(-1));
            visit(Rect::new(256., 3., 34., 30.), Pick::Month(1));
            let (year, month, _) = self.schedule().date();
            let first = cal::days_from_civil(year as i64, month as i64, 1);
            let offset = (cal::first_of_month(year, month) + 6) % 7;
            for d in 0..cal::days_in_month(year, month) {
                let index = offset + d;
                let (col, row) = (index % 7, index / 7);
                visit(
                    Rect::new(col as f32 * 42. + 2., 62. + row as f32 * 30., 38., 30.),
                    Pick::Day(first + d as i64),
                );
            }
            visit(Rect::new(5., 247., 138., 29.), Pick::Relative(0));
            visit(Rect::new(151., 247., 138., 29.), Pick::Relative(1));
        } else {
            for j in -4..=4 {
                visit(Rect::new(4., 141.5 + j as f32 * 27., 60., 27.), Pick::Step(id, j));
            }
        }
    }
    fn hit(&self, id: u32, x: f32, y: f32) -> Option<Pick> {
        let mut hit = None;
        self.cells(id, |r, op| {
            if r.contains(x, y) {
                hit = Some(op)
            }
        });
        hit
    }
    pub(super) fn draw(&self, g: &Gfx, id: u32) {
        let f = &g.fonts;
        let due = self.due.get();
        let (y, m, d) = self.schedule().date();
        if id == CALENDAR {
            g.text(&format!("{y} 年 {m} 月"), Rect::new(38., 0., 218., 36.), &f.title, TEXT, Align::Center);
            for (i, day) in WEEK.iter().enumerate() {
                let color = if i >= 5 { GOLD } else { SUB };
                g.text(day, Rect::new(i as f32 * 42., 36., 42., 24.), &f.small, color, Align::Center);
            }
        } else {
            g.text(
                if id == HOUR { "小时" } else { "分钟" },
                Rect::new(0., 0., 68., 32.),
                &f.menu,
                SUB,
                Align::Center,
            );
            g.fill_rrect(Rect::new(2., 34., 64., 244.), 10., DIM);
        }
        let today = cal::now().0 / DAY;
        self.cells(id, |r, op| {
            let hot = self.hover.get() == Some(op);
            let inner = Rect::new(r.x + 1., r.y + 1., r.w - 2., r.h - 2.);
            if hot {
                g.fill_rrect(inner, 7., WELL);
            }
            match op {
                Pick::Month(n) => g.icon(
                    if n < 0 { '\u{E76B}' } else { '\u{E76C}' },
                    r,
                    &f.icon14,
                    if hot { GOLD } else { TEXT },
                ),
                Pick::Relative(n) => {
                    g.fill_rrect(inner, 7., if hot { EDGE } else { WELL });
                    g.text(if n == 0 { "今天" } else { "明天" }, r, &f.menu, GOLD, Align::Center);
                }
                Pick::Day(day) => {
                    let selected = day == due / DAY;
                    if selected {
                        g.fill_rrect(inner, 8., GOLD);
                    } else if day == today {
                        g.stroke_rrect(inner, 8., GOLD, 1.);
                    }
                    let color = if selected {
                        BG
                    } else if day < today {
                        SUB.fade(0.6)
                    } else {
                        TEXT
                    };
                    let number = day - due / DAY + d as i64;
                    g.text(&number.to_string(), r, &f.menu, color, Align::Center);
                }
                Pick::Step(_, j) if j.abs() == 4 => {
                    g.icon(
                        if j < 0 { '\u{E70E}' } else { '\u{E70D}' },
                        r,
                        &f.icon14,
                        if hot { GOLD } else { SUB },
                    );
                }
                Pick::Step(_, j) => {
                    let n =
                        if id == HOUR { (due / 3600 + j).rem_euclid(24) } else { (due / 60 + j).rem_euclid(60) };
                    if j == 0 {
                        g.fill_rrect(inner, 8., GOLD);
                    }
                    let color = if j == 0 {
                        BG
                    } else if hot {
                        TEXT
                    } else {
                        TEXT.fade(1. - j.abs() as f32 * 0.19)
                    };
                    g.text(&format!("{n:02}"), r, if j == 0 { &f.title } else { &f.body }, color, Align::Center);
                }
            }
        });
    }
}

unsafe fn change(h: HWND, picker: &Picker, op: Pick) {
    picker.adjust(op);
    picker.hover.set(None);
    let _ = InvalidateRect(Some(h), None, false);
    for id in CALENDAR..=MINUTE {
        if let Ok(control) = GetDlgItem(Some(h), id as i32) {
            let _ = InvalidateRect(Some(control), None, false);
        }
    }
}

pub(super) unsafe fn wheel(h: HWND, form: &Form, w: WPARAM, l: LPARAM) -> isize {
    let Some(Panel::Time(picker)) = &form.panel else { return 0 };
    let pt = POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 };
    for id in CALENDAR..=MINUTE {
        let Ok(child) = GetDlgItem(Some(h), id as i32) else { continue };
        let mut r = RECT::default();
        if GetWindowRect(child, &mut r).is_err()
            || pt.x < r.left
            || pt.x >= r.right
            || pt.y < r.top
            || pt.y >= r.bottom
        {
            continue;
        }
        let (last, rest) = picker.scroll.get();
        let delta = (if last == id { rest } else { 0 }) - (w.0 >> 16) as i16 as i32;
        picker.scroll.set((id, delta % 120));
        let count = delta / 120;
        if count != 0 {
            change(h, picker, if id == CALENDAR { Pick::Month(count) } else { Pick::Step(id, count as i64) });
        }
        return 1;
    }
    0
}

pub(super) unsafe extern "system" fn events(
    child: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_MOUSEWHEEL {
        if let Ok(parent) = GetParent(child) {
            return SendMessageW(parent, msg, Some(w), Some(l));
        }
    }
    if msg == WM_GETDLGCODE {
        return LRESULT(DefSubclassProc(child, msg, w, l).0 | DLGC_WANTARROWS as isize);
    }
    if !matches!(msg, WM_KEYDOWN | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK) {
        return DefSubclassProc(child, msg, w, l);
    }
    let Ok(h) = GetParent(child) else { return DefSubclassProc(child, msg, w, l) };
    let Some(form) = (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Form).as_ref() else { return LRESULT(0) };
    let (Some(Panel::Time(picker)), Some(view)) = (&form.panel, &form.view) else { return LRESULT(0) };
    let id = id as u32;
    if msg == WM_KEYDOWN {
        let op = match VIRTUAL_KEY(w.0 as u16) {
            VK_LEFT => Pick::Step(id, -1),
            VK_RIGHT => Pick::Step(id, 1),
            VK_UP => Pick::Step(id, if id == CALENDAR { -7 } else { -1 }),
            VK_DOWN => Pick::Step(id, if id == CALENDAR { 7 } else { 1 }),
            VK_PRIOR | VK_NEXT if id == CALENDAR => Pick::Month(if w.0 == VK_PRIOR.0 as usize { -1 } else { 1 }),
            VK_HOME if id == CALENDAR => Pick::Relative(0),
            _ => return DefSubclassProc(child, msg, w, l),
        };
        change(h, picker, op);
    } else {
        let x = l.0 as i16 as f32 / view.scale;
        let y = (l.0 >> 16) as i16 as f32 / view.scale;
        let hit = if msg == WM_MOUSELEAVE { None } else { picker.hit(id, x, y) };
        if msg == WM_MOUSEMOVE || msg == WM_MOUSELEAVE {
            if msg == WM_MOUSEMOVE {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: child,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut track);
            }
            if picker.hover.replace(hit) != hit {
                let _ = InvalidateRect(Some(child), None, false);
            }
        } else if let Some(op) = hit {
            let _ = SetFocus(Some(child));
            let action = match op {
                Pick::Step(c, j) if j.abs() == 4 => Pick::Step(c, j.signum()),
                _ => op,
            };
            change(h, picker, action);
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar_rollover_and_clock_columns() {
        let picker = Picker::new("2028-01-31 00:00", 0);
        picker.adjust(Pick::Month(1));
        assert_eq!(picker.text(), "2028-02-29 00:00");
        picker.adjust(Pick::Step(HOUR, -1));
        picker.adjust(Pick::Step(MINUTE, -1));
        assert_eq!(picker.text(), "2028-02-29 23:59");
        picker.adjust(Pick::Step(CALENDAR, 1));
        assert_eq!(picker.text(), "2028-03-01 23:59");
        picker.adjust(Pick::Month(-3));
        assert_eq!(picker.text(), "2027-12-01 23:59");
        let last = Picker::new("2026-03-01 00:00", 0);
        assert_eq!(last.hit(CALENDAR, 63., 227.), Some(Pick::Day(cal::days_from_civil(2026, 3, 31))));
        assert_eq!(last.hit(CALENDAR, 105., 227.), None);
    }
    #[test]
    fn blank_and_short_time_cross_midnight() {
        let now = cal::days_from_civil(2028, 12, 31) * DAY + DAY - 120;
        assert_eq!(Picker::new("", now).text(), "2029-01-01 00:08");
        assert_eq!(Picker::new("08:05", now).text(), "2029-01-01 08:05");
    }
}
