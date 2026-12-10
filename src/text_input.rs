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

pub(crate) fn append(buf: &mut Vec<u16>, text: &str, limit: usize, digits_only: bool) {
    let first_line = text.split(['\r', '\n']).next().unwrap_or_default();
    let text = if digits_only {
        let digits = first_line.trim();
        if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return;
        }
        digits
    } else {
        first_line
    };
    for ch in text.chars().filter(|ch| !ch.is_control()) {
        if buf.len() + ch.len_utf16() > limit {
            break;
        }
        buf.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
    }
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
        append(&mut buf, "修复😀\r\n保留第二行", 9, false);
        assert_eq!(String::from_utf16(&buf).unwrap(), "待办 修复😀");
        let mut short: Vec<u16> = "a".encode_utf16().collect();
        append(&mut short, "😀", 2, false);
        assert_eq!(String::from_utf16(&short).unwrap(), "a");
        let mut password = Vec::new();
        append(&mut password, " 空格密码 ", 63, false);
        assert_eq!(String::from_utf16(&password).unwrap(), " 空格密码 ");
    }

    #[test]
    fn timer_paste_accepts_only_minutes() {
        let mut buf = Vec::new();
        append(&mut buf, " 25 \r\n90", 3, true);
        append(&mut buf, "5 分钟", 3, true);
        assert_eq!(String::from_utf16(&buf).unwrap(), "25");
    }
}
