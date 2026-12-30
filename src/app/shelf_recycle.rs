//! Recycle real files separately from removing shelf shortcuts.
use super::*;
use crate::forms;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;

pub(super) struct Outcome {
    moved: HashSet<String>,
    requested: usize,
}

impl App {
    pub(super) fn recycle_shelf_files(&mut self) {
        let paths = self.selected_paths();
        if self.shelf_recycling.is_some() || !forms::confirm_recycle(self.hwnd, &paths) {
            return;
        }

        let (tx, rx) = mpsc::channel();
        let hwnd = self.hwnd.0 as isize;
        let job = std::thread::Builder::new()
            .name("shelf-recycle".into())
            .spawn(move || {
                let requested = paths.len();
                let moved = unsafe {
                    if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                        let result = recycle_files(paths).unwrap_or_default();
                        CoUninitialize();
                        result
                    } else {
                        HashSet::new()
                    }
                };
                if tx.send(Outcome { moved, requested }).is_ok() {
                    unsafe {
                        let _ =
                            PostMessageW(Some(HWND(hwnd as *mut _)), WM_SHELF_FOLDER, WPARAM(0), LPARAM(0));
                    }
                }
            });
        if job.is_ok() {
            self.shelf_recycling = Some(rx);
        } else {
            forms::warn(self.hwnd, "无法启动回收站操作。");
        }
    }

    pub(super) fn finish_shelf_recycle(&mut self) {
        let Some(Outcome { moved, requested }) =
            self.shelf_recycling.as_ref().and_then(|rx| rx.try_recv().ok())
        else {
            return;
        };
        self.shelf_recycling = None;
        if !moved.is_empty() {
            self.recycle_available = Some(true);
            self.shelf_undo.retain(|(_, p, _)| !moved.contains(p));
            if self.shelf.iter().any(|p| moved.contains(p)) {
                // The user may have changed selection while the Shell was busy.
                if self.shelf_folders.is_empty() {
                    let retained = self.shelf.iter().filter(|p| !moved.contains(*p));
                    let (next, anchor) = self.shelf_selection_after(retained);
                    self.clear_shelf_selection();
                    self.shelf_selection = next;
                    self.shelf_anchor = anchor;
                }
                self.shelf.retain(|p| !moved.contains(p));
                self.shelf_pins.retain(|p| !moved.contains(p));
                self.shelf_changed();
            }
            if self.expanded && matches!(self.page, Page::Shelf | Page::Controls) {
                self.render();
            }
        }
        if moved.len() < requested {
            self.modal_open = true;
            forms::warn(self.hwnd, &format!("有 {} 个文件未能移到回收站。请检查文件是否被占用、路径是否有效，或所在磁盘是否支持回收站。", requested - moved.len()));
            self.modal_open = false;
        }
    }
}

fn recycle_files(paths: Vec<String>) -> Result<HashSet<String>> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        op.SetOperationFlags(
            FOFX_RECYCLEONDELETE
                | FOF_ALLOWUNDO
                | FOFX_ADDUNDORECORD
                | FOF_NO_CONNECTED_ELEMENTS
                | FOF_WANTNUKEWARNING
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOF_SILENT,
        )?;
        let mut queued = Vec::new();
        for path in paths {
            let file = Path::new(&path);
            if !file.is_absolute() || path.contains('\0') || !file.is_file() {
                continue;
            }
            let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(&path), None)
            else {
                continue;
            };
            let moved = Arc::new(AtomicBool::new(false));
            let guard: IFileOperationProgressSink = RecycleOnly(moved.clone()).into();
            if op.DeleteItem(&item, &guard).is_ok() {
                queued.push((path, moved));
            }
        }
        // A batch can be partially successful. Only forget individually confirmed files.
        if !queued.is_empty() {
            let _ = op.PerformOperations();
        }
        Ok(queued
            .into_iter()
            .filter_map(|(p, ok)| ok.load(Ordering::Relaxed).then_some(p))
            .collect())
    }
}

#[implement(IFileOperationProgressSink)]
struct RecycleOnly(Arc<AtomicBool>);

impl IFileOperationProgressSink_Impl for RecycleOnly_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        // The Shell may fall back to permanent deletion, e.g. on a network share.
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, result: HRESULT, _: Ref<IShellItem>) -> Result<()> {
        // Windows 11 can report DONT_PROCESS_CHILDREN even for a single recycled file.
        self.0.store(
            matches!(result, S_OK | COPYENGINE_S_DONT_PROCESS_CHILDREN),
            Ordering::Relaxed,
        );
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> {
        Ok(())
    }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<IShellItem>,
    ) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelf_recycle_blocks_permanent_deletion_and_tracks_success() {
        let moved = Arc::new(AtomicBool::new(false));
        let guard: IFileOperationProgressSink = RecycleOnly(moved.clone()).into();
        unsafe {
            assert!(guard.PreDeleteItem(0, None).is_err());
            let flags = TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32;
            guard.PreDeleteItem(flags, None).unwrap();
            guard.PostDeleteItem(flags, None, E_FAIL, None).unwrap();
            assert!(!moved.load(Ordering::Relaxed));
            guard
                .PostDeleteItem(flags, None, COPYENGINE_S_USER_IGNORED, None)
                .unwrap();
            assert!(!moved.load(Ordering::Relaxed));
            guard
                .PostDeleteItem(flags, None, COPYENGINE_S_DONT_PROCESS_CHILDREN, None)
                .unwrap();
            assert!(moved.load(Ordering::Relaxed));
            guard.PostDeleteItem(flags, None, S_OK, None).unwrap();
            assert!(moved.load(Ordering::Relaxed));
        }
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn shelf_recycle_only_forgets_confirmed_paths() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut a = App::new(HWND::default(), 1.0).unwrap();
        let path = |name| Path::new(&profile).join(name).to_string_lossy().into_owned();
        let keep = path("保留.txt");
        let moved = path("回收.txt");
        a.shelf = vec![moved.clone(), keep.clone()];
        a.shelf_selection = vec![0, 1];
        a.shelf_anchor = Some(1);
        a.shelf_pins = a.shelf.iter().cloned().collect();
        a.shelf_undo = vec![(0, moved.clone(), true)];
        let (tx, rx) = mpsc::channel();
        a.shelf_recycling = Some(rx);
        tx.send(Outcome {
            moved: HashSet::from([moved]),
            requested: 1,
        })
        .unwrap();
        a.on_shelf_folder_ready();
        assert!(a.shelf_recycling.is_none());
        assert!(a.shelf_undo.is_empty());
        assert_eq!(a.shelf_selection, [0]);
        assert_eq!(a.shelf_anchor, Some(0));
        assert_eq!(a.shelf_pins, HashSet::from([keep.clone()]));
        assert_eq!(store::load_shelf(), [keep]);
    }
}
