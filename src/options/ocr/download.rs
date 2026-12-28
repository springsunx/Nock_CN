//! Pinned PP-OCRv6 assets. No executable or model is used before hash verification.
use crate::{
    app::OcrPaths,
    background::{Cancellation, Latest},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{Foundation::HWND, Networking::WinHttp::*, Security::Cryptography::*},
};

pub(crate) const READY: u32 = 0x8000 + 60;
type Outcome<T> = Result<T, &'static str>;
const NETWORK: &str = "下载失败，请检查 GitHub 连接后重试";
const WRITE: &str = "无法写入程序目录，请检查可用空间和写入权限";
const VERIFY: &str = "文件校验失败，请重新下载";
const CANCEL: &str = "已取消下载";
const RELEASE: &str = "/GreatV/oar-ocr/releases/download/v0.7.0/";
const RUNTIME: &str =
    "/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-win-x64-1.20.1.zip";
// Byte range of lib/onnxruntime.dll in Microsoft's immutable x64 CPU ZIP.
// Only fetch the prefix containing its raw DEFLATE stream, never the PDB.
// Reject layout changes or any DLL other than the tested 1.20.1 build.
const DLL_START: usize = 109_173;
const DLL_END: usize = DLL_START + 4_284_352;

#[derive(Clone, Copy)]
struct File {
    name: &'static str,
    size: usize,
    hash: &'static str,
}

const DLL: File = File {
    name: "onnxruntime.dll",
    size: 11_569_696,
    hash: "4cb41e89b8bf30578e1dd95e9c40292d61974a4bfcd666409302c4f0c5aa8ce0",
};
const DICT: File = File {
    name: "ppocrv6_dict.txt",
    size: 74_947,
    hash: "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d",
};
const MODELS: [[File; 3]; 3] = [
    [
        File {
            name: "pp-ocrv6_tiny_det.onnx",
            size: 1_780_590,
            hash: "193bab7a04fca699a6c82e6abb5b81bdb28177f0abd4062552b04908dafb19f8",
        },
        File {
            name: "pp-ocrv6_tiny_rec.onnx",
            size: 4_462_639,
            hash: "9ef676d6ed3c88256a2d92c640c44f25b0c40947e111b14b8be8f594091563e6",
        },
        File {
            name: "ppocrv6_tiny_dict.txt",
            size: 27_156,
            hash: "c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd",
        },
    ],
    [
        File {
            name: "pp-ocrv6_small_det.onnx",
            size: 9_880_512,
            hash: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e",
        },
        File {
            name: "pp-ocrv6_small_rec.onnx",
            size: 21_159_378,
            hash: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634",
        },
        DICT,
    ],
    [
        File {
            name: "pp-ocrv6_medium_det.onnx",
            size: 62_032_837,
            hash: "eb13b44b25bb36f89528b68720af8a61d9cf381176107f465db1757b65d086e1",
        },
        File {
            name: "pp-ocrv6_medium_rec.onnx",
            size: 76_554_979,
            hash: "9c09abf0957f7968c7586464b7397b84ad2387a0497a351af40e9acc71b673ba",
        },
        DICT,
    ],
];

fn files(paths: &OcrPaths) -> [(File, PathBuf); 4] {
    let [det, rec, dict] = MODELS[paths.model as usize];
    [
        (DLL, paths.component.join("onnxruntime.dll")),
        (det, paths.models.join("det.onnx")),
        (rec, paths.models.join("rec.onnx")),
        (dict, paths.models.join("dict.txt")),
    ]
}

pub(super) fn source(model: u16, index: usize) -> String {
    if index == 0 {
        format!("https://github.com{RUNTIME}")
    } else {
        format!(
            "https://github.com{RELEASE}{}",
            MODELS[model as usize][index - 1].name
        )
    }
}

impl File {
    fn transfer(self) -> usize {
        if self.name == DLL.name {
            DLL_END
        } else {
            self.size
        }
    }
    fn present(self, path: &Path) -> bool {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.len() == self.size as u64)
    }
    fn verified(self, path: &Path) -> bool {
        self.present(path) && fs::read(path).is_ok_and(|bytes| self.valid(&bytes))
    }
    fn valid(self, bytes: &[u8]) -> bool {
        if bytes.len() != self.size {
            return false;
        }
        let mut digest = [0u8; 32];
        let status = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest) };
        status.is_ok()
            && digest
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                == self.hash
    }
}

// Size checks are cheap enough for the settings UI. Verify the actual contents
// on the OCR worker before loading anything discovered in the default folder.
pub(crate) fn verify_local(paths: &OcrPaths, cancel: &Cancellation) -> Outcome<()> {
    let local = OcrPaths::local(paths.model)?;
    for (file, path) in files(&local) {
        // Either path can be customized independently. Keep checking the
        // default runtime even when a different model directory is selected.
        let dir = if file.name == DLL.name {
            &paths.component
        } else {
            &paths.models
        };
        if path.parent() != Some(dir.as_path()) {
            continue;
        }
        if cancel.cancelled() {
            return Err(CANCEL);
        }
        if !file.verified(&path) {
            return Err("本地文件校验失败，请检查运行库和模型");
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Estimate {
    pub transfer: usize,
    pub added: usize,
    pub total: usize,
}

impl Estimate {
    pub fn installed(&self) -> bool {
        self.total > 0 && self.transfer == 0
    }
}

pub(super) fn estimate(model: u16) -> Estimate {
    let mut sizes = Estimate::default();
    if let Ok(paths) = OcrPaths::local(model) {
        for (file, path) in files(&paths) {
            sizes.total += file.size;
            if !file.present(&path) {
                sizes.transfer += file.transfer();
                sizes.added += file.size;
            }
        }
    }
    sizes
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

fn fetch(file: File, cancel: &Cancellation, progress: &AtomicUsize) -> Outcome<Vec<u8>> {
    let dll = file.name == DLL.name;
    let path = if dll {
        RUNTIME.to_owned()
    } else {
        format!("{RELEASE}{}", file.name)
    };
    let len = file.transfer();
    let mut bytes = Vec::with_capacity(len);
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Nock OCR"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10000, 15000, 15000, 30000).map_err(|_| NETWORK)?;
        let connection = Internet::new(WinHttpConnect(session.0, w!("github.com"), 443, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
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
        let range = format!("Range: bytes=0-{}\r\n", len - 1)
            .encode_utf16()
            .collect::<Vec<_>>();
        WinHttpSendRequest(request.0, dll.then_some(range.as_slice()), None, 0, 0, 0)
            .map_err(|_| NETWORK)?;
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
        if status != 200 && !(dll && status == 206) {
            return Err(NETWORK);
        }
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
                return Err(NETWORK);
            }
            bytes.extend_from_slice(&block[..read as usize]);
            progress.fetch_add(read as usize, Ordering::Relaxed);
        }
    }
    if dll {
        miniz_oxide::inflate::decompress_to_vec_with_limit(&bytes[DLL_START..], file.size)
            .map_err(|_| VERIFY)
    } else {
        Ok(bytes)
    }
}

fn install(paths: &OcrPaths, cancel: &Cancellation, progress: &AtomicUsize) -> Outcome<()> {
    fs::create_dir_all(&paths.models).map_err(|_| WRITE)?;
    for (file, path) in files(paths) {
        if cancel.cancelled() {
            return Err(CANCEL);
        }
        if path.try_exists().map_err(|_| WRITE)? {
            if file.verified(&path) {
                continue;
            }
            // A manually installed file may belong to another build. Keep it intact.
            return Err("本地文件不匹配，请移走旧文件后重试");
        }
        let tmp = path.with_extension(format!(
            "{}-{:?}.part",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut output = fs::File::create_new(&tmp).map_err(|_| WRITE)?;
        let result = (|| {
            let bytes = fetch(file, cancel, progress)?;
            if !file.valid(&bytes) {
                return Err(VERIFY);
            }
            if cancel.cancelled() {
                return Err(CANCEL);
            }
            output.write_all(&bytes).map_err(|_| WRITE)?;
            drop(output);
            if cancel.cancelled() {
                return Err(CANCEL);
            }
            fs::rename(&tmp, &path).map_err(|_| WRITE)
        })();
        if let Err(problem) = result {
            let _ = fs::remove_file(tmp);
            return Err(problem);
        }
    }
    Ok(())
}

pub(super) struct Download {
    worker: Latest<(), Outcome<()>>,
    progress: Arc<AtomicUsize>,
}

impl Download {
    pub fn start(hwnd: HWND, paths: OcrPaths) -> Outcome<Self> {
        let progress = Arc::new(AtomicUsize::new(0));
        let bytes = progress.clone();
        let mut worker = Latest::new_cancellable(hwnd, READY, move |(), cancel| {
            install(&paths, &cancel, &bytes)
        })
        .ok_or("无法启动下载")?;
        worker.submit(());
        Ok(Self { worker, progress })
    }

    pub fn received(&self) -> usize {
        self.progress.load(Ordering::Relaxed)
    }
    pub fn poll(&mut self) -> Option<Outcome<()>> {
        self.worker.poll()
    }
}
