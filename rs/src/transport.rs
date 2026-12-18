//! Bounded, cancelable pipe I/O shared by the launcher and the search service.
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::*,
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        PIPE_ACCESS_DUPLEX,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
            PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{CreateEventW, WaitForSingleObject, INFINITE},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

pub const TIMEOUT: Duration = Duration::from_secs(2);
const END: &[u8] = b"\n... rs-search-end\n";
const MAX_REPLY: usize = 8 * 1024 * 1024;

struct Budget<'a> {
    deadline: Instant,
    canceled: &'a dyn Fn() -> bool,
}

impl Budget<'_> {
    fn check(&self) -> io::Result<()> {
        if (self.canceled)() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "search canceled",
            ))
        } else if Instant::now() >= self.deadline {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "search pipe timed out",
            ))
        } else {
            Ok(())
        }
    }
}

struct Operation {
    overlapped: OVERLAPPED,
    _event: OwnedHandle,
}

impl Operation {
    fn new() -> io::Result<Self> {
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            overlapped: OVERLAPPED {
                hEvent: event,
                ..unsafe { std::mem::zeroed() }
            },
            _event: unsafe { OwnedHandle::from_raw_handle(event) },
        })
    }

    fn finish(
        &mut self,
        pipe: HANDLE,
        started: i32,
        budget: Option<&Budget<'_>>,
    ) -> io::Result<usize> {
        if started == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            return Err(io::Error::last_os_error());
        }
        loop {
            if let Err(error) = budget.map_or(Ok(()), Budget::check) {
                // OVERLAPPED and its buffer must stay alive until cancellation
                // completes, including when completion races CancelIoEx.
                unsafe {
                    CancelIoEx(pipe, &self.overlapped);
                    let mut transferred = 0;
                    GetOverlappedResult(pipe, &self.overlapped, &mut transferred, 1);
                }
                return Err(error);
            }
            // The service parks indefinitely while accepting clients. In-flight
            // requests wait on the I/O event with a short cancellation interval.
            let wait = unsafe {
                WaitForSingleObject(
                    self.overlapped.hEvent,
                    if budget.is_some() { 20 } else { INFINITE },
                )
            };
            if wait == WAIT_TIMEOUT {
                continue;
            }
            let mut transferred = 0;
            let ok = unsafe { GetOverlappedResult(pipe, &self.overlapped, &mut transferred, 1) };
            return if ok != 0 {
                Ok(transferred as usize)
            } else {
                Err(io::Error::last_os_error())
            };
        }
    }
}

fn read(pipe: HANDLE, bytes: &mut [u8], budget: &Budget<'_>) -> io::Result<usize> {
    budget.check()?;
    let mut op = Operation::new()?;
    let started = unsafe {
        ReadFile(
            pipe,
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            ptr::null_mut(),
            &mut op.overlapped,
        )
    };
    op.finish(pipe, started, Some(budget))
}

fn write_all(pipe: HANDLE, mut bytes: &[u8], budget: &Budget<'_>) -> io::Result<()> {
    while !bytes.is_empty() {
        budget.check()?;
        let mut op = Operation::new()?;
        let started = unsafe {
            WriteFile(
                pipe,
                bytes.as_ptr(),
                bytes.len() as u32,
                ptr::null_mut(),
                &mut op.overlapped,
            )
        };
        let n = op.finish(pipe, started, Some(budget))?;
        if n == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        bytes = &bytes[n..];
    }
    Ok(())
}

/// None means no service. Older services that terminate replies with EOF are
/// still supported; new services use an end marker and a client acknowledgement.
pub fn ask(name: &str, query: &str, canceled: impl Fn() -> bool) -> Option<io::Result<String>> {
    ask_with_timeout(name, query, &canceled, TIMEOUT)
}

fn ask_with_timeout(
    name: &str,
    query: &str,
    canceled: &dyn Fn() -> bool,
    timeout: Duration,
) -> Option<io::Result<String>> {
    let budget = Budget {
        deadline: Instant::now() + timeout,
        canceled,
    };
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let file = loop {
        if let Err(error) = budget.check() {
            return Some(Err(error));
        }
        match OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(name)
        {
            Ok(file) => break file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                unsafe { WaitNamedPipeW(wide.as_ptr(), 20) };
            }
            Err(error) => return Some(Err(error)),
        }
    };
    let pipe = file.as_raw_handle();
    Some((|| {
        if query.is_empty() || query.len() > 4096 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        write_all(pipe, query.as_bytes(), &budget)?;
        let mut out = Vec::new();
        let mut chunk = [0u8; 1 << 16];
        loop {
            match read(pipe, &mut chunk, &budget) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&chunk[..n]),
                Err(error) if matches!(error.raw_os_error(), Some(109 | 233)) => break,
                Err(error) => return Err(error),
            }
            if out.len() > MAX_REPLY {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if out.ends_with(END) {
                out.truncate(out.len() - END.len());
                write_all(pipe, &[6], &budget)?;
                break;
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    })())
}

// The application uses only the client half; its tests also exercise the server.
#[allow(dead_code)]
pub struct Server(OwnedHandle);

#[allow(dead_code)]
impl Server {
    pub fn new(name: &str, security: Option<&SECURITY_ATTRIBUTES>) -> io::Result<Self> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_WAIT,
                1,
                1 << 16,
                4096,
                0,
                security.map_or(ptr::null(), |sa| sa),
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(pipe) }))
    }

    pub fn accept(&self) -> io::Result<()> {
        loop {
            let pipe = self.0.as_raw_handle();
            let mut op = Operation::new()?;
            let started = unsafe { ConnectNamedPipe(pipe, &mut op.overlapped) };
            if started == 0 {
                match unsafe { GetLastError() } {
                    ERROR_PIPE_CONNECTED => return Ok(()),
                    ERROR_NO_DATA => {
                        // A client can connect and close before accept starts.
                        // Reset the instance instead of terminating the service.
                        unsafe { DisconnectNamedPipe(pipe) };
                        continue;
                    }
                    _ => {}
                }
            }
            return op.finish(pipe, started, None).map(|_| ());
        }
    }

    /// A silent client or one that stops reading cannot keep the sole pipe
    /// instance occupied indefinitely. No unbounded FlushFileBuffers call.
    pub fn respond(&self, render: impl FnOnce(&str) -> String) -> io::Result<()> {
        self.respond_with_timeout(render, TIMEOUT)
    }

    fn respond_with_timeout(
        &self,
        render: impl FnOnce(&str) -> String,
        timeout: Duration,
    ) -> io::Result<()> {
        let pipe = self.0.as_raw_handle();
        let result = (|| {
            let budget = Budget {
                deadline: Instant::now() + timeout,
                canceled: &|| false,
            };
            let mut request = [0u8; 4096];
            let n = read(pipe, &mut request, &budget)?;
            if n == 0 {
                return Ok(());
            }
            let mut reply = render(&String::from_utf8_lossy(&request[..n])).into_bytes();
            reply.extend_from_slice(END);
            let budget = Budget {
                deadline: Instant::now() + timeout,
                canceled: &|| false,
            };
            write_all(pipe, &reply, &budget)?;
            // New clients acknowledge only after reading the complete response.
            // Legacy clients read until EOF: give them a bounded drain window.
            let mut ack = [0u8; 1];
            read(pipe, &mut ack, &budget)?;
            Ok(())
        })();
        unsafe { DisconnectNamedPipe(pipe) };
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;

    fn fixture() -> (String, Server) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "\\\\.\\pipe\\nock-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let server = Server::new(&name, None).unwrap();
        (name, server)
    }

    #[test]
    fn large_unicode_reply_is_complete_before_the_server_disconnects() {
        let (name, server) = fixture();
        let expected = "C:\\资料\\测试文件.txt\n".repeat(12000);
        let reply = expected.clone();
        let worker = thread::spawn(move || {
            server.accept().unwrap();
            server
                .respond(|query| {
                    assert_eq!(query, "测试");
                    reply
                })
                .unwrap();
        });
        assert_eq!(ask(&name, "测试", || false).unwrap().unwrap(), expected);
        worker.join().unwrap();
    }

    #[test]
    fn timeout_and_query_cancellation_release_pending_client_reads() {
        for cancel in [false, true] {
            let (name, server) = fixture();
            let (ready_tx, ready_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let service = thread::spawn(move || {
                server.accept().unwrap();
                let budget = Budget {
                    deadline: Instant::now() + TIMEOUT,
                    canceled: &|| false,
                };
                read(server.0.as_raw_handle(), &mut [0u8; 16], &budget).unwrap();
                ready_tx.send(()).unwrap();
                let _ = release_rx.recv();
            });
            let canceled = Arc::new(AtomicBool::new(false));
            let flag = canceled.clone();
            let started = Instant::now();
            let client = thread::spawn(move || {
                ask_with_timeout(
                    &name,
                    "query",
                    &|| flag.load(Ordering::SeqCst),
                    if cancel {
                        TIMEOUT
                    } else {
                        Duration::from_millis(150)
                    },
                )
                .unwrap()
                .unwrap_err()
            });
            ready_rx.recv_timeout(TIMEOUT).unwrap();
            if cancel {
                canceled.store(true, Ordering::SeqCst);
            }
            let error = client.join().unwrap();
            release_tx.send(()).unwrap();
            service.join().unwrap();
            assert_eq!(
                error.kind(),
                if cancel {
                    io::ErrorKind::Interrupted
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            assert!(started.elapsed() < TIMEOUT);
        }
    }

    #[test]
    fn silent_clients_and_stalled_readers_do_not_block_the_next_query() {
        for writes_query in [false, true] {
            let (name, server) = fixture();
            let (done_tx, done_rx) = mpsc::channel();
            let service = thread::spawn(move || {
                server.accept().unwrap();
                let error = server
                    .respond_with_timeout(|_| "x".repeat(1024 * 1024), Duration::from_millis(150))
                    .unwrap_err();
                done_tx.send(error.kind()).unwrap();
                server.accept().unwrap();
                server.respond(|_| "recovered\n".into()).unwrap();
            });
            let mut client = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&name)
                .unwrap();
            if writes_query {
                client.write_all(b"query").unwrap();
            }
            assert_eq!(
                done_rx.recv_timeout(TIMEOUT).unwrap(),
                io::ErrorKind::TimedOut
            );
            drop(client);
            assert_eq!(
                ask(&name, "next", || false).unwrap().unwrap(),
                "recovered\n"
            );
            service.join().unwrap();
        }
    }

    #[test]
    fn disconnected_client_before_accept_does_not_stop_the_service() {
        let (name, server) = fixture();
        // Leave the pipe in the connected-but-closed state before accept starts.
        drop(
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&name)
                .unwrap(),
        );
        let service = thread::spawn(move || {
            server.accept().unwrap();
            server.respond(|_| "recovered\n".into()).unwrap();
        });
        let reply = ask(&name, "next", || false).unwrap();
        service.join().unwrap();
        assert_eq!(reply.unwrap(), "recovered\n");
    }

    #[test]
    fn clients_can_read_legacy_services_that_end_the_reply_with_eof() {
        let (name, server) = fixture();
        let service = thread::spawn(move || {
            server.accept().unwrap();
            let pipe = server.0.as_raw_handle();
            let budget = Budget {
                deadline: Instant::now() + TIMEOUT,
                canceled: &|| false,
            };
            read(pipe, &mut [0u8; 16], &budget).unwrap();
            write_all(pipe, b"C:\\legacy.txt\n", &budget).unwrap();
            // Reproduce the old server's EOF protocol, only in this fixture.
            unsafe {
                windows_sys::Win32::Storage::FileSystem::FlushFileBuffers(pipe);
                DisconnectNamedPipe(pipe);
            }
        });
        assert_eq!(
            ask(&name, "legacy", || false).unwrap().unwrap(),
            "C:\\legacy.txt\n"
        );
        service.join().unwrap();
    }
}
