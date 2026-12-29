//! One worker and one replaceable pending request per consumer. Slow disk/COM
//! calls never hold the queue lock, and stale results never reach the UI.
use std::{
    any::Any,
    marker::PhantomData,
    sync::atomic::{AtomicU64, Ordering},
    sync::{mpsc, Arc, Condvar, Mutex},
};
use windows::Win32::{Foundation::*, System::Com::*, UI::WindowsAndMessaging::*};

type Value = Box<dyn Any + Send>;
type Work = Box<dyn FnMut(Value, Cancellation) -> Value + Send>;
pub struct Cancellation {
    generation: Arc<AtomicU64>,
    sequence: u64,
}
impl Cancellation {
    pub fn cancelled(&self) -> bool {
        self.generation.load(Ordering::Relaxed) != self.sequence
    }
}

struct State {
    pending: Option<(u64, Value)>,
    sequence: u64,
    closed: bool,
}
pub struct Latest<I, O> {
    core: Core,
    types: PhantomData<fn(I) -> O>,
}
struct Core {
    state: Arc<(Mutex<State>, Condvar)>,
    results: mpsc::Receiver<(u64, Value)>,
    outstanding: bool,
    generation: Arc<AtomicU64>,
}
impl<I: Send + 'static, O: Send + 'static> Latest<I, O> {
    pub fn new(
        hwnd: HWND,
        message: u32,
        mut work: impl FnMut(I) -> O + Send + 'static,
    ) -> Option<Self> {
        Self::new_cancellable(hwnd, message, move |input, _| work(input))
    }
    pub fn new_cancellable(
        hwnd: HWND,
        message: u32,
        mut work: impl FnMut(I, Cancellation) -> O + Send + 'static,
    ) -> Option<Self> {
        // Only this small adapter is specialized for each request/result pair.
        // Thread startup, queues and cancellation have one shared implementation.
        let work = Box::new(move |input: Value, cancellation: Cancellation| {
            let Ok(input) = input.downcast::<I>() else {
                unreachable!("worker input type");
            };
            Box::new(work(*input, cancellation)) as Value
        });
        Some(Self {
            core: Core::new(hwnd, message, work)?,
            types: PhantomData,
        })
    }
    pub fn pending(&self) -> bool {
        self.core.pending()
    }
    pub fn submit(&mut self, input: I) {
        self.core.submit(Box::new(input));
    }
    pub fn poll(&mut self) -> Option<O> {
        self.core.poll().map(Self::output)
    }
    /// For durability boundaries, e.g. before closing a document. Workers
    /// used with this must not wait for a reply from the UI thread.
    pub fn wait(&mut self) -> Option<O> {
        if !self.pending() {
            return None;
        }
        let latest = self
            .core
            .state
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sequence;
        self.core.outstanding = false;
        self.core
            .results
            .iter()
            .find(|(id, _)| *id == latest)
            .map(|(_, value)| Self::output(value))
    }
    fn output(value: Value) -> O {
        let Ok(value) = value.downcast::<O>() else {
            unreachable!("worker output type");
        };
        *value
    }
    pub fn cancel(&mut self) {
        self.core.cancel();
    }
}
impl Core {
    #[inline(never)]
    fn new(hwnd: HWND, message: u32, mut work: Work) -> Option<Self> {
        let state = Arc::new((
            Mutex::new(State {
                pending: None,
                sequence: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let shared = state.clone();
        let generation = Arc::new(AtomicU64::new(0));
        let token = generation.clone();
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
                    let output = work(
                        input,
                        Cancellation {
                            generation: token.clone(),
                            sequence,
                        },
                    );
                    let delivered = {
                        let state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                        !state.closed
                            && state.sequence == sequence
                            && send.send((sequence, output)).is_ok()
                    };
                    if delivered && hwnd != 0 {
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
            generation,
        })
    }
    pub fn pending(&self) -> bool {
        self.outstanding
    }
    fn submit(&mut self, input: Value) {
        // Superseded decoded images must not accumulate if pointer messages
        // temporarily outrun the UI's result-poll timer.
        for _ in self.results.try_iter() {}
        self.outstanding = true;
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.sequence = state.sequence.wrapping_add(1);
        self.generation.store(state.sequence, Ordering::Relaxed);
        state.pending = Some((state.sequence, input));
        self.state.1.notify_one();
    }
    fn poll(&mut self) -> Option<Value> {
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
        self.generation.store(state.sequence, Ordering::Relaxed);
        state.pending = None;
        drop(state);
        for _ in self.results.try_iter() {}
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        let mut state = self.state.0.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        self.generation.fetch_add(1, Ordering::Relaxed);
        state.pending = None;
        self.state.1.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn running_decode_observes_replace_cancel_and_drop_without_waiting_for_completion() {
        for action in 0..3 {
            let (entered, started) = mpsc::channel();
            let (exited, stopped) = mpsc::channel();
            let mut worker =
                Latest::new_cancellable(HWND::default(), 0, move |value: u32, token| {
                    if value == 0 {
                        entered.send(()).unwrap();
                        let deadline = Instant::now() + Duration::from_secs(3);
                        while !token.cancelled() {
                            assert!(Instant::now() < deadline);
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        exited.send(()).unwrap();
                    }
                    value
                })
                .unwrap();
            worker.submit(0);
            started.recv_timeout(Duration::from_secs(3)).unwrap();
            match action {
                0 => worker.submit(1),
                1 => worker.cancel(),
                _ => {
                    drop(worker);
                    stopped.recv_timeout(Duration::from_secs(3)).unwrap();
                    continue;
                }
            }
            stopped.recv_timeout(Duration::from_secs(3)).unwrap();
            if action == 0 {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    if let Some(value) = worker.poll() {
                        assert_eq!(value, 1);
                        break;
                    }
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                assert!(worker.poll().is_none());
            }
        }
    }
    #[test]
    fn shared_worker_preserves_distinct_types_and_stateful_handlers() {
        fn wait<I: Send + 'static, O: Send + 'static>(worker: &mut Latest<I, O>) -> O {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if let Some(output) = worker.poll() {
                    return output;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let mut sum = 0;
        let mut numbers = Latest::new(HWND::default(), 0, move |value: u32| {
            sum += value;
            sum.to_string()
        })
        .unwrap();
        let mut strings = Latest::new(HWND::default(), 0, |value: String| {
            let length = value.chars().count();
            (value, length)
        })
        .unwrap();
        numbers.submit(7);
        strings.submit("图片".into());
        assert_eq!(wait(&mut numbers), "7");
        assert_eq!(wait(&mut strings), ("图片".to_string(), 2));
        numbers.submit(5);
        assert_eq!(wait(&mut numbers), "12");
    }
    #[test]
    fn replaced_and_cancelled_owned_payloads_are_released() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Payload(usize, Arc<AtomicUsize>);
        impl Drop for Payload {
            fn drop(&mut self) {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
        }
        let dropped = Arc::new(AtomicUsize::new(0));
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let mut worker = Latest::new(HWND::default(), 0, move |input: Payload| {
            if input.0 == 0 {
                entered.send(()).unwrap();
                gate.recv().unwrap();
            }
            input
        })
        .unwrap();
        worker.submit(Payload(0, dropped.clone()));
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        worker.submit(Payload(1, dropped.clone()));
        worker.submit(Payload(2, dropped.clone()));
        worker.cancel();
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while dropped.load(Ordering::SeqCst) != 3 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.poll().is_none());
    }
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
            worker
                .core
                .state
                .0
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .0,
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
