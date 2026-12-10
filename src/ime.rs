use windows::Win32::Foundation::{HWND, POINT, RECT, WPARAM, LPARAM};
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyboardLayout};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateCaret, DestroyCaret, GetWindowRect, SetCaretPos, WM_IME_NOTIFY, WM_IME_STARTCOMPOSITION,
    WM_IME_SETCONTEXT, WM_INPUTLANGCHANGE,
};

use crate::gfx::Rect;

#[derive(Default)]
pub(crate) struct ImeCaret {
    position: Option<(HWND, RECT)>,
    native_caret: bool,
    candidate_mask: u32,
    origin: POINT,
}

impl ImeCaret {
    /// Client coordinates come from the same render pass as the visible caret.
    pub(crate) fn sync(&mut self, hwnd: HWND, rect: Option<Rect>, scale: f32) {
        let Some(rect) = rect.filter(|_| unsafe { GetFocus() == hwnd } && !hwnd.is_invalid()) else {
            self.clear(hwnd);
            return;
        };
        let area = client_pixels(rect, scale);
        let mut bounds = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut bounds) };
        let origin = POINT { x: bounds.left, y: bounds.top };
        let owner_changed = self.position.is_none_or(|(owner, _)| owner != hwnd);
        let height_changed = self.position.is_some_and(|(_, before)| {
            before.bottom - before.top != area.bottom - area.top
        });
        if owner_changed || height_changed {
            // Keep this caret hidden. Direct2D draws its visible counterpart.
            self.native_caret = unsafe { CreateCaret(hwnd, None, 1, area.bottom - area.top) }.is_ok();
        }
        if owner_changed {
            self.candidate_mask = 1;
        }
        if self.position != Some((hwnd, area)) || self.origin != origin {
            self.position = Some((hwnd, area));
            self.origin = origin;
            self.position_ime(hwnd);
        }
    }

    pub(crate) fn clear(&mut self, hwnd: HWND) {
        if !self.position.is_some_and(|(owner, _)| owner == hwnd) {
            return;
        }
        self.position = None;
        if unsafe { GetFocus() } == hwnd {
            unsafe {
                let context = ImmGetContext(hwnd);
                if !context.is_invalid() {
                    let _ = ImmNotifyIME(context, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
                    let _ = ImmReleaseContext(hwnd, context);
                }
            }
        }
        if std::mem::take(&mut self.native_caret) {
            unsafe { let _ = DestroyCaret(); }
        }
        self.candidate_mask = 0;
    }

    /// Reapply coordinates for a new composition, candidate list, or input method.
    /// DefWindowProc still handles composition and produces the committed WM_CHARs.
    pub(crate) fn on_message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
        if !self.position.is_some_and(|(owner, _)| owner == hwnd) {
            return;
        }
        match msg {
            WM_IME_STARTCOMPOSITION | WM_INPUTLANGCHANGE => self.position_ime(hwnd),
            WM_IME_SETCONTEXT if wp.0 != 0 => self.position_ime(hwnd),
            WM_IME_NOTIFY if wp.0 == IMN_OPENCANDIDATE as usize || wp.0 == IMN_CHANGECANDIDATE as usize => {
                self.candidate_mask |= (lp.0 as u32) & 0xf;
                self.position_ime(hwnd);
            }
            WM_IME_NOTIFY if wp.0 == IMN_CLOSECANDIDATE as usize => {
                self.candidate_mask = (self.candidate_mask & !(lp.0 as u32)) | 1;
            }
            _ => {}
        }
    }

    fn position_ime(&self, hwnd: HWND) {
        let Some((owner, area)) = self.position else { return };
        if owner != hwnd || unsafe { GetFocus() } != hwnd {
            return;
        }
        unsafe {
            if self.native_caret {
                let _ = SetCaretPos(area.left, area.top);
            }
            let context = ImmGetContext(hwnd);
            if context.is_invalid() { return; }
            let form = COMPOSITIONFORM {
                dwStyle: CFS_POINT,
                ptCurrentPos: POINT { x: area.left, y: area.top },
                rcArea: area,
            };
            let _ = ImmSetCompositionWindow(context, &form);
            // Chinese IMEs bridged through TSF use an explicit candidate origin.
            let chinese_layout = GetKeyboardLayout(0).0 as usize & 0x3ff == 0x04;
            for index in 0..4 {
                if self.candidate_mask & (1 << index) == 0 { continue; }
                let form = CANDIDATEFORM {
                    dwIndex: index,
                    dwStyle: if chinese_layout { CFS_CANDIDATEPOS } else { CFS_EXCLUDE },
                    ptCurrentPos: POINT { x: area.left, y: area.bottom },
                    rcArea: area,
                };
                let _ = ImmSetCandidateWindow(context, &form);
            }
            let _ = ImmReleaseContext(hwnd, context);
        }
    }
}

fn client_pixels(rect: Rect, scale: f32) -> RECT {
    let left = (rect.x * scale).round() as i32;
    let top = (rect.y * scale).round() as i32;
    RECT {
        left,
        top,
        right: ((rect.x + rect.w) * scale).round().max((left + 1) as f32) as i32,
        bottom: ((rect.y + rect.h) * scale).round().max((top + 1) as f32) as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetCaretPos, WINDOW_EX_STYLE, WS_POPUP,
    };

    #[test]
    #[ignore = "needs a Windows desktop and an available input context"]
    fn moves_the_native_caret_and_ime_windows_in_physical_pixels() {
        unsafe {
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!(""),
                WS_POPUP, 0, 0, 300, 200, None, None, None, None).unwrap();
            let previous = GetFocus();
            let _ = SetFocus(Some(hwnd));
            assert_eq!(GetFocus(), hwnd);

            let mut ime = ImeCaret::default();
            let context = ImmGetContext(hwnd);
            assert!(!context.is_invalid());
            for (x, y) in [(12.0, 32.0), (51.0, 60.0)] {
                ime.sync(hwnd, Some(Rect::new(x, y, 1.0, 16.0)), 1.5);
                let mut native = POINT::default();
                GetCaretPos(&mut native).unwrap();
                let expected = POINT { x: f32::round(x * 1.5) as i32, y: f32::round(y * 1.5) as i32 };
                assert_eq!(native, expected);
                let mut comp = COMPOSITIONFORM::default();
                assert!(ImmGetCompositionWindow(context, &mut comp).as_bool());
                assert_eq!(comp.ptCurrentPos, expected);
                let mut cand = CANDIDATEFORM::default();
                assert!(ImmGetCandidateWindow(context, 0, &mut cand).as_bool());
                assert_eq!(cand.ptCurrentPos.x, expected.x);
                assert_eq!(cand.ptCurrentPos.y, expected.y + 24);
            }
            ime.clear(hwnd);
            assert!(ime.position.is_none());
            let _ = ImmReleaseContext(hwnd, context);
            let _ = SetFocus((!previous.is_invalid()).then_some(previous));
            let _ = DestroyWindow(hwnd);
        }
    }
}
