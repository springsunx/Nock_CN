use super::*;
use crate::{
    forms,
    hotkey::Hotkey,
    shortcuts::{BAD_KEY, COMMON},
};

fn step(view: Rect) -> f32 {
    if view.w < 350. {
        70.
    } else {
        46.
    }
}
fn common(cfg: &store::Config) -> impl Iterator<Item = Shortcut> + '_ {
    COMMON.into_iter().filter(|&command| command != Shortcut::Ocr || cfg.ocr_ready)
}

pub(super) fn height(view: Rect, cfg: &store::Config) -> f32 {
    62. + step(view) * (common(cfg).count() + crate::app::PAGES.len()) as f32
}

impl Options {
    pub(super) fn draw_keys(
        &self,
        view: Rect,
        mut y: f32,
        cfg: &store::Config,
        accent: Color,
        hits: &mut Vec<Hit>,
    ) {
        let g = &self.gfx;
        let f = &g.fonts;
        let compact = view.w < 350.;
        let row = step(view);
        let common_len = common(cfg).count();
        for (idx, command) in
            common(cfg).chain(cfg.tab_order.iter().copied().map(Shortcut::Tab)).enumerate()
        {
            if idx == 0 || idx == common_len {
                let (title, len) = if idx == 0 {
                    ("全局操作", common_len)
                } else {
                    ("打开标签页", cfg.tab_order.len())
                };
                if idx > 0 {
                    y += 10.;
                }
                g.text(title, Rect::new(view.x + 3., y, view.w - 6., 26.), &f.menu, MUTED, Align::Left);
                y += 26.;
                g.fill_rrect(Rect::new(view.x, y, view.w, row * len as f32), 12., GROUP);
            } else {
                g.line((view.x + 12., y), (view.x + view.w - 12., y), 1., LINE);
            }
            let binding = cfg.shortcuts.get(command);
            let recording = self.recording == Some(command);
            let reset = command.default_key().is_some_and(|k| binding.key.as_ref() != Some(&k));
            let right = view.x + view.w - 8.;
            let cy = y + if compact { 47. } else { row / 2. };
            let mut end = right;
            for (action, glyph, show) in [
                (Action::ClearKey(command), '\u{E711}', binding.key.is_some()),
                (Action::TypeKey(command), '\u{E70F}', true),
                (Action::DefaultKey(command), '\u{E7A7}', reset),
            ] {
                if show {
                    let r = Rect::new(end - 28., cy - 14., 28., 28.);
                    self.draw_hit(action, r, hits, true, accent, false);
                    g.icon(glyph, r, &f.icon14, if self.hot == Some(action) { accent } else { MUTED });
                }
                if !compact || show {
                    end -= 29.;
                }
            }
            let left = if compact { view.x + 8. } else { (right - 255.).max(view.x + 118.) };
            let r = Rect::new(left, cy - 15., end - left - 5., 30.);
            let name_w = if compact { view.w - 24. } else { left - view.x - 16. };
            g.text(
                command.name(),
                Rect::new(view.x + 12., y, name_w, if compact { 27. } else { row }),
                &f.menu,
                TEXT,
                Align::Left,
            );
            let action = Action::Record(command);
            g.fill_rrect(r, 10., PANEL_FIELD);
            self.draw_hit(action, r, hits, true, accent, recording);
            let (label, ink) = if recording {
                ("请按组合键…".into(), accent)
            } else if binding.inactive() {
                (format!("{} · 未生效", binding.label()), Color::rgb(255, 165, 135))
            } else if binding.key.is_some() {
                (binding.label(), TEXT)
            } else {
                ("未设置".into(), MUTED)
            };
            if recording {
                g.stroke_rrect(r, 10., accent, 1.);
            }
            g.text(&label, Rect::new(r.x + 3., r.y, r.w - 6., r.h), &f.small, ink, Align::Center);
            y += row;
        }
    }
}

pub(super) fn apply(app: &mut App, command: Shortcut, key: Option<Hotkey>) {
    let Some(opts) = &mut app.options else { return };
    opts.recording = None;
    let clear = key.is_none();
    opts.key_error = app.cfg.shortcuts.change(app.hwnd, command, key).err();
    if opts.key_error.is_none() {
        store::save_config(&app.cfg);
        opts.status = if clear { "快捷键已清除" } else { "快捷键已生效" };
    }
}

// A text-only path lets users enter a chord without invoking Windows or another app's shortcut.
pub(super) fn type_key(app: &mut App, command: Shortcut) {
    let Some(opts) = &app.options else { return };
    let title = format!("快捷键 · {}", command.name());
    let value = app.cfg.shortcuts.get(command).label();
    if let Some(values) = forms::edit(
        opts.hwnd,
        &title,
        '\u{E765}',
        vec![forms::text("组合键", &value)],
        "请逐字输入，例如 Ctrl+Alt+K。留空保存可清除快捷键。",
        |v| (!v[0].is_empty() && Hotkey::parse(&v[0]).and_then(|k| k.global_key()).is_none()).then_some(BAD_KEY),
    ) {
        apply(app, command, Hotkey::parse(&values[0]));
    }
}

pub(super) fn pressed(app: &mut App, vk: VIRTUAL_KEY) {
    let Some(opts) = &mut app.options else { return };
    let Some(command) = opts.recording else { return };
    match vk {
        VK_ESCAPE => {
            opts.recording = None;
            opts.key_error = None;
        }
        VK_CONTROL | VK_MENU | VK_SHIFT | VK_LCONTROL | VK_RCONTROL | VK_LSHIFT | VK_RSHIFT | VK_LMENU
        | VK_RMENU | VK_LWIN | VK_RWIN => return,
        _ => {
            let key = Hotkey::from_press(vk);
            if vk == VK_DELETE && key.as_ref().is_some_and(|k| k.label() == "Delete") {
                apply(app, command, None);
            } else if let Some(k) = key.filter(|k| k.global_key().is_some()) {
                apply(app, command, Some(k));
            } else {
                opts.key_error = Some(BAD_KEY.to_owned());
            }
        }
    }
    redraw(app);
}

// Windows routes already registered chords to the notch as WM_HOTKEY, even when
// the options window is focused. Consume them here instead of running the command.
pub(crate) fn capture_registered(app: &mut App, source: Shortcut) -> bool {
    let Some(opts) = &app.options else { return false };
    if !unsafe { IsWindowEnabled(opts.hwnd) }.as_bool() {
        return true;
    }
    let Some(target) = opts.recording else { return false };
    let key = app.cfg.shortcuts.get(source).key.clone();
    apply(app, target, key);
    redraw(app);
    true
}

#[test]
#[ignore = "Windows shortcut registration with isolated APPDATA"]
fn global_keys_live() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let mut app = App::new(HWND::default(), 1.).unwrap();
    let opts = Options::new(sys::pick_monitor(0)).unwrap();
    let h = opts.hwnd;
    app.hwnd = h;
    app.options = Some(opts);
    if let Some(path) = std::env::var_os("NOCK_KEYS_PREVIEW") {
        if std::env::var_os("NOCK_KEYS_EXAMPLE").is_some() {
            app.cfg.shortcuts.load("shortcut_panel", "Ctrl+Alt+Shift+N");
            app.cfg.shortcuts.load("shortcut_notch", "Ctrl+Alt+Shift+H");
            app.cfg.shortcuts.load("shortcut_todo", "Ctrl+Alt+Shift+T");
        }
        app.cfg.shortcuts.register(h, false);
        let opts = app.options.as_mut().unwrap();
        opts.category = Category::Keys;
        opts.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        let (w, b, data) = opts.gfx.snapshot();
        std::fs::write(path, [&w.to_le_bytes()[..], &b.to_le_bytes()[..], &data[..]].concat()).unwrap();
        app.cfg.shortcuts.unregister(h);
    }
    // No real keystrokes: use high function keys on an invisible test window.
    let keys = &mut app.cfg.shortcuts;
    keys.load("shortcut_panel", "Ctrl+Shift+F22");
    keys.load("shortcut_notch", "Alt+Shift+F22");
    keys.load("shortcut_todo", "");
    keys.load("shortcut_ocr", "Ctrl+Shift+F24");
    keys.load("shortcut_topmost", "Ctrl+Shift+F20");
    keys.load("shortcut_arrange_desktop", "Ctrl+Shift+F21");
    keys.load("shortcut_notes", "Ctrl+Shift+F19");
    keys.load("shortcut_launcher", "");
    keys.register(h, false);
    for command in [Shortcut::Topmost, Shortcut::ArrangeDesktop, Shortcut::Notes] {
        let id = COMMON.iter().position(|&key| key == command).unwrap() + 1;
        assert_eq!(keys.lookup(id), Some(command));
    }
    assert!(keys.get(Shortcut::Ocr).inactive());
    keys.sync_ocr(h, true);
    assert!(!keys.get(Shortcut::Ocr).inactive());
    keys.sync_ocr(h, false);
    assert!(keys.get(Shortcut::Ocr).inactive());
    assert_eq!(keys.lookup(1), Some(Shortcut::Panel));
    assert_eq!(keys.lookup(2), Some(Shortcut::Notch));
    assert_eq!(keys.lookup(3), None);
    let opts = app.options.as_mut().unwrap();
    opts.category = Category::Keys;
    opts.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
    assert!(opts.scroll_max > 0.);
    for command in [Shortcut::Topmost, Shortcut::ArrangeDesktop, Shortcut::Notes] {
        assert!(opts.hits.iter().any(|hit| hit.action == Action::Record(command)));
    }
    let click = |app: &mut App, action: Action| {
        let opts = app.options.as_ref().unwrap();
        let hit = opts.hits.iter().find(|hit| hit.action == action).copied().unwrap();
        assert!(opts.hit_at(hit.rect.cx(), hit.rect.cy()).is_some_and(|h| h.action == action));
        activate(app, hit);
    };
    click(&mut app, Action::Record(Shortcut::Options));
    pressed(&mut app, VK_ESCAPE);
    assert!(app.options.as_ref().unwrap().recording.is_none());
    click(&mut app, Action::Record(Shortcut::Options));
    assert!(capture_registered(&mut app, Shortcut::Panel));
    assert!(app.options.as_ref().unwrap().key_error.is_some());
    assert!(app.cfg.shortcuts.get(Shortcut::Options).key.is_none());
    assert!(!app.expanded);
    let reserved = Hotkey::parse("Ctrl+Shift+F23").unwrap();
    let (flags, vk) = reserved.global_key().unwrap();
    unsafe {
        RegisterHotKey(None, 900, flags, vk).unwrap();
    }
    apply(&mut app, Shortcut::Panel, Some(reserved));
    assert!(app.options.as_ref().unwrap().key_error.is_some());
    assert_eq!(app.cfg.shortcuts.lookup(1), Some(Shortcut::Panel));
    assert_eq!(app.cfg.shortcuts.get(Shortcut::Panel).label(), "Ctrl+Shift+F22");
    unsafe {
        UnregisterHotKey(None, 900).unwrap();
    }
    // Set modifiers only in the test thread's input queue, without sending keys.
    click(&mut app, Action::Record(Shortcut::Panel));
    let mut original = [0u8; 256];
    unsafe {
        GetKeyboardState(&mut original).unwrap();
    }
    let mut held = [0u8; 256];
    for vk in [VK_CONTROL, VK_LCONTROL, VK_SHIFT, VK_RSHIFT] {
        held[vk.0 as usize] = 0x80;
    }
    unsafe {
        SetKeyboardState(&held).unwrap();
    }
    pressed(&mut app, VK_F23);
    unsafe {
        SetKeyboardState(&original).unwrap();
    }
    redraw(&mut app);
    assert!(app.options.as_ref().unwrap().key_error.is_none());
    assert_eq!(store::load_config().shortcuts.get(Shortcut::Panel).label(), "Ctrl+Shift+F23");
    assert_eq!(store::load_config().shortcuts.get(Shortcut::Notes).label(), "Ctrl+Shift+F19");
    apply(&mut app, Shortcut::Notes, None);
    assert!(store::load_config().shortcuts.get(Shortcut::Notes).key.is_none());
    assert!(app.cfg.shortcuts.lookup(1).is_none());
    click(&mut app, Action::ClearKey(Shortcut::Panel));
    assert!(store::load_config().shortcuts.get(Shortcut::Panel).key.is_none());
    apply(&mut app, Shortcut::Tab(Page::Apps), Hotkey::parse("Ctrl+Shift+F23"));
    assert_eq!(store::load_config().shortcuts.get(Shortcut::Tab(Page::Apps)).label(), "Ctrl+Shift+F23");
    app.cfg.shortcuts.unregister(h);
    unsafe {
        RegisterHotKey(None, 901, flags, vk).unwrap();
        UnregisterHotKey(None, 901).unwrap();
    }
    app.hwnd = HWND::default();
    app.options = None;
    unsafe {
        DestroyWindow(h).unwrap();
    }
    app.cfg.auto_hide = true;
    app.tucked = true;
    Shortcut::Tab(Page::Apps).run(&mut app);
    assert!(app.pinned && app.expanded && !app.tucked && !app.hidden);
    assert_eq!(app.page, Page::Apps);
    Shortcut::Panel.run(&mut app);
    assert!(!app.expanded);
}
