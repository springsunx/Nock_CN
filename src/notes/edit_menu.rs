use super::*;
use windows::Win32::System::{DataExchange::IsClipboardFormatAvailable, Ole::CF_UNICODETEXT};

pub(super) const REDO: u32 = 1;

pub(super) unsafe fn build(w: &mut Window, h: HWND) -> Option<HMENU> {
    let menu = CreatePopupMenu().ok()?;
    if h == w.h {
        let preview = w.preview.as_ref();
        let copy = if preview.is_some_and(markdown::Preview::has_selection) {
            MF_STRING
        } else {
            MF_GRAYED
        };
        if AppendMenuW(menu, copy, WM_COPY as usize, w!("复制\tCtrl+C")).is_err()
            || AppendMenuW(menu, MF_STRING, EM_SETSEL as usize, w!("全选\tCtrl+A")).is_err()
        {
            let _ = DestroyMenu(menu);
            return None;
        }
        return Some(menu);
    }
    w.sync_edits(true);
    let id = w.book.current().id;
    let (start, end) = selection(h);
    let selected = start != end;
    let paste = IsClipboardFormatAvailable(CF_UNICODETEXT.0.into()).is_ok();
    for (command, label, enabled) in [
        (WM_UNDO, w!("撤销\tCtrl+Z"), w.history.next(id, false).is_some()),
        (REDO, w!("重做\tCtrl+Y"), w.history.next(id, true).is_some()),
        (0, PCWSTR::null(), false),
        (WM_CUT, w!("剪切\tCtrl+X"), selected),
        (WM_COPY, w!("复制\tCtrl+C"), selected),
        (WM_PASTE, w!("粘贴\tCtrl+V"), paste),
        (WM_CLEAR, w!("删除\tDel"), selected),
        (0, PCWSTR::null(), false),
        (EM_SETSEL, w!("全选\tCtrl+A"), GetWindowTextLengthW(h) > 0),
    ] {
        let flags = if command == 0 {
            MF_SEPARATOR
        } else if enabled {
            MF_STRING
        } else {
            MF_GRAYED
        };
        if AppendMenuW(menu, flags, command as usize, label).is_err() {
            let _ = DestroyMenu(menu);
            return None;
        }
    }
    Some(menu)
}

pub(super) fn execute(h: HWND, command: u32) {
    match command {
        WM_UNDO | REDO => {
            with_window(|w| w.replay(command == REDO));
        }
        EM_SETSEL => send(h, EM_SETSEL, 0, -1),
        WM_CUT | WM_COPY | WM_PASTE | WM_CLEAR => send(h, command, 0, 0),
        _ => {}
    }
}

pub(super) unsafe fn show(h: HWND, lp: LPARAM) {
    let _ = SetFocus(Some(h));
    let mut pt = POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    };
    if lp.0 == -1 {
        pt = POINT::default();
        let _ = GetCaretPos(&mut pt);
        let _ = ClientToScreen(h, &mut pt);
    }
    // Tracking pumps messages. Release the Window borrow before opening the menu.
    let Some((Some(menu), note)) = with_window(|w| (build(w, h), w.book.current().id)) else {
        return;
    };
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        None,
        h,
        None,
    );
    let _ = DestroyMenu(menu);
    if command.0 != 0
        && with_window(|w| {
            w.book.current().id == note
                && ([w.title, w.body].contains(&h) || (h == w.h && w.preview.is_some()))
        }) == Some(true)
    {
        execute(h, command.0 as u32);
    }
}
