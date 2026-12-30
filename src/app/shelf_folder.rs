//! One background reader per open shelf directory. Dropping the reader cancels the wait.
use super::*;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::*,
    System::Threading::*,
};

type Entries = std::io::Result<crate::shelf::Directory>;

pub(super) struct Folder {
    stop: Arc<OwnedHandle>,
    updates: Receiver<Entries>,
    pub(super) loading: bool,
}

impl Drop for Folder {
    fn drop(&mut self) {
        unsafe {
            SetEvent(self.stop.as_raw_handle());
        }
    }
}

impl Folder {
    pub(super) fn open(path: PathBuf, hwnd: HWND) -> Option<Self> {
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return None;
        }
        let stop = Arc::new(unsafe { OwnedHandle::from_raw_handle(event) });
        let cancel = stop.clone();
        let (tx, updates) = mpsc::sync_channel(1);
        let hwnd = hwnd.0 as isize;
        std::thread::Builder::new()
            .name("shelf-folder".into())
            .spawn(move || {
                let stop = cancel.as_raw_handle();
                // Arm before the first scan, so a change during enumeration cannot be lost.
                let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES;
                let name = HSTRING::from(path.as_os_str());
                let watch = unsafe { FindFirstChangeNotificationW(name.as_ptr(), 0, filter) };
                let mut watching = watch != INVALID_HANDLE_VALUE;
                loop {
                    let entries = crate::shelf::directory_entries(&path);
                    let failed = entries.is_err();
                    if tx.send(entries).is_err() {
                        break;
                    }
                    if hwnd != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut _)),
                                WM_SHELF_FOLDER,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    if failed {
                        break;
                    }
                    if !watching {
                        // Some network file systems do not provide change notifications.
                        if unsafe { WaitForSingleObject(stop, 3000) } != WAIT_TIMEOUT {
                            break;
                        }
                        continue;
                    }
                    let handles = [stop, watch];
                    if unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) }
                        != WAIT_OBJECT_0 + 1
                    {
                        break;
                    }
                    // Batch bursts of edits and rearm before rescanning.
                    if unsafe { WaitForSingleObject(stop, 120) } != WAIT_TIMEOUT {
                        break;
                    }
                    watching = unsafe { FindNextChangeNotification(watch) } != 0;
                }
                if watch != INVALID_HANDLE_VALUE {
                    unsafe {
                        FindCloseChangeNotification(watch);
                    }
                }
            })
            .ok()?;
        Some(Self {
            stop,
            updates,
            loading: true,
        })
    }

    fn poll(&mut self) -> Option<Entries> {
        let mut latest = self.updates.try_recv().ok()?;
        while let Ok(next) = self.updates.try_recv() {
            latest = next;
        }
        self.loading = false;
        Some(latest)
    }
}

impl App {
    // A background update can shift indices while a selection is still active.
    pub(super) fn shelf_selection_after<'a>(
        &self,
        paths: impl Iterator<Item = &'a String>,
    ) -> (Vec<usize>, Option<usize>) {
        if self.shelf_selection.is_empty() && self.shelf_anchor.is_none() {
            return (Vec::new(), None);
        }
        let old = self.shelf_entries();
        let selected: HashSet<_> = self.shelf_selection.iter().filter_map(|&i| old.get(i)).collect();
        let anchor = self.shelf_anchor.and_then(|i| old.get(i));
        let mut next = Vec::with_capacity(selected.len());
        let mut next_anchor = None;
        for (i, path) in paths.enumerate() {
            if selected.contains(path) {
                next.push(i);
            }
            if Some(path) == anchor {
                next_anchor = Some(i);
            }
        }
        (next, next_anchor)
    }

    pub fn on_shelf_folder_ready(&mut self) {
        self.kill_timer(T_SHELF_UPDATE);
        if self.modal_open
            || self.shelf_out
            || self.shelf_press.is_some()
            || self.shelf_box.is_some()
            || (self.page == Page::Shelf && self.mouse_down)
        {
            self.set_timer(T_SHELF_UPDATE, 100);
            return;
        }
        self.finish_shelf_recycle();
        let Some(folder) = self.shelf_folder_load.as_mut() else {
            return;
        };
        let initial = folder.loading;
        let Some(entries) = folder.poll() else { return };
        let failed = entries.is_err();
        let directory = entries.unwrap_or_default();
        let paths_changed = directory.paths != self.shelf_directory.paths;
        if paths_changed {
            (self.shelf_selection, self.shelf_anchor) = self.shelf_selection_after(directory.paths.iter());
        }
        let metadata_changed = directory.info != self.shelf_directory.info;
        if !initial && !paths_changed && !metadata_changed && failed == self.shelf_folder_error {
            return;
        }
        self.shelf_folder_error = failed;
        self.shelf_directory = directory;
        if matches!(self.hot, Some(Act::ShelfItem(_))) {
            self.cancel_panel_tip();
            self.hot = None;
        }
        if paths_changed || (metadata_changed && matches!(self.cfg.shelf_order, 3 | 4)) {
            self.update_shelf_matches();
        }
        if paths_changed || metadata_changed {
            self.load_shelf_icons();
        }
        if self.expanded && self.page == Page::Shelf {
            self.render();
        }
    }
}
