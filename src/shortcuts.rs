//! Global bindings belong to the notch HWND. The application launcher's
//! hotkey targets only send keystrokes and never register anything.
use crate::{
    app::{App, Page, PAGES},
    hotkey::Hotkey,
    options, ui,
};
use windows::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Panel,
    Notch,
    Capture,
    Region,
    Screen,
    Ocr,
    Topmost,
    ArrangeDesktop,
    Notes,
    Options,
    Launcher,
    Tab(Page),
}

pub const COMMON: [Command; 11] = [
    Command::Panel, Command::Notch, Command::Capture, Command::Options, Command::Region,
    Command::Screen, Command::Launcher, Command::Ocr, Command::Topmost, Command::ArrangeDesktop,
    Command::Notes,
];
impl Command {
    fn setting(self) -> String {
        match self {
            Self::Panel => "shortcut_panel".into(),
            Self::Notch => "shortcut_notch".into(),
            Self::Capture => "shortcut_todo".into(),
            Self::Region => "shortcut_region".into(),
            Self::Ocr => "shortcut_ocr".into(),
            Self::Topmost => "shortcut_topmost".into(),
            Self::ArrangeDesktop => "shortcut_arrange_desktop".into(),
            Self::Notes => "shortcut_notes".into(),
            Self::Screen => "shortcut_screen".into(),
            Self::Options => "shortcut_options".into(),
            Self::Launcher => "shortcut_launcher".into(),
            Self::Tab(page) => format!("shortcut_tab_{}", page as u8),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Panel => "展开或收起面板",
            Self::Notch => "显示或隐藏刘海",
            Self::Capture => "快速添加待办",
            Self::Region => "区域截图",
            Self::Screen => "全屏截图",
            Self::Ocr => "提取文字",
            Self::Topmost => "置顶窗口",
            Self::ArrangeDesktop => "整理桌面图标",
            Self::Notes => "显示或隐藏笔记",
            Self::Options => "打开选项",
            Self::Launcher => "打开搜索启动器",
            Self::Tab(page) => ui::tab_label(page),
        }
    }
    pub fn default_key(self) -> Option<Hotkey> {
        Hotkey::parse(match self {
            Self::Panel => "Ctrl+Alt+N",
            Self::Notch => "Ctrl+Alt+H",
            Self::Capture => "Ctrl+Alt+T",
            Self::Launcher => "Alt+Space",
            _ => return None,
        })
    }
    pub fn run(self, app: &mut App) {
        match self {
            Self::Panel => app.toggle_panel(true),
            Self::Notch => app.toggle_tucked(),
            Self::Capture => app.quick_capture(),
            Self::Region => app.capture_screen(false),
            Self::Screen => app.capture_screen(true),
            Self::Ocr => app.capture_ocr(),
            Self::Topmost => app.shortcut_topmost(),
            Self::ArrangeDesktop => app.arrange_desktop_icons(),
            Self::Notes => crate::notes::request(app.hwnd, true),
            Self::Options => options::request_open(app.hwnd),
            Self::Launcher => app.toggle_launcher(false),
            Self::Tab(page) => app.open_shortcut_tab(page),
        }
    }
}
pub struct Binding {
    pub command: Command,
    pub key: Option<Hotkey>,
    id: Option<i32>,
}
impl Binding {
    pub fn inactive(&self) -> bool {
        self.key.is_some() && self.id.is_none()
    }
    pub fn label(&self) -> String {
        self.key.as_ref().map_or_else(String::new, Hotkey::label)
    }
}
pub struct Keys(Vec<Binding>);
impl Default for Keys {
    fn default() -> Self {
        Self(
            COMMON
                .into_iter()
                .chain(PAGES.map(Command::Tab))
                .map(|command| Binding { command, key: command.default_key(), id: None })
                .collect(),
        )
    }
}
pub const BAD_KEY: &str = "请使用 Ctrl、Alt 或 Win 搭配主键，F12 为系统保留键";
impl Keys {
    #[cfg(test)]
    pub(crate) fn preview(bindings: &[(Command, &str)]) -> Self {
        // Simulate active bindings for offscreen rendering without taking global keys.
        let mut keys = Self::default();
        for &(command, label) in bindings {
            let b = keys.0.iter_mut().find(|b| b.command == command).unwrap();
            b.key = Some(Hotkey::parse(label).unwrap());
            b.id = Some(-1);
        }
        keys
    }

    pub fn get(&self, command: Command) -> &Binding {
        self.0.iter().find(|b| b.command == command).expect("known shortcut")
    }
    pub fn load(&mut self, k: &str, v: &str) {
        let Some(binding) = self.0.iter_mut().find(|b| b.command.setting() == k) else { return };
        if v.is_empty() {
            binding.key = None;
        } else if let Some(key) = Hotkey::parse(v).filter(|k| k.global_key().is_some()) {
            binding.key = Some(key);
        }
    }
    pub fn serialize(&self) -> String {
        self.0.iter().map(|b| format!("{}={}\n", b.command.setting(), b.label())).collect()
    }
    pub fn register(&mut self, h: HWND, ocr_ready: bool) {
        for (i, b) in self.0.iter_mut().enumerate() {
            if b.command == Command::Ocr && !ocr_ready {
                continue;
            }
            if b.id.is_some() {
                continue;
            }
            if let Some((flags, vk)) = b.key.as_ref().and_then(Hotkey::global_key) {
                let id = i as i32 + 1;
                if unsafe { RegisterHotKey(Some(h), id, flags, vk) }.is_ok() {
                    b.id = Some(id);
                }
            }
        }
    }
    pub fn unregister(&mut self, h: HWND) {
        for b in &mut self.0 {
            if let Some(id) = b.id.take() {
                unsafe {
                    let _ = UnregisterHotKey(Some(h), id);
                }
            }
        }
    }
    pub fn lookup(&self, id: usize) -> Option<Command> {
        self.0.iter().find(|b| b.id.is_some_and(|i| i as usize == id)).map(|b| b.command)
    }
    pub fn change(&mut self, h: HWND, command: Command, key: Option<Hotkey>) -> Result<(), String> {
        let i = self.0.iter().position(|b| b.command == command).expect("known shortcut");
        let old = self.0[i].id;
        let new = if let Some(ref k) = key {
            if old.is_some() && key == self.0[i].key {
                return Ok(());
            }
            let (flags, vk) = k.global_key().ok_or(BAD_KEY)?;
            if let Some(other) = self.0.iter().find(|b| b.command != command && b.key == key
                && (b.command != Command::Ocr || b.id.is_some())) {
                return Err(format!("{} 已分配给「{}」", k.label(), other.command.name()));
            }
            // Acquire the candidate under a spare ID before releasing the working binding.
            let base = i as i32 + 1;
            let id = if old == Some(base) { base + self.0.len() as i32 } else { base };
            unsafe { RegisterHotKey(Some(h), id, flags, vk) }
                .map_err(|_| format!("{} 已被占用或由系统保留，请换一组", k.label()))?;
            Some(id)
        } else {
            None
        };
        if let Some(id) = old {
            if unsafe { UnregisterHotKey(Some(h), id) }.is_err() {
                if let Some(new) = new {
                    unsafe {
                        let _ = UnregisterHotKey(Some(h), new);
                    }
                }
                return Err("原快捷键未能解除，更改已取消".into());
            }
        }
        self.0[i].id = new;
        self.0[i].key = key;
        Ok(())
    }
    pub fn sync_ocr(&mut self, h: HWND, enabled: bool) {
        let binding = self.0.iter_mut().find(|b| b.command == Command::Ocr).unwrap();
        if enabled {
            let key = binding.key.clone();
            let _ = self.change(h, Command::Ocr, key);
        } else if let Some(id) = binding.id.take() {
            unsafe { let _ = UnregisterHotKey(Some(h), id); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    #[test]
    fn defaults_flags_and_persistence() {
        let mut keys = Keys::default();
        assert_eq!(keys.get(Command::Panel).label(), "Ctrl+Alt+N");
        assert_eq!(keys.get(Command::Notch).label(), "Ctrl+Alt+H");
        assert_eq!(keys.get(Command::Capture).label(), "Ctrl+Alt+T");
        assert_eq!(keys.get(Command::Launcher).label(), "Alt+Space");
        for (label, flags) in [("Ctrl+N", MOD_CONTROL), ("Alt+N", MOD_ALT), ("Win+Shift+N", MOD_WIN | MOD_SHIFT)] {
            let (mods, vk) = Hotkey::parse(label).unwrap().global_key().unwrap();
            assert_eq!(mods, flags | MOD_NOREPEAT);
            assert_eq!(vk, 'N' as u32);
        }
        for label in ["A", "Shift+A", "Alt+F12", "Esc", "Ctrl+Ctrl+A"] {
            assert!(Hotkey::parse(label).and_then(|k| k.global_key()).is_none());
        }
        assert!(keys.get(Command::Ocr).key.is_none());
        assert!(keys.get(Command::Topmost).key.is_none());
        assert!(keys.get(Command::ArrangeDesktop).key.is_none());
        assert!(keys.get(Command::Notes).key.is_none());
        keys.load("shortcut_notes", "Ctrl+Shift+F19");
        keys.load("shortcut_topmost", "Alt+F20");
        keys.load("shortcut_arrange_desktop", "Alt+F21");
        keys.load("shortcut_ocr", "Ctrl+Alt+Q");
        keys.load("shortcut_panel", "");
        keys.load("shortcut_notch", "garbage");
        keys.load(&Command::Tab(Page::Shelf).setting(), "shift+ctrl+F22");
        let mut next = Keys::default();
        for line in keys.serialize().lines() {
            let (k, v) = line.split_once('=').unwrap();
            next.load(k, v);
        }
        assert!(next.get(Command::Panel).key.is_none());
        assert_eq!(next.get(Command::Notch).label(), "Ctrl+Alt+H");
        assert_eq!(next.get(Command::Tab(Page::Shelf)).label(), "Ctrl+Shift+F22");
        assert_eq!(next.get(Command::Ocr).label(), "Ctrl+Alt+Q");
        assert_eq!(next.get(Command::Topmost).label(), "Alt+F20");
        assert_eq!(next.get(Command::ArrangeDesktop).label(), "Alt+F21");
        assert_eq!(next.get(Command::Notes).label(), "Ctrl+Shift+F19");
        next.load("shortcut_notes", "");
        assert!(next.get(Command::Notes).key.is_none());
        assert!(next.lookup(999).is_none());
    }
}
