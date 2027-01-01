//! Shared bounded WinHTTP downloads and SHA-256 for OCR and updates.
use crate::background::Cancellation;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{Networking::WinHttp::*, Security::Cryptography::*},
};

type Outcome<T> = Result<T, &'static str>;
const NETWORK: &str = "下载失败，请检查 GitHub 连接后重试";
pub const CANCEL: &str = "已取消下载";

pub fn sha256(bytes: &[u8]) -> Outcome<[u8; 32]> {
    let mut digest = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) }
        .ok()
        .map_err(|_| "无法校验文件")?;
    Ok(digest)
}

pub fn hash(bytes: &[u8]) -> Outcome<String> {
    Ok(sha256(bytes)?.iter().map(|b| format!("{b:02x}")).collect())
}

struct Internet(*mut std::ffi::c_void);
impl Internet {
    fn new(p: *mut std::ffi::c_void) -> Outcome<Self> {
        if p.is_null() {
            Err(NETWORK)
        } else {
            Ok(Self(p))
        }
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn request(
    path: &str,
    head: bool,
    prefix: Option<usize>,
) -> Outcome<(Internet, Internet, Internet)> {
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Nock_CN"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10000, 15000, 15000, 30000).map_err(|_| NETWORK)?;
        let connection = Internet::new(WinHttpConnect(session.0, w!("github.com"), 443, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            if head { w!("HEAD") } else { w!("GET") },
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_AUTOLOGON_POLICY,
            Some(&WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH.to_ne_bytes()),
        )
        .map_err(|_| NETWORK)?;
        let range = prefix.map(|len| {
            format!("Range: bytes=0-{}\r\n", len - 1)
                .encode_utf16()
                .collect::<Vec<_>>()
        });
        WinHttpSendRequest(request.0, range.as_deref(), None, 0, 0, 0).map_err(|_| NETWORK)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|_| NETWORK)?;
        let (mut status, mut size) = (0u32, 4);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|_| NETWORK)?;
        if status != 200 && !(prefix.is_some() && status == 206) {
            return Err(NETWORK);
        }
        Ok((request, connection, session))
    }
}

pub fn redirected_url(path: &str) -> Outcome<String> {
    let (_req, _connection, _session) = request(path, true, None)?;
    let mut url = [0u16; 1024];
    let mut size = std::mem::size_of_val(&url) as u32;
    unsafe {
        WinHttpQueryOption(
            _req.0,
            WINHTTP_OPTION_URL,
            Some(url.as_mut_ptr().cast()),
            &mut size,
        )
    }
    .map_err(|_| NETWORK)?;
    Ok(String::from_utf16_lossy(
        &url[..url.iter().position(|c| *c == 0).unwrap_or(url.len())],
    ))
}

pub fn get(
    path: &str,
    len: usize,
    range_only: bool,
    cancel: &Cancellation,
    progress: &AtomicUsize,
) -> Outcome<Vec<u8>> {
    let (request, _connection, _session) = request(path, false, range_only.then_some(len))?;
    let mut bytes = Vec::with_capacity(len.min(65536));
    unsafe {
        let mut block = [0u8; 64 * 1024];
        while bytes.len() < len {
            if cancel.cancelled() {
                return Err(CANCEL);
            }
            let mut read = 0;
            let limit = block.len().min(len - bytes.len());
            WinHttpReadData(
                request.0,
                block.as_mut_ptr().cast(),
                limit as u32,
                &mut read,
            )
            .map_err(|_| NETWORK)?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&block[..read as usize]);
            progress.fetch_add(read as usize, Ordering::Relaxed);
        }
    }

    Ok(bytes)
}
