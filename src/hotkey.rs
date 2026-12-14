use windows::Win32::UI::Input::KeyboardAndMouse::*;

const PREFIX: &str = "hotkey:";
const MODIFIERS: [(u8, &str, VIRTUAL_KEY, VIRTUAL_KEY); 4] = [
    (1, "Ctrl", VK_LCONTROL, VK_RCONTROL),
    (2, "Alt", VK_LMENU, VK_RMENU),
    (4, "Shift", VK_LSHIFT, VK_RSHIFT),
    (8, "Win", VK_LWIN, VK_RWIN),
];

const NAMED_KEYS: &[(&str, VIRTUAL_KEY)] = &[
    ("Enter", VK_RETURN), ("Space", VK_SPACE), ("Tab", VK_TAB),
    ("Esc", VK_ESCAPE), ("Backspace", VK_BACK), ("Delete", VK_DELETE),
    ("Insert", VK_INSERT), ("Home", VK_HOME), ("End", VK_END),
    ("PageUp", VK_PRIOR), ("PageDown", VK_NEXT),
    ("Left", VK_LEFT), ("Right", VK_RIGHT), ("Up", VK_UP), ("Down", VK_DOWN),
    ("PrintScreen", VK_SNAPSHOT), ("Pause", VK_PAUSE),
    ("Minus", VK_OEM_MINUS), ("Plus", VK_OEM_PLUS), ("Comma", VK_OEM_COMMA),
    ("Period", VK_OEM_PERIOD), ("Slash", VK_OEM_2), ("Backslash", VK_OEM_5),
    ("Semicolon", VK_OEM_1), ("Quote", VK_OEM_7), ("Tilde", VK_OEM_3),
    ("LeftBracket", VK_OEM_4), ("RightBracket", VK_OEM_6),
    ("NumpadAdd", VK_ADD), ("NumpadSubtract", VK_SUBTRACT), ("NumpadMultiply", VK_MULTIPLY),
    ("NumpadDivide", VK_DIVIDE), ("NumpadDecimal", VK_DECIMAL),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkey {
    modifiers: u8,
    key: VIRTUAL_KEY,
    key_name: String,
}

impl Hotkey {
    pub fn parse(text: &str) -> Option<Self> {
        let parts = text.replace('＋', "+");
        let mut parts = parts.split('+').map(str::trim);
        let (key, key_name) = parse_key(parts.next_back()?)?;
        let mut modifiers = 0;
        for part in parts {
            let flag = match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => 1,
                "alt" => 2,
                "shift" => 4,
                "win" | "windows" => 8,
                _ => return None,
            };
            if modifiers & flag != 0 { return None; }
            modifiers |= flag;
        }
        Some(Self { modifiers, key, key_name })
    }

    pub fn from_press(key: VIRTUAL_KEY) -> Option<Self> {
        let key_name = match key.0 {
            0x30..=0x39 | 0x41..=0x5a => char::from(key.0 as u8).to_string(),
            n if (VK_F1.0..=VK_F24.0).contains(&n) => format!("F{}", n - VK_F1.0 + 1),
            n if (VK_NUMPAD0.0..=VK_NUMPAD9.0).contains(&n) => format!("Numpad{}", n - VK_NUMPAD0.0),
            _ => NAMED_KEYS.iter().find(|(_, vk)| *vk == key)?.0.to_string(),
        };
        let held = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) < 0 };
        let mut modifiers = 0;
        for (flag, _, left, right) in MODIFIERS {
            if held(left) || held(right) { modifiers |= flag; }
        }
        Some(Self { modifiers, key, key_name })
    }

    pub fn global_key(&self) -> Option<(HOT_KEY_MODIFIERS, u32)> {
        // The launcher uses Ctrl=1 and Alt=2, the opposite of MOD_CONTROL and MOD_ALT.
        if self.modifiers == 0 || self.modifiers == 4 || self.key == VK_F12 { return None; }
        let mut flags = MOD_NOREPEAT;
        for (bit, flag) in [(1, MOD_CONTROL), (2, MOD_ALT), (4, MOD_SHIFT), (8, MOD_WIN)] {
            if self.modifiers & bit != 0 { flags |= flag; }
        }
        Some((flags, self.key.0 as u32))
    }

    pub fn is_target(target: &str) -> bool {
        target.starts_with(PREFIX)
    }

    pub fn from_target(target: &str) -> Option<Self> {
        Self::parse(target.strip_prefix(PREFIX)?)
    }

    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = MODIFIERS.iter()
            .filter(|(flag, _, _, _)| self.modifiers & flag != 0)
            .map(|(_, name, _, _)| *name).collect();
        parts.push(&self.key_name);
        parts.join("+")
    }

    pub fn target(&self) -> String {
        format!("{PREFIX}{}", self.label())
    }

    /// Send one chord as a single ordered input batch.
    pub fn send(&self) -> bool {
        let mut press = Vec::with_capacity(MODIFIERS.len() + 1);
        let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) < 0 };
        if is_down(self.key) {
            return false;
        }
        for (flag, _, left, right) in MODIFIERS {
            let held = is_down(left) || is_down(right);
            if self.modifiers & flag != 0 {
                if !held { press.push(left); }
            } else if held {
                return false;
            }
        }
        press.push(self.key);
        let inputs: Vec<_> = press.iter().map(|&key| input(key, false))
            .chain(press.iter().rev().map(|&key| input(key, true)))
            .collect();
        let size = std::mem::size_of::<INPUT>() as i32;
        let sent = unsafe { SendInput(&inputs, size) } as usize;
        if sent == inputs.len() { return true; }

        // Release only the synthetic keys that were pressed in a partial send.
        let down = sent.min(press.len());
        let up = sent.saturating_sub(press.len());
        if down > up {
            let release: Vec<_> = press[..down - up].iter().rev()
                .map(|&key| input(key, true)).collect();
            unsafe { SendInput(&release, size); }
        }
        false
    }
}

fn parse_key(text: &str) -> Option<(VIRTUAL_KEY, String)> {
    let t = text.to_ascii_lowercase();
    if let [c] = t.as_bytes() {
        let c = c.to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            return Some((VIRTUAL_KEY(u16::from(c)), char::from(c).to_string()));
        }
    }
    if let Some(n) = t.strip_prefix('f').and_then(|s| s.parse::<u16>().ok()).filter(|n| (1..=24).contains(n)) {
        return Some((VIRTUAL_KEY(VK_F1.0 + n - 1), format!("F{n}")));
    }
    if let Some(n) = t.strip_prefix("numpad").and_then(|s| s.parse::<u16>().ok()).filter(|n| *n <= 9) {
        return Some((VIRTUAL_KEY(VK_NUMPAD0.0 + n), format!("Numpad{n}")));
    }
    let normalized = match t.as_str() {
        "escape" => "esc",
        "return" => "enter",
        "del" => "delete",
        "ins" => "insert",
        "pgup" => "pageup",
        "pgdn" | "pgdown" => "pagedown",
        "prtsc" => "printscreen",
        "-" => "minus", "=" => "plus", "," => "comma", "." => "period",
        "/" => "slash", "\\" => "backslash", ";" => "semicolon", "'" => "quote",
        "`" => "tilde", "[" => "leftbracket", "]" => "rightbracket",
        _ => &t,
    };
    NAMED_KEYS.iter().find(|(name, _)| name.eq_ignore_ascii_case(normalized))
        .map(|(name, key)| (*key, (*name).to_owned()))
}

fn input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(key.0 as u32, MAPVK_VK_TO_VSC_EX) };
    let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
    if scan & 0xff00 == 0xe000 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_round_trips_shortcuts() {
        let hotkey = Hotkey::parse("shift ＋ ctrl + f12").unwrap();
        assert_eq!(hotkey.label(), "Ctrl+Shift+F12");
        assert_eq!(Hotkey::from_target(&hotkey.target()), Some(hotkey));
        assert_eq!(Hotkey::parse("Windows+PgDn").unwrap().label(), "Win+PageDown");
        assert_eq!(Hotkey::parse("Alt+-").unwrap().label(), "Alt+Minus");
        assert_eq!(Hotkey::parse("F24").unwrap().key, VK_F24);
        for invalid in ["", "Ctrl", "Ctrl+", "A+C", "Alt+Ctrl+Alt+K", "Ctrl+F25", "Ctrl+K, Ctrl+C"] {
            assert!(Hotkey::parse(invalid).is_none(), "{invalid}");
        }
    }
}
