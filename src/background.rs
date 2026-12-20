//! One worker and one replaceable pending request per consumer. Slow disk/COM
//! calls never hold the queue lock, and stale results never reach the UI.
use std::sync::{mpsc, Arc, Condvar, Mutex};
use windows::Win32::{Foundation::*, System::Com::*, UI::WindowsAndMessaging::*};

struct State<I> {
    pending: Option<(u64, I)>,
    sequence: u64,
    closed: bool,
}
pub struct Latest<I, O> {
    state: Arc<(Mutex<State<I>>, Condvar)>,
    results: mpsc::Receiver<(u64, O)>,
    outstanding: bool,
}
impl<I: Send + 'static, O: Send + 'static> Latest<I, O> {
    pub fn new(
        hwnd: HWND,
        message: u32,
        mut work: impl FnMut(I) -> O + Send + 'static,
    ) -> Option<Self> {
        let state = Arc::new((
            Mutex::new(State {
                pending: None,
                sequence: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        let (send, results) = mpsc::channel();
        let hwnd = hwnd.0 as isize;
        std::thread::Builder::new()
            .name("nock-background".into())
            .spawn(move || {
                let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
                loop {
                    let (sequence, input) = {
                        let mut state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        while state.pending.is_none() && !state.closed {
                            state = shared.1.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        if state.closed {
                            break;
                        }
                        state.pending.take().unwrap()
                    };
                    let output = work(input);
                    let current = {
                        let state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        !state.closed && state.sequence == sequence
                    };
                    if current && send.send((sequence, output)).is_ok() && hwnd != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut _)),
                                message,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                crate::icon_work::clear_thread_cache();
                if com {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .ok()?;
        Some(Self {
            state,
            results,
            outstanding: false,
        })
    }
    pub fn pending(&self) -> bool {
        self.outstanding
    }
    pub fn submit(&mut self, input: I) {
        self.outstanding = true;
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.sequence = state.sequence.wrapping_add(1);
        state.pending = Some((state.sequence, input));
        self.state.1.notify_one();
    }
    pub fn poll(&mut self) -> Option<O> {
        let sequence = self
            .state
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sequence;
        let result = self
            .results
            .try_iter()
            .filter_map(|(id, value)| (id == sequence).then_some(value))
            .last();
        if result.is_some() {
            self.outstanding = false;
        }
        result
    }
    pub fn cancel(&mut self) {
        self.outstanding = false;
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.sequence = state.sequence.wrapping_add(1);
        state.pending = None;
    }
}
impl<I, O> Drop for Latest<I, O> {
    fn drop(&mut self) {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.pending = None;
        self.state.1.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn slow_work_coalesces_to_latest_and_cancel_discards_completed_results() {
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let mut worker = Latest::new(HWND::default(), 0, move |n| {
            if n == 0 {
                entered.send(()).unwrap();
                gate.recv().unwrap();
            }
            n
        })
        .unwrap();
        worker.submit(0);
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        for n in 1..100 {
            worker.submit(n);
        }
        assert_eq!(worker.poll(), None);
        assert_eq!(
            worker.state.0.lock().unwrap().pending.as_ref().unwrap().0,
            100
        );
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(n) = worker.poll() {
                assert_eq!(n, 99);
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        worker.submit(100);
        worker.cancel();
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(worker.poll(), None);
    }
}
