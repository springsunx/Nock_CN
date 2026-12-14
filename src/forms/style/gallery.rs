use super::*;
use crate::{
    gfx::Bitmap,
    icons::{Library, Location},
};
use std::{
    cell::{Cell, RefCell},
    path::Path,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;

const COLS: u32 = 8;
const PAGE: u32 = COLS * 4;
const PREV: Rect = Rect::new(302., 5., 32., 30.);
const NEXT: Rect = Rect::new(426., 5., 32., 30.);
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    Page(i32),
    Index(u32),
}

pub(in crate::forms) struct Gallery {
    location: Location,
    library: Library,
    index: Cell<u32>,
    hover: Cell<Option<Hit>>,
    rest: Cell<i32>,
    cache: RefCell<Option<(u32, Vec<Option<Bitmap>>)>>,
}
impl Gallery {
    pub(in crate::forms) fn open(value: &str) -> std::result::Result<Self, &'static str> {
        let location =
            Location::parse(value).filter(Location::library).ok_or("请先选择 ICL 文件或填写图标库路径")?;
        let library = Library::open(&location.path)?;
        let index = if location.index < library.count { location.index } else { 0 };
        Ok(Self {
            location,
            library,
            index: Cell::new(index),
            hover: Cell::new(None),
            rest: Cell::new(0),
            cache: RefCell::new(None),
        })
    }
    fn start(&self) -> u32 {
        self.index.get() / PAGE * PAGE
    }
    pub(super) fn reset_cache(&self) {
        self.cache.borrow_mut().take();
    }
    pub(in crate::forms) fn selection(&self) -> Option<String> {
        let index = self.index.get();
        self.library.extract(index)?;
        Some(format!("{},{}", self.location.raw, index))
    }
    fn rect(local: u32) -> Rect {
        Rect::new(2. + (local % COLS) as f32 * 57.5, 40. + (local / COLS) as f32 * 65., 57.5, 65.)
    }
    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        if PREV.contains(x, y) && self.start() > 0 {
            return Some(Hit::Page(-1));
        }
        if NEXT.contains(x, y) && self.start() + PAGE < self.library.count {
            return Some(Hit::Page(1));
        }
        (0..PAGE.min(self.library.count - self.start()))
            .find(|&i| Self::rect(i).contains(x, y))
            .map(|i| Hit::Index(self.start() + i))
    }
    fn load(&self, g: &Gfx) {
        let start = self.start();
        if self.cache.borrow().as_ref().is_some_and(|(page, _)| *page == start) {
            return;
        }
        let images = (start..(start + PAGE).min(self.library.count))
            .map(|i| self.library.extract(i).and_then(|icon| icon.bitmap(g)))
            .collect();
        self.cache.replace(Some((start, images)));
    }
    pub(super) fn footer(&self, g: &Gfx, height: f32) {
        self.load(g);
        let cache = self.cache.borrow();
        let image = cache.as_ref().and_then(|(_, icons)| icons[(self.index.get() % PAGE) as usize].as_ref());
        if let Some(bmp) = image {
            g.draw_bitmap(bmp, Rect::new(26., height - 53., 32., 32.), 0., 1.);
        }
        let text = if image.is_some() {
            format!("图标编号  {}", self.index.get())
        } else {
            "图标无法读取，请选择其他项".to_string()
        };
        g.text(
            &text,
            Rect::new(70., height - 56., 222., 38.),
            &g.fonts.body,
            if image.is_some() { TEXT } else { GOLD },
            Align::Left,
        );
    }
    pub(super) fn draw(&self, g: &Gfx) {
        self.load(g);
        let f = &g.fonts;
        let label = Path::new(&self.location.path).file_name().unwrap_or_default().to_string_lossy();
        g.text(&label, Rect::new(10., 4., 188., 32.), &f.menu, TEXT, Align::Left);
        g.text(
            &format!("共 {} 个", self.library.count),
            Rect::new(200., 4., 92., 32.),
            &f.small,
            SUB,
            Align::Right,
        );
        let page = self.start() / PAGE + 1;
        let pages = self.library.count.div_ceil(PAGE);
        let hot = self.hover.get();
        for (r, delta, enabled, glyph) in [(PREV, -1, page > 1, '\u{E76B}'), (NEXT, 1, page < pages, '\u{E76C}')] {
            g.fill_rrect(r, 8., if hot == Some(Hit::Page(delta)) { EDGE } else { WELL });
            g.icon(glyph, r, &f.icon14, if enabled { GOLD } else { SUB.fade(0.38) });
        }
        g.text(&format!("{page} / {pages}"), Rect::new(334., 4., 92., 32.), &f.small, TEXT, Align::Center);
        let cache = self.cache.borrow();
        let Some((start, images)) = cache.as_ref() else { return };
        for (i, bitmap) in images.iter().enumerate() {
            let index = *start + i as u32;
            let r = Self::rect(i as u32);
            let tile = Rect::new(r.x + 3., r.y + 2., r.w - 6., r.h - 4.);
            let selected = index == self.index.get();
            if selected {
                g.fill_rrect(tile, 9., GOLD.fade(0.14));
                g.stroke_rrect(tile, 9., GOLD, 1.);
            } else if hot == Some(Hit::Index(index)) {
                g.fill_rrect(tile, 9., WELL);
            }
            if let Some(bmp) = bitmap {
                g.draw_bitmap(bmp, Rect::new((r.cx() - 16.).round(), r.y + 8., 32., 32.), 0., 1.);
            } else {
                g.icon('\u{E783}', Rect::new(r.x, r.y + 8., r.w, 32.), &f.icon18, SUB);
            }
            g.text(
                &index.to_string(),
                Rect::new(r.x, r.y + 41., r.w, 19.),
                &f.small,
                if selected { GOLD } else { SUB },
                Align::Center,
            );
        }
    }
    unsafe fn select(&self, h: HWND, hit: Hit) {
        let next = match hit {
            Hit::Index(index) => index,
            Hit::Page(delta) => {
                let new_start = self.start() as i32 + delta * PAGE as i32;
                if new_start < 0 || new_start >= self.library.count as i32 {
                    return;
                }
                (new_start as u32 + self.index.get() % PAGE).min(self.library.count - 1)
            }
        };
        if next >= self.library.count {
            return;
        }
        self.index.set(next);
        self.hover.set(None);
        let _ = InvalidateRect(Some(h), None, false);
        if let Ok(grid) = GetDlgItem(Some(h), 7) {
            let _ = InvalidateRect(Some(grid), None, false);
        }
    }
    pub(super) unsafe fn wheel(&self, h: HWND, w: WPARAM) -> isize {
        let total = self.rest.get() - (w.0 >> 16) as i16 as i32;
        self.rest.set(total % 120);
        if total.abs() >= 120 {
            self.select(h, Hit::Page(total / 120));
        }
        1
    }
}
pub(super) unsafe extern "system" fn events(
    child: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_GETDLGCODE {
        return LRESULT(DefSubclassProc(child, msg, w, l).0 | DLGC_WANTARROWS as isize);
    }
    if !matches!(
        msg,
        WM_KEYDOWN | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_MOUSEWHEEL
    ) {
        return DefSubclassProc(child, msg, w, l);
    }
    let Ok(h) = GetParent(child) else { return LRESULT(0) };
    let Some(form) = (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Form).as_ref() else { return LRESULT(0) };
    let (Some(Panel::Icons(grid)), Some(view)) = (&form.panel, &form.view) else { return LRESULT(0) };
    match msg {
        WM_MOUSEWHEEL => {
            grid.wheel(h, w);
        }
        WM_KEYDOWN => {
            let n = grid.index.get();
            let hit = match VIRTUAL_KEY(w.0 as u16) {
                VK_LEFT => Hit::Index(n.saturating_sub(1)),
                VK_RIGHT => Hit::Index(n + 1),
                VK_UP => Hit::Index(n.saturating_sub(COLS)),
                VK_DOWN => Hit::Index((n + COLS).min(grid.library.count - 1)),
                VK_HOME => Hit::Index(0),
                VK_END => Hit::Index(grid.library.count - 1),
                VK_PRIOR => Hit::Page(-1),
                VK_NEXT => Hit::Page(1),
                VK_RETURN => {
                    let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(1), LPARAM(0));
                    return LRESULT(0);
                }
                _ => return DefSubclassProc(child, msg, w, l),
            };
            grid.select(h, hit);
        }
        _ => {
            let hit = if msg == WM_MOUSELEAVE {
                None
            } else {
                grid.hit(l.0 as i16 as f32 / view.scale, (l.0 >> 16) as i16 as f32 / view.scale)
            };
            if msg == WM_MOUSEMOVE || msg == WM_MOUSELEAVE {
                if grid.hover.replace(hit) != hit {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: child,
                        ..Default::default()
                    };
                    if msg == WM_MOUSEMOVE {
                        let _ = TrackMouseEvent(&mut track);
                    }
                    let _ = InvalidateRect(Some(child), None, false);
                }
            } else if let Some(item) = hit {
                let _ = SetFocus(Some(child));
                grid.select(h, item);
                if msg == WM_LBUTTONDBLCLK && matches!(item, Hit::Index(_)) {
                    let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(1), LPARAM(0));
                }
            }
        }
    }
    LRESULT(0)
}
