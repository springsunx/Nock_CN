//! Search scheduling and transport, independent of card layout and input.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

pub(super) static QUERY_SEQ: AtomicU64 = AtomicU64::new(0);
pub(super) static ANSWER: Mutex<Option<(u64, Vec<String>)>> = Mutex::new(None);

struct Query {
    seq: u64,
    text: String,
    hwnd: isize,
}

#[derive(Default)]
struct Mailbox {
    pending: Mutex<Option<Query>>,
    ready: Condvar,
}

impl Mailbox {
    fn submit(&self, query: Query) {
        // At most the newest query is queued, even while a drive is stalled.
        *self.pending.lock().unwrap() = Some(query);
        self.ready.notify_one();
    }

    fn take(&self) -> Query {
        let mut pending = self.pending.lock().unwrap();
        loop {
            if let Some(query) = pending.take() {
                return query;
            }
            pending = self.ready.wait(pending).unwrap();
        }
    }
}

pub(super) fn submit(seq: u64, text: String, hwnd: isize) {
    static WORKER: OnceLock<Arc<Mailbox>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let mailbox = Arc::new(Mailbox::default());
            let worker = mailbox.clone();
            thread::spawn(move || loop {
                execute(worker.take());
            });
            mailbox
        })
        .submit(Query { seq, text, hwnd });
}

fn current(query: &Query) -> bool {
    QUERY_SEQ.load(Ordering::SeqCst) == query.seq
}

fn publish(query: &Query, results: Vec<String>) {
    if current(query) {
        *ANSWER.lock().unwrap() = Some((query.seq, results));
        unsafe {
            let _ = PostMessageW(
                Some(HWND(query.hwnd as *mut _)),
                super::WM_RESULTS,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn execute(query: Query) {
    if !current(&query) {
        return;
    }
    let quick = super::quick::answers(&query.text);
    publish(&query, quick.clone());
    let drives = pipe::drive_letters();
    let next = AtomicUsize::new(0);
    let results = Mutex::new(BTreeMap::<char, Vec<String>>::new());
    // One coordinator and at most four I/O workers. Scoped workers finish or
    // cancel before another batch starts; idle workers never poll for queries.
    thread::scope(|scope| {
        for _ in 0..drives.len().min(4) {
            scope.spawn(|| {
                while current(&query) {
                    let Some(&drive) = drives.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    let Some(Ok(reply)) =
                        crate::transport::ask(&pipe::pipe_name(drive), &query.text, || {
                            !current(&query)
                        })
                    else {
                        continue;
                    };
                    let mut results = results.lock().unwrap();
                    results.insert(
                        drive,
                        reply
                            .lines()
                            .filter(|line| !line.is_empty() && !line.starts_with("... "))
                            .map(String::from)
                            .collect(),
                    );
                    publish(
                        &query,
                        quick
                            .iter()
                            .cloned()
                            .chain(results.values().flatten().cloned())
                            .collect(),
                    );
                }
            });
        }
    });
}

pub(super) mod pipe {
    pub fn pipe_name(drive: char) -> String {
        format!("\\\\.\\pipe\\rs-search-{drive}")
    }

    pub fn drive_letters() -> Vec<char> {
        let mask = unsafe { windows::Win32::Storage::FileSystem::GetLogicalDrives() };
        (0..26u32)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| (b'A' + i as u8) as char)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_queries_coalesce_while_the_worker_is_busy() {
        let mailbox = Mailbox::default();
        for seq in 1..=1000 {
            mailbox.submit(Query {
                seq,
                text: seq.to_string(),
                hwnd: 0,
            });
        }
        let newest = mailbox.take();
        assert_eq!(newest.seq, 1000);
        assert_eq!(newest.text, "1000");
        assert!(mailbox.pending.lock().unwrap().is_none());
    }
}
