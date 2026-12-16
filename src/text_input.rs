//! Shared paste behavior for the single-line Windows editors.

use std::cell::Cell;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::Rect;

pub(crate) const PASTE_CHAR: u16 = 0x16;
const PASTE_COMMAND: usize = 1;

thread_local! {
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn menu_open() -> bool {
    MENU_OPEN.with(Cell::get)
}

/// Insert `text` at the UTF-16 index `at` and return the caret after the inserted text.
pub(crate) fn insert(buf: &mut Vec<u16>, at: usize, text: &str, limit: usize, digits_only: bool) -> usize {
    let at = at.min(buf.len());
    let first_line = text.split(['\r', '\n']).next().unwrap_or_default();
    let text = if digits_only {
        let digits = first_line.trim();
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return at;
        }
        digits
    } else {
        first_line
    };
    let mut added = Vec::new();
    for ch in text.chars().filter(|ch| !ch.is_control()) {
        if buf.len() + added.len() + ch.len_utf16() > limit {
            break;
        }
        added.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
    let n = added.len();
    buf.splice(at..at, added);
    at + n
}

fn is_high_surrogate(c: u16) -> bool {
    (0xD800..=0xDBFF).contains(&c)
}

fn is_low_surrogate(c: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&c)
}

/// UTF-16 index of the previous character boundary.
pub(crate) fn prev_char(buf: &[u16], at: usize) -> usize {
    let at = at.min(buf.len());
    if at == 0 {
        return 0;
    }
    let mut i = at - 1;
    if is_low_surrogate(buf[i]) && i > 0 && is_high_surrogate(buf[i - 1]) {
        i -= 1;
    }
    i
}

/// UTF-16 index of the next character boundary.
pub(crate) fn next_char(buf: &[u16], at: usize) -> usize {
    let len = buf.len();
    let at = at.min(len);
    if at >= len {
        return len;
    }
    let mut i = at + 1;
    if is_high_surrogate(buf[at]) && i < len && is_low_surrogate(buf[i]) {
        i += 1;
    }
    i
}

fn is_space(c: u16) -> bool {
    c == 0x20 || c == 0x09
}

/// Start of the word before the caret (Ctrl+Left / Ctrl+Backspace).
pub(crate) fn prev_word(buf: &[u16], at: usize) -> usize {
    let mut i = at.min(buf.len());
    while i > 0 && is_space(buf[i - 1]) {
        i -= 1;
    }
    while i > 0 && !is_space(buf[i - 1]) {
        i -= 1;
    }
    i
}

/// End of the word after the caret (Ctrl+Right).
pub(crate) fn next_word(buf: &[u16], at: usize) -> usize {
    let len = buf.len();
    let mut i = at.min(len);
    while i < len && is_space(buf[i]) {
        i += 1;
    }
    while i < len && !is_space(buf[i]) {
        i += 1;
    }
    i
}

/// Delete one character before the caret and return the new caret position.
pub(crate) fn delete_before(buf: &mut Vec<u16>, at: usize) -> usize {
    let at = at.min(buf.len());
    let start = prev_char(buf, at);
    if start < at {
        buf.drain(start..at);
    }
    start
}

/// Delete one character after the caret (Delete key) and return the caret position.
pub(crate) fn delete_after(buf: &mut Vec<u16>, at: usize) -> usize {
    let at = at.min(buf.len());
    let end = next_char(buf, at);
    if end > at {
        buf.drain(at..end);
    }
    at
}

/// Delete the word before the caret (Ctrl+Backspace) and return the new caret position.
pub(crate) fn delete_word_before(buf: &mut Vec<u16>, at: usize) -> usize {
    let at = at.min(buf.len());
    let start = prev_word(buf, at);
    if start < at {
        buf.drain(start..at);
    }
    start
}

pub(crate) fn paste_shortcut(key: VIRTUAL_KEY) -> bool {
    unsafe {
        GetKeyState(VK_MENU.0 as i32) >= 0
            && ((key == VK_V && GetKeyState(VK_CONTROL.0 as i32) < 0)
                || (key == VK_INSERT && GetKeyState(VK_SHIFT.0 as i32) < 0))
    }
}

/// For a mouse menu, require a click inside the field. Keyboard menus open
/// below the active field because Windows sends no cursor position for them.
pub(crate) fn menu_position(hwnd: HWND, field: Rect, scale: f32, mouse: Option<POINT>) -> Option<POINT> {
    let origin = window_origin(hwnd)?;
    if let Some(point) = mouse {
        let (x, y) = ((point.x - origin.x) as f32 / scale, (point.y - origin.y) as f32 / scale);
        field.contains(x, y).then_some(point)
    } else {
        Some(POINT {
            x: origin.x + ((field.x + 8.0) * scale).round() as i32,
            y: origin.y + ((field.y + field.h) * scale).round() as i32,
        })
    }
}

fn window_origin(hwnd: HWND) -> Option<POINT> {
    let mut origin = POINT::default();
    unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin).as_bool().then_some(origin) }
}

pub(crate) fn show_paste_menu(hwnd: HWND, at: POINT) -> bool {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return false };
        let flags = if IsClipboardFormatAvailable(CF_UNICODETEXT.0.into()).is_ok() {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let added = AppendMenuW(menu, flags, PASTE_COMMAND, w!("粘贴\tCtrl+V")).is_ok();
        let selected = if added {
            MENU_OPEN.with(|open| open.set(true));
            let command = TrackPopupMenu(
                menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None,
            );
            MENU_OPEN.with(|open| open.set(false));
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            command.0 as usize == PASTE_COMMAND
        } else {
            false
        };
        let _ = DestroyMenu(menu);
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_preserves_unicode_and_keeps_the_field_single_line() {
        let mut buf: Vec<u16> = "待办 ".encode_utf16().collect();
        let end = buf.len();
        insert(&mut buf, end, "修复😀\r\n保留第二行", 9, false);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办 修复😀");
        let mut short: Vec<u16> = "a".encode_utf16().collect();
        let end = short.len();
        insert(&mut short, end, "😀", 2, false);
        assert_eq!(String::from_utf16(&short).unwrap(), "a");
        let mut password = Vec::new();
        insert(&mut password, 0, " 空格密码 ", 63, false);
        assert_eq!(String::from_utf16(&password).unwrap(), " 空格密码 ");
    }

    #[test]
    fn caret_moves_by_character_and_word_and_keeps_surrogates_together() {
        let buf: Vec<u16> = "ab 😀 cd".encode_utf16().collect();
        let len = buf.len();
        assert_eq!(len, 8);
        assert_eq!(prev_char(&buf, 0), 0);
        assert_eq!(next_char(&buf, len), len);
        assert_eq!(prev_char(&buf, 5), 3);
        assert_eq!(next_char(&buf, 3), 5);
        assert_eq!(next_word(&buf, 0), 2);
        assert_eq!(next_word(&buf, 2), 5);
        assert_eq!(prev_word(&buf, len), 6);
        assert_eq!(prev_word(&buf, 5), 3);
        assert_eq!(prev_word(&buf, 2), 0);
    }

    #[test]
    fn edits_happen_at_the_caret_and_report_the_new_position() {
        let mut buf: Vec<u16> = "待办事项".encode_utf16().collect();
        let mut at = insert(&mut buf, 2, "新的", 80, false);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办新的事项");
        assert_eq!(at, 4);
        at = delete_before(&mut buf, at);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办新事项");
        assert_eq!(at, 3);
        at = delete_after(&mut buf, at);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办新项");
        assert_eq!(at, 3);
        at = insert(&mut buf, at, "😀", 80, false);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办新😀项");
        assert_eq!(at, 5);
        let back = delete_before(&mut buf, at);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办新项");
        assert_eq!(back, 3);
        let mut spaced: Vec<u16> = "open the Terminal".encode_utf16().collect();
        let end = spaced.len();
        let at = delete_word_before(&mut spaced, end);
        assert_eq!(String::from_utf16(&spaced).unwrap(), "open the ");
        assert_eq!(at, 9);
        let mut limited: Vec<u16> = "ab".encode_utf16().collect();
        assert_eq!(insert(&mut limited, 1, "cde", 4, false), 3);
        assert_eq!(String::from_utf16(&limited).unwrap(), "acdb");
    }

    #[test]
    fn timer_paste_accepts_only_minutes() {
        let mut buf = Vec::new();
        let at = insert(&mut buf, 0, " 25 \r\n90", 3, true);
        insert(&mut buf, at, "5 分钟", 3, true);
        assert_eq!(String::from_utf16(&buf).unwrap(), "25");
    }
}
