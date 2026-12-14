//! Native child controls are kept for text services and keyboard navigation.
//! Direct2D draws the dialog chrome and owner-drawn buttons in Nock's palette.
use super::*;
mod gallery;
mod picker;
use crate::gfx::{Align, Color, Gfx, Rect};
pub(super) use gallery::Gallery;
pub(super) use picker::Picker;
use windows::Win32::{
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE},
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{
            GetFocus, IsWindowEnabled, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
        },
        Shell::{DefSubclassProc, SetWindowSubclass},
    },
};

const BG: Color = Color::rgb(25, 24, 22);
const WELL: Color = Color::rgb(43, 42, 38);
const DIM: Color = Color::rgb(34, 33, 30);
const EDGE: Color = Color::rgb(63, 61, 55);
const TEXT: Color = Color::rgb(245, 243, 237);
const SUB: Color = Color::rgb(193, 189, 178);
const GOLD: Color = Color::rgb(237, 209, 143);
const WIDTH: f32 = 512.;
const TOP: f32 = 82.;
const STEP: f32 = 50.;
const LEFT: f32 = 122.;
const RIGHT: f32 = WIDTH - 24.;

pub(super) struct View {
    g: Gfx,
    scale: f32,
    height: f32,
    icon_preview: std::cell::RefCell<Option<(String, crate::gfx::Bitmap)>>,
}

fn field_box(i: usize, f: &Field) -> Rect {
    let w = RIGHT - LEFT - if f.accessory.is_some() { 46. } else { 0. };
    Rect::new(LEFT, TOP + i as f32 * STEP, w, 38.)
}
fn rgb(c: Color) -> COLORREF {
    let chan = |x: f32| (255. * x).round() as u32;
    COLORREF(chan(c.0) | (chan(c.1) << 8) | (chan(c.2) << 16))
}

// Repaint only on pointer entry/exit. No polling while a dialog is open.
unsafe extern "system" fn button_events(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    inside: usize,
) -> LRESULT {
    if (msg == WM_MOUSEMOVE && inside == 0) || msg == WM_MOUSELEAVE {
        let entered = msg == WM_MOUSEMOVE;
        if entered {
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: h,
                ..Default::default()
            };
            let _ = TrackMouseEvent(&mut track);
        }
        let _ = SetWindowSubclass(h, Some(button_events), id, entered as usize);
        let _ = InvalidateRect(Some(h), None, false);
    }
    DefSubclassProc(h, msg, w, l)
}

pub(super) unsafe fn layout(h: HWND, p: *mut Form, change: Option<(u16, RECT)>) -> bool {
    let scale = change.map_or_else(|| GetDpiForWindow(h) as f32, |(dpi, _)| dpi as f32).max(96.) / 96.;
    let px = |v: f32| (v * scale).round() as i32;
    let height = if matches!((*p).panel, Some(Panel::Icons(_))) {
        472.
    } else if (*p).panel.is_some() {
        448.
    } else {
        TOP + (*p).fields.len() as f32 * STEP + 106. + if (*p).hint.contains('\n') { 19. } else { 0. }
    };
    let (pw, ph) = (px(WIDTH), px(height));
    let Ok(g) = Gfx::new(pw, ph, scale) else { return false };
    (*p).view = Some(View { g, scale, height, icon_preview: Default::default() });
    let (x, y) = if let Some((_, r)) = change {
        (r.left, r.top)
    } else {
        let owner = GetWindow(h, GW_OWNER).unwrap_or(h);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi);
        let r = mi.rcWork;
        ((r.left + r.right - pw) / 2, (r.top + r.bottom - ph) / 2)
    };
    let _ = SetWindowPos(h, None, x, y, pw, ph, SWP_NOZORDER | SWP_NOACTIVATE);
    let region = CreateRoundRectRgn(0, 0, pw + 1, ph + 1, px(30.), px(30.));
    if SetWindowRgn(h, Some(region), true) == 0 {
        let _ = DeleteObject(region.into());
    }
    let place = |id: i32, r: Rect| {
        if let Ok(child) = GetDlgItem(Some(h), id) {
            if id == 7 {
                let _ = SetWindowSubclass(child, Some(gallery::events), 7, 0);
            } else if (4..=6).contains(&id) {
                let _ = SetWindowSubclass(child, Some(picker::events), id as usize, 0);
            } else if change.is_none()
                && ((id < 100 || id >= 200) || !(&*p).fields[(id - 100) as usize].editable())
            {
                let _ = SetWindowSubclass(child, Some(button_events), 1, 0);
            }
            let _ = SetWindowPos(
                child,
                None,
                px(r.x),
                px(r.y),
                px(r.x + r.w) - px(r.x),
                px(r.y + r.h) - px(r.y),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    };
    for (i, f) in (&*p).fields.iter().enumerate() {
        let id = 100 + i as i32;
        let r = field_box(i, f);
        if change.is_some() && matches!(f.accessory, Some(Accessory::Icon)) {
            if let Some(view) = &(*p).view {
                view.refresh_preview(h, id, false);
            }
        }
        if f.editable() {
            let arrow =
                matches!(f.accessory, Some(Accessory::Icon)) || (f.accessory.is_some() && !f.choices.is_empty());
            place(id, Rect::new(r.x + 12., r.y + 10., r.w - if arrow { 52. } else { 24. }, 20.));
            if arrow {
                place(id + 200, Rect::new(r.x + r.w - 33., r.y + 5., 28., r.h - 10.));
            }
        } else if f.toggle {
            place(id, Rect::new(RIGHT - 52., r.y, 52., 38.));
        } else {
            place(id, r);
        }
        if f.accessory.is_some() {
            place(id + 100, Rect::new(RIGHT - 38., r.y, 38., 38.));
        }
    }
    if let Some(Panel::Icons(grid)) = &(*p).panel {
        grid.reset_cache();
        place(7, Rect::new(24., 80., 464., 304.));
    } else if (*p).panel.is_some() {
        place(4, Rect::new(24., 80., 294., 280.));
        place(5, Rect::new(344., 80., 68., 280.));
        place(6, Rect::new(420., 80., 68., 280.));
    }
    place(1, Rect::new(RIGHT - 90., height - 55., 90., 36.));
    place(2, Rect::new(RIGHT - 190., height - 55., 90., 36.));
    place(3, Rect::new(RIGHT - 28., 18., 32., 32.));
    let _ = InvalidateRect(Some(h), None, true);
    true
}

impl View {
    pub(super) unsafe fn refresh_preview(&self, h: HWND, id: i32, typing: bool) {
        // Only touch the file on selection, initial display, or completion of a manual edit.
        let preview = (|| {
            if typing && GetDlgItem(Some(h), id).ok() == Some(GetFocus()) {
                return None;
            }
            let loc = crate::icons::Location::parse(&value(h, id)).filter(crate::icons::Location::library)?;
            let name = std::path::Path::new(&loc.path).file_name()?.to_string_lossy();
            let bitmap = loc.library_bitmap(&self.g)?;
            Some((format!("图标 {}    ·    {name}", loc.index), bitmap))
        })();
        self.icon_preview.replace(preview);
    }
    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }
    unsafe fn paint(&self, h: HWND, form: &Form, dc: HDC) {
        let (w, b) = (self.px(WIDTH), self.px(self.height));
        let g = &self.g;
        if g.begin(w, b).is_err() {
            return;
        }
        g.fill_rrect(Rect::new(0., 0., WIDTH, self.height), 0., BG);
        g.stroke_rrect(Rect::new(0.5, 0.5, WIDTH - 1., self.height - 1.), 15., EDGE, 1.);
        let badge = Rect::new(24., 16., 36., 36.);
        g.fill_rrect(badge, 11., Color::rgb(57, 51, 38));
        g.icon(form.icon, badge, &g.fonts.icon18, GOLD);
        g.text(form.title, Rect::new(72., 13., 360., 42.), &g.fonts.title, TEXT, Align::Left);
        for y in [66.5, self.height - 74.5] {
            g.line((24., y), (RIGHT, y), 1., EDGE);
        }
        for (i, f) in form.fields.iter().enumerate() {
            let r = field_box(i, f);
            let Ok(child) = GetDlgItem(Some(h), 100 + i as i32) else { continue };
            let enabled = IsWindowEnabled(child).as_bool();
            g.text(
                f.label,
                Rect::new(25., r.y, 96., r.h),
                &g.fonts.body,
                if enabled { TEXT } else { SUB },
                Align::Left,
            );
            if f.editable() {
                g.fill_rrect(r, 9., if enabled { WELL } else { DIM });
                if GetFocus() == child {
                    g.stroke_rrect(r, 9., GOLD, 1.3);
                }
            } else if f.toggle && i > 0 && form.fields[i - 1].toggle {
                g.line((24., r.y - 6.), (RIGHT, r.y - 6.), 1., EDGE);
            }
        }
        if let Some(Panel::Icons(grid)) = &form.panel {
            grid.footer(g, self.height);
        } else if let Some(Panel::Time(picker)) = &form.panel {
            g.line((331., 86.), (331., 354.), 1., EDGE);
            g.icon('\u{E823}', Rect::new(24., self.height - 55., 20., 36.), &g.fonts.icon18, GOLD);
            g.text(&picker.text(), Rect::new(52., self.height - 55., 210., 36.), &g.fonts.body, TEXT, Align::Left);
        } else if form.error.get().is_none() && self.icon_preview.borrow().is_some() {
            let y = TOP + form.fields.len() as f32 * STEP;
            if let Some((label, bmp)) = self.icon_preview.borrow().as_ref() {
                g.draw_bitmap(bmp, Rect::new(25., y - 1., 24., 24.), 0., 1.);
                g.text(label, Rect::new(59., y - 1., RIGHT - 59., 24.), &g.fonts.small, GOLD, Align::Left);
            }
        } else {
            let y = TOP + form.fields.len() as f32 * STEP + 1.;
            let (msg, ink, icon) = match form.error.get() {
                Some(error) => (error, Color::rgb(255, 157, 135), '\u{E783}'),
                None => (form.hint, SUB, '\u{E946}'),
            };
            g.icon(icon, Rect::new(24., y, 16., 20.), &g.fonts.icon14, ink);
            for (i, line) in msg.lines().enumerate() {
                g.text(
                    line,
                    Rect::new(48., y + i as f32 * 19., RIGHT - 48., 20.),
                    &g.fonts.small,
                    ink,
                    Align::Left,
                );
            }
        }
        if g.end().is_ok() {
            g.blit(dc, w, b);
        }
    }
    unsafe fn button(&self, form: &Form, d: &DRAWITEMSTRUCT) {
        let id = d.CtlID;
        let (pw, ph) = (d.rcItem.right, d.rcItem.bottom);
        let (w, b) = (pw as f32 / self.scale, ph as f32 / self.scale);
        let mut buf = [0u16; 128];
        let n = GetWindowTextW(d.hwndItem, &mut buf);
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let g = &self.g;
        if g.begin(pw, ph).is_err() {
            return;
        }
        let full = Rect::new(0., 0., w, b);
        let r = Rect::new(1., 1., w - 2., b - 2.);
        let pressed = d.itemState.0 & ODS_SELECTED.0 != 0;
        let focus = d.itemState.0 & ODS_FOCUS.0 != 0;
        let mut pt = POINT::default();
        let hover = GetCursorPos(&mut pt).is_ok() && WindowFromPoint(pt) == d.hwndItem;
        let fill = if pressed {
            EDGE
        } else if hover {
            Color::rgb(54, 52, 46)
        } else {
            WELL
        };
        g.fill_rrect(full, 0., if (300..=399).contains(&id) { WELL } else { BG });
        match id {
            1 | 2 => {
                let primary = id == 1;
                g.fill_rrect(
                    r,
                    9.,
                    if primary {
                        if pressed {
                            Color::rgb(211, 180, 117)
                        } else if hover {
                            Color::rgb(250, 224, 161)
                        } else {
                            GOLD
                        }
                    } else {
                        fill
                    },
                );
                g.text(&title, full, &g.fonts.menu, if primary { BG } else { TEXT }, Align::Center);
            }
            3 => {
                if pressed || focus || hover {
                    g.fill_rrect(r, 8., fill);
                }
                g.icon('\u{E711}', full, &g.fonts.icon14, SUB);
            }
            4..=6 => {
                if let Some(Panel::Time(picker)) = &form.panel {
                    picker.draw(g, id);
                }
            }
            7 => {
                if let Some(Panel::Icons(grid)) = &form.panel {
                    grid.draw(g);
                }
            }
            100..=199 if form.fields.get((id - 100) as usize).is_some_and(|f| f.toggle) => {
                let on = title == "开启";
                g.fill_rrect(Rect::new(w - 46., b / 2. - 11., 42., 22.), 11., if on { GOLD } else { EDGE });
                g.fill_circle(
                    w - if on { 15. } else { 35. },
                    b / 2.,
                    if pressed {
                        6.
                    } else if hover {
                        9.
                    } else {
                        8.
                    },
                    if on { BG } else { TEXT },
                );
            }
            100..=199 => {
                g.fill_rrect(r, 9., fill);
                g.text(&title, Rect::new(13., 0., w - 48., b), &g.fonts.body, TEXT, Align::Left);
                g.icon('\u{E70D}', Rect::new(w - 35., 0., 32., b), &g.fonts.icon14, SUB);
            }
            200..=299 => {
                g.fill_rrect(r, 9., fill);
                let glyph = match form.fields.get((id - 200) as usize).and_then(|f| f.accessory) {
                    Some(Accessory::Reminder) => '\u{E787}',
                    _ => '\u{E8B7}',
                };
                g.icon(glyph, full, &g.fonts.icon18, GOLD);
            }
            300..=399 => {
                g.fill_rrect(r, 7., fill);
                let glyph = if matches!(
                    form.fields.get((id - 300) as usize).and_then(|f| f.accessory),
                    Some(Accessory::Icon)
                ) {
                    '\u{ECA5}'
                } else {
                    '\u{E70D}'
                };
                g.icon(glyph, full, &g.fonts.icon14, if glyph == '\u{ECA5}' { GOLD } else { SUB });
            }
            _ => {}
        }
        if focus {
            let outline = match id {
                1 => TEXT,
                4..=7 => GOLD.fade(0.34),
                _ => GOLD,
            };
            g.stroke_rrect(r, 9., outline, 1.3);
        }
        if g.end().is_ok() {
            g.blit(d.hDC, pw, ph);
        }
    }
    #[cfg(test)]
    pub(super) unsafe fn capture(&self, h: HWND, title: &str) {
        let Some(root) = std::env::var_os("NOCK_FORM_PREVIEW") else { return };
        let bitmap = Gfx::new(self.px(WIDTH), self.px(self.height), 1.).unwrap();
        // EDIT skips WM_PRINTCLIENT while the modal window is still hidden.
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        let _ = RedrawWindow(Some(h), None, None, RDW_ALLCHILDREN | RDW_INVALIDATE | RDW_UPDATENOW);
        bitmap.print_dialog(h);
        let (w, b, data) = bitmap.snapshot();
        let bytes = [&w.to_le_bytes()[..], &b.to_le_bytes()[..], &data[..]].concat();
        std::fs::write(std::path::PathBuf::from(root).join(format!("{title}.raw")), bytes).unwrap();
    }
}

pub(super) unsafe fn message(h: HWND, form: &Form, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    let Some(view) = form.view.as_ref() else { return 0 };
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            view.paint(h, form, dc);
            let _ = EndPaint(h, &ps);
            1
        }
        WM_PRINTCLIENT => {
            view.paint(h, form, HDC(w.0 as _));
            1
        }
        WM_DRAWITEM if l.0 != 0 => {
            view.button(form, &*(l.0 as *const DRAWITEMSTRUCT));
            1
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORDLG | WM_CTLCOLORBTN => {
            let dc = HDC(w.0 as _);
            let (fg, bg) = match msg {
                WM_CTLCOLOREDIT => (TEXT, WELL),
                WM_CTLCOLORSTATIC => (SUB, DIM),
                _ => (TEXT, BG),
            };
            SetTextColor(dc, rgb(fg));
            SetBkColor(dc, rgb(bg));
            SetDCBrushColor(dc, rgb(bg));
            GetStockObject(DC_BRUSH).0 as isize
        }
        WM_MOUSEWHEEL => match &form.panel {
            Some(Panel::Time(_)) => picker::wheel(h, form, w, l),
            Some(Panel::Icons(grid)) => grid.wheel(h, w),
            None => 0,
        },
        WM_NCHITTEST => {
            let mut pt = POINT { x: l.0 as i16 as i32, y: (l.0 >> 16) as i16 as i32 };
            let _ = ScreenToClient(h, &mut pt);
            if pt.y < view.px(66.) && pt.x < view.px(RIGHT - 36.) {
                SetWindowLongPtrW(h, WINDOW_LONG_PTR_INDEX(DWLP_MSGRESULT as i32), HTCAPTION as isize);
                return 1;
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = l.0 as i16 as f32 / view.scale;
            let y = (l.0 >> 16) as i16 as f32 / view.scale;
            for (i, f) in form.fields.iter().enumerate() {
                let r = field_box(i, f);
                if f.editable() && r.contains(x, y) {
                    if let Ok(ctrl) = GetDlgItem(Some(h), 100 + i as i32) {
                        let _ = SetFocus(Some(ctrl));
                    }
                    return 1;
                }
                if f.toggle && Rect::new(24., r.y, RIGHT - 24., r.h).contains(x, y) {
                    choose(h, form, 100 + i as i32);
                    return 1;
                }
            }
            0
        }
        _ => 0,
    }
}

#[cfg(test)]
pub(super) unsafe fn test_select(h: HWND) {
    let Ok(date) = GetDlgItem(Some(h), 4) else { return };
    let Ok(hour) = GetDlgItem(Some(h), 5) else { return };
    let Ok(minute) = GetDlgItem(Some(h), 6) else { return };
    let scale = GetDpiForWindow(h) as f32 / 96.;
    let pos = |x: i32, y: i32| LPARAM(((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize);
    // January 8, 2030, second row, Tuesday.
    SendMessageW(date, WM_LBUTTONDOWN, None, Some(pos((63. * scale) as i32, (107. * scale) as i32)));
    SendMessageW(
        hour,
        WM_KEYDOWN,
        Some(WPARAM(windows::Win32::UI::Input::KeyboardAndMouse::VK_DOWN.0 as usize)),
        None,
    );
    let mut rect = RECT::default();
    let _ = GetWindowRect(minute, &mut rect);
    SendMessageW(
        minute,
        WM_MOUSEWHEEL,
        Some(WPARAM((-120i16 as u16 as usize) << 16)),
        Some(pos(rect.left + 8, rect.top + 8)),
    );
}
