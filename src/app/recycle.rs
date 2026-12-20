//! Shell recycle-bin calls may take seconds or longer. Never run them on the
//! window thread, and never let repeated refreshes accumulate more workers.
use super::*;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQueryRecycleBinW, SHQUERYRBINFO};

pub(super) const WM_READY: u32 = WM_APP + 47;
const CACHE_TIME: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Query,
    Empty,
}
struct Job {
    kind: Kind,
    receiver: Receiver<Option<bool>>,
}
#[derive(Default)]
pub(super) struct Worker {
    job: Option<Job>,
    last_completed: Option<Instant>,
}
impl Worker {
    fn busy(&self) -> bool {
        self.job.is_some()
    }
    fn emptying(&self) -> bool {
        self.job.as_ref().is_some_and(|job| job.kind == Kind::Empty)
    }
    fn start(&mut self, kind: Kind, hwnd: HWND) -> bool {
        if kind == Kind::Query
            && self
                .last_completed
                .is_some_and(|at| at.elapsed() < CACHE_TIME)
        {
            return false;
        }
        self.spawn(kind, hwnd, move || shell_operation(kind))
    }
    fn spawn(
        &mut self,
        kind: Kind,
        hwnd: HWND,
        work: impl FnOnce() -> Option<bool> + Send + 'static,
    ) -> bool {
        if self.busy() {
            return false;
        }
        let (tx, receiver) = mpsc::channel();
        let hwnd = hwnd.0 as isize;
        if std::thread::Builder::new()
            .name("recycle-bin".into())
            .spawn(move || {
                if tx.send(work()).is_ok() && hwnd != 0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd as *mut _)),
                            WM_READY,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            })
            .is_err()
        {
            self.last_completed = Some(Instant::now());
            return false;
        }
        self.job = Some(Job { kind, receiver });
        true
    }
    fn poll(&mut self) -> Option<Option<bool>> {
        let job = self.job.as_ref()?;
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.job = None;
        self.last_completed = Some(Instant::now());
        Some(result)
    }
}

fn shell_operation(kind: Kind) -> Option<bool> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        if kind == Kind::Empty {
            // Keep Windows confirmation/progress/sound. An unowned dialog on
            // this worker must not disable the main window during deletion.
            let _ = SHEmptyRecycleBinW(None, PCWSTR::null(), 0);
        }
        let mut info = SHQUERYRBINFO {
            cbSize: size_of::<SHQUERYRBINFO>() as u32,
            ..Default::default()
        };
        let available = SHQueryRecycleBinW(PCWSTR::null(), &mut info)
            .ok()
            .map(|_| info.i64NumItems > 0);
        CoUninitialize();
        available
    }
}

impl App {
    pub fn recycle_busy(&self) -> bool {
        self.recycle_job.busy()
    }
    pub fn recycle_emptying(&self) -> bool {
        self.recycle_job.emptying()
    }
    pub(super) fn refresh_recycle(&mut self) {
        if let Some(value) = self.recycle_job.poll() {
            self.recycle_available = value;
        }
        self.recycle_job.start(Kind::Query, self.hwnd);
    }
    pub fn on_recycle_ready(&mut self) {
        if let Some(value) = self.recycle_job.poll() {
            self.recycle_available = value;
            if self.expanded && self.page == Page::Controls {
                self.render();
            }
        }
    }
    pub(super) fn recycle(&mut self) {
        if self.modal_open || self.recycle_available != Some(true) || self.recycle_busy() {
            return;
        }
        if self.recycle_job.start(Kind::Empty, self.hwnd) {
            self.mouse_down = false;
            self.render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn finish(worker: &mut Worker) -> Option<bool> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(result) = worker.poll() {
                return result;
            }
            assert!(Instant::now() < deadline, "worker did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn recycle_requests_are_nonblocking_coalesced_and_cached() {
        let mut worker = Worker::default();
        let (release, wait) = mpsc::channel();
        assert!(worker.spawn(Kind::Query, HWND::default(), move || {
            wait.recv().unwrap();
            Some(true)
        }));
        for _ in 0..100 {
            assert_eq!(worker.poll(), None);
            assert!(!worker.start(Kind::Query, HWND::default()));
            assert!(!worker.start(Kind::Empty, HWND::default()));
        }
        release.send(()).unwrap();
        assert_eq!(finish(&mut worker), Some(true));
        assert!(!worker.busy());
        let cached_at = worker.last_completed;
        assert!(!worker.start(Kind::Query, HWND::default()));
        assert_eq!(
            worker.last_completed, cached_at,
            "refreshes must not extend the cache forever"
        );
        // Emptying bypasses the query cache; no real deletion in this test.
        assert!(worker.spawn(Kind::Empty, HWND::default(), || Some(false)));
        assert!(worker.emptying());
        assert_eq!(finish(&mut worker), Some(false));
        assert!(!worker.emptying());
    }
    #[test]
    fn recycle_failures_release_busy_state_without_a_retry_storm() {
        let mut worker = Worker::default();
        assert!(worker.spawn(Kind::Query, HWND::default(), || None));
        assert_eq!(finish(&mut worker), None);
        assert!(!worker.busy());
        assert!(!worker.start(Kind::Query, HWND::default()));
        worker.last_completed = Some(Instant::now() - CACHE_TIME);
        assert!(worker.spawn(Kind::Query, HWND::default(), || Some(true)));
        assert_eq!(finish(&mut worker), Some(true));
    }
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; simulates slow recycle calls without deleting files"]
    fn slow_recycle_jobs_preserve_tab_switching_and_disable_duplicate_clears() {
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.expanded = true;
        app.recycle_available = Some(true);
        for kind in [Kind::Query, Kind::Empty] {
            app.recycle_available = Some(true);
            let (release, wait) = mpsc::channel();
            assert!(app.recycle_job.spawn(kind, app.hwnd, move || {
                wait.recv().unwrap();
                Some(false)
            }));
            for page in [Page::Controls, Page::Apps, Page::Todo, Page::Controls] {
                app.select_page(page);
                app.render();
                assert_eq!(app.page, page);
                assert!(!app.modal_open);
                assert!(app.recycle_busy());
            }
            assert!(app
                .rect_of(Act::ControlCard(ControlCard::Recycle))
                .is_none());
            app.recycle();
            assert!(app.recycle_busy());
            release.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            while app.recycle_busy() {
                app.on_recycle_ready();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(app.recycle_available, Some(false));
        }
        app.recycle_available = Some(false);
        app.render();
        assert!(app
            .rect_of(Act::ControlCard(ControlCard::Recycle))
            .is_none());
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }
}
