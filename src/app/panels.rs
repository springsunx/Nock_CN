use super::*;
use windows::Win32::UI::Shell::{
    SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO,
};
impl App {
    pub(super) fn refresh_recycle(&mut self) {
        let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
        self.recycle_available =
            unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) }.ok().map(|_| info.i64NumItems > 0);
    }

    pub(super) fn recycle(&mut self) {
        if self.modal_open || self.recycle_available != Some(true) {
            return;
        }
        self.refresh_recycle();
        if self.recycle_available == Some(true) {
            self.modal_open = true;
            // No suppression flags: the Windows shell owns confirmation, progress and sound.
            unsafe {
                let _ = SHEmptyRecycleBinW(Some(self.hwnd), PCWSTR::null(), 0);
            }
            self.modal_open = false;
            self.mouse_down = false;
            self.refresh_recycle();
        }
        self.render();
    }

}
