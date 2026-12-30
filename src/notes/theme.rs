//! Notes follow the selected theme. Shelf confirmations always use the dark palette.
//! EDIT colour messages can arrive while Window is already borrowed.
use super::*;
use std::cell::Cell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    System,
    Light,
    Dark,
}

impl Mode {
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
    pub fn icon(self) -> char {
        match self {
            Self::System => '\u{E7F4}',
            Self::Light => '\u{E706}',
            Self::Dark => '\u{E708}',
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::System => "笔记主题 · 跟随系统",
            Self::Light => "笔记主题 · 浅色",
            Self::Dark => "笔记主题 · 深色",
        }
    }

    pub fn apply(self) -> bool {
        let light = match self {
            Self::System => sys::apps_light_theme(),
            Self::Light => true,
            Self::Dark => false,
        };
        LIGHT_MODE.replace(light) != light
    }
}

thread_local! {
    static LIGHT_MODE:Cell<bool>=const { Cell::new(false) };
}

pub(crate) struct Palette {
    pub light: bool,
    pub canvas: Color,
    pub card: Color,
    pub field: Color,
    pub popup: Color,
    pub text: Color,
    pub secondary: Color,
    pub muted: Color,
    pub blue: Color,
    pub selected: Color,
    pub active: Color,
    pub link: Color,
    pub warning: Color,
    pub error: Color,
    pub mark_bg: Color,
    pub mark_text: Color,
    pub inline_bg: Color,
    pub inline_text: Color,
    pub code_bg: Color,
    pub code_text: Color,
    pub code_head: Color,
    pub table_head: Color,
    pub tags: [Color; 6],
    pub syntax: [Color; 6],
    pub alerts: [Color; 5],
}

const fn rgb(hex: u32) -> Color {
    Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub(crate) static DARK: Palette = Palette {
    light: false,
    canvas: rgb(0x121418),
    card: rgb(0x1c1f25),
    field: rgb(0x22262d),
    popup: rgb(0x242830),
    text: rgb(0xf1f3f6),
    secondary: rgb(0xb8bcc6),
    muted: rgb(0x959ba7),
    blue: rgb(0x74b2ff),
    selected: rgb(0x1d324e),
    active: rgb(0x253c57),
    link: rgb(0x7dbbff),
    warning: rgb(0xffbe77),
    error: rgb(0xff8b8b),
    mark_bg: rgb(0x7e5522),
    mark_text: rgb(0xffde96),
    inline_bg: rgb(0x284441),
    inline_text: rgb(0x98dac2),
    code_bg: rgb(0x13161c),
    code_text: rgb(0xdce2ec),
    code_head: rgb(0x262b34),
    table_head: rgb(0x2a303b),
    tags: crate::gfx::NAME_COLORS,
    syntax: [
        rgb(0xcda4ff),
        rgb(0x9edaaf),
        rgb(0x8b9dae),
        rgb(0xffbb7e),
        rgb(0x80c2ff),
        rgb(0x7adcd5),
    ],
    alerts: [
        rgb(0x74b5ff),
        rgb(0x63d39c),
        rgb(0xbf9cff),
        rgb(0xf7c25a),
        rgb(0xff7c81),
    ],
};
static LIGHT: Palette = Palette {
    light: true,
    canvas: rgb(0xf0f3f7),
    card: rgb(0xffffff),
    field: rgb(0xe3e8ef),
    popup: rgb(0xf6f8fb),
    text: rgb(0x182233),
    secondary: rgb(0x3e4c60),
    muted: rgb(0x5d6b80),
    blue: rgb(0x1262bc),
    selected: rgb(0xd9eaff),
    active: rgb(0xcfe4ff),
    link: rgb(0x1364bd),
    warning: rgb(0x96550d),
    error: rgb(0xb3333a),
    mark_bg: rgb(0xffe2a5),
    mark_text: rgb(0x643300),
    inline_bg: rgb(0xe4f4ee),
    inline_text: rgb(0x10634b),
    code_bg: rgb(0xf5f7fa),
    code_text: rgb(0x253a55),
    code_head: rgb(0xeaf0f7),
    table_head: rgb(0xf0f3f8),
    tags: [
        rgb(0x945113),
        rgb(0x10629b),
        rgb(0x6740b7),
        rgb(0x18734b),
        rgb(0xac365c),
        rgb(0x7a6200),
    ],
    syntax: [
        rgb(0x7040b3),
        rgb(0x0d6c4c),
        rgb(0x586b83),
        rgb(0xa04b0b),
        rgb(0x115fac),
        rgb(0x047074),
    ],
    alerts: [
        rgb(0x1262bc),
        rgb(0x14714c),
        rgb(0x7040b3),
        rgb(0x8d5800),
        rgb(0xb3333a),
    ],
};

pub(crate) fn colors() -> &'static Palette {
    if LIGHT_MODE.get() {
        &LIGHT
    } else {
        &DARK
    }
}

impl Palette {
    pub fn overlay(&self, opacity: f32) -> Color {
        if self.light {
            self.text.fade(opacity)
        } else {
            Color::white(opacity)
        }
    }

    pub fn tag(&self, source: Color) -> Color {
        if !self.light {
            return source;
        }
        crate::gfx::NAME_COLORS
            .iter()
            .position(|&c| c == source)
            .map_or(self.blue, |i| self.tags[i])
    }
}

pub(super) fn native(c: Color) -> COLORREF {
    let byte = |v: f32| (v * 255.).round() as u32;
    COLORREF(byte(c.0) | (byte(c.1) << 8) | (byte(c.2) << 16))
}

pub(super) unsafe fn edit_colors(dc: HDC, search: bool) -> LRESULT {
    let p = colors();
    let bg = native(if search { p.field } else { p.card });
    SetTextColor(dc, native(p.text));
    SetBkColor(dc, bg);
    SetDCBrushColor(dc, bg);
    LRESULT(GetStockObject(DC_BRUSH).0 as isize)
}

impl Window {
    pub(super) fn set_theme(&mut self, mode: Mode) {
        let changed = self.mode != mode;
        self.mode = mode;
        if changed {
            self.remember_caret();
            local::save(&self.book, mode);
        }
        if mode.apply() {
            // DirectWrite layouts retain foreground brushes for inline styles.
            if let Some(p) = &mut self.preview {
                p.reset_layout();
            }
            unsafe {
                let _ = RedrawWindow(
                    Some(self.h),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
                );
            }
        }
        if changed {
            self.hot = None;
            self.feedback(mode.hint());
        }
    }
}

pub(super) unsafe fn menu(h: HWND) {
    let Some(Some((selected, mut pt))) = with_window(|w| {
        let r = w.hits.iter().find(|(_, a)| *a == Action::Theme)?.0;
        Some((
            w.mode,
            POINT {
                x: ((r.x + r.w) * w.scale).round() as i32,
                y: ((r.y + r.h + 3.) * w.scale).round() as i32,
            },
        ))
    }) else {
        return;
    };
    if !ClientToScreen(h, &mut pt).as_bool() {
        return;
    }
    let Ok(menu) = CreatePopupMenu() else { return };
    let choices = [
        (Mode::System, w!("跟随系统")),
        (Mode::Light, w!("浅色")),
        (Mode::Dark, w!("深色")),
    ];
    for (i, &(mode, label)) in choices.iter().enumerate() {
        let flags = if mode == selected { MF_CHECKED } else { MF_STRING };
        if AppendMenuW(menu, flags, i + 1, label).is_err() {
            let _ = DestroyMenu(menu);
            return;
        }
    }
    let command = TrackPopupMenu(
        menu,
        TPM_RIGHTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
        pt.x,
        pt.y,
        None,
        h,
        None,
    );
    let _ = DestroyMenu(menu);
    if let Some(&(mode, _)) = choices.get((command.0 as usize).wrapping_sub(1)) {
        with_window(|w| {
            if w.h == h {
                w.set_theme(mode)
            }
        });
    }
}
