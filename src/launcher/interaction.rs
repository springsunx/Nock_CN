//! Result activation is independent of hover and viewport scrolling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Activation {
    Open,
    Reveal,
    Admin,
}

impl Activation {
    pub fn keyboard(run: bool, ctrl: bool, shift: bool) -> Self {
        if ctrl && shift {
            Self::Admin
        } else if ctrl && !run {
            Self::Reveal
        } else {
            Self::Open
        }
    }
    pub fn pointer(ctrl: bool, shift: bool) -> Self {
        if ctrl && shift {
            Self::Admin
        } else {
            Self::Open
        }
    }
}

/// Windows supplies double-click timing/distance via WM_LBUTTONDBLCLK. We also
/// require two completed clicks on the same item, with no intervening refresh,
/// drag, navigation or scroll. A row number alone is unsafe for async results.
#[derive(Default)]
pub(super) struct RowClicks {
    last: Option<String>,
    pressed: Option<(String, bool)>,
}
impl RowClicks {
    pub fn press(&mut self, target: &str, double: bool) {
        let activate = double && self.last.as_deref() == Some(target);
        self.last = None;
        self.pressed = Some((target.to_owned(), activate));
    }
    pub fn release(&mut self, target: &str) -> bool {
        let pressed = self.pressed.take();
        self.last = None;
        match pressed {
            Some((item, activate)) if item == target => {
                if !activate {
                    self.last = Some(item);
                }
                activate
            }
            _ => false,
        }
    }
    pub fn cancel(&mut self) {
        self.last = None;
        self.pressed = None;
    }
    pub fn capture_lost(&mut self) {
        // Releasing capture after a completed first click is normal. Losing it
        // while pressed cancels the whole pair.
        if self.pressed.is_some() {
            self.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_completed_double_click_on_the_same_item_activates_once() {
        let mut clicks = RowClicks::default();
        clicks.press("a.exe", false);
        assert!(!clicks.release("a.exe"));
        clicks.capture_lost();
        clicks.press("a.exe", true);
        assert!(clicks.release("a.exe"));
        assert!(!clicks.release("a.exe"));
        clicks.press("a.exe", false);
        assert!(!clicks.release("a.exe"));
        clicks.press("b.exe", true);
        assert!(!clicks.release("b.exe"));
    }
    #[test]
    fn refresh_drag_or_scroll_invalidates_the_click_pair() {
        let mut clicks = RowClicks::default();
        clicks.press("a.exe", false);
        assert!(!clicks.release("a.exe"));
        clicks.cancel();
        clicks.press("a.exe", true);
        assert!(!clicks.release("a.exe"));
        clicks.press("a.exe", true);
        clicks.capture_lost();
        assert!(!clicks.release("a.exe"));
        clicks.press("a.exe", false);
        assert!(!clicks.release("replacement.exe"));
        clicks.press("replacement.exe", true);
        assert!(!clicks.release("replacement.exe"));
    }
    #[test]
    fn modifiers_keep_reveal_separate_from_administrator_activation() {
        assert_eq!(Activation::keyboard(false, true, false), Activation::Reveal);
        assert_eq!(Activation::keyboard(true, true, false), Activation::Open);
        for run in [false, true] {
            assert_eq!(Activation::keyboard(run, true, true), Activation::Admin);
            assert_eq!(Activation::keyboard(run, false, true), Activation::Open);
        }
        assert_eq!(Activation::pointer(true, true), Activation::Admin);
        assert_eq!(Activation::pointer(true, false), Activation::Open);
    }
}
