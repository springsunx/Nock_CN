//! In-process, on-demand OCR for region captures.
use super::{sys, App, Frame, GetClipboardSequenceNumber, WM_OCR_READY};
use crate::background::{Cancellation, Latest};
use std::{io, path::PathBuf};

#[path = "ocr/ean13.rs"]
mod ean13;
#[path = "ocr/engine.rs"]
mod engine;
#[path = "ocr/ort.rs"]
mod ort;
#[path = "ocr/qr.rs"]
mod qr;
pub(crate) const IDLE_TIMER: usize = 49;
#[derive(Debug, PartialEq)]
pub(super) enum Output {
    Text(String),
    Barcode(String),
    Qr(String),
    Retry(&'static str),
}
type Answer = Result<Output, &'static str>;
pub(super) struct Job {
    frame: Frame,
    sequence: Option<u32>,
    layout: u16,
}
pub(super) type Worker = Latest<Job, (Answer, Option<u32>)>;

pub(crate) struct OcrPaths {
    pub component: PathBuf,
    pub models: PathBuf,
    pub model: u16,
}

impl OcrPaths {
    pub fn custom(cfg: &crate::store::Config) -> bool {
        !cfg.ocr_dir.is_empty() || !cfg.ocr_models.is_empty()
    }

    pub fn local(model: u16) -> Result<Self, &'static str> {
        let component = directory().map_err(|_| "无法定位程序目录")?;
        let models = Self::model_path(&component, model);
        Ok(Self {
            component,
            models,
            model,
        })
    }

    fn model_path(root: &std::path::Path, model: u16) -> PathBuf {
        root.join("models").join(match model {
            0 => "ppocrv6-tiny",
            2 => "ppocrv6-medium",
            _ => "ppocrv6-small",
        })
    }

    pub fn from_config(cfg: &crate::store::Config) -> Result<Self, &'static str> {
        let component = if cfg.ocr_dir.is_empty() {
            directory().map_err(|_| "无法定位 OCR 组件目录")?
        } else {
            PathBuf::from(&cfg.ocr_dir)
        };
        let models = if cfg.ocr_models.is_empty() {
            Self::model_path(&component, cfg.ocr_model)
        } else {
            PathBuf::from(&cfg.ocr_models)
        };
        if !component.is_absolute() || !models.is_absolute() {
            return Err("请选择完整的 OCR 组件和模型目录");
        }
        Ok(Self {
            component,
            models,
            model: cfg.ocr_model,
        })
    }

    pub fn check(&self) -> Result<(), &'static str> {
        for (path, error) in [
            (
                self.component.join("onnxruntime.dll"),
                "运行库目录缺少 onnxruntime.dll",
            ),
            (
                self.models.join("det.onnx"),
                "模型目录缺少检测模型 det.onnx",
            ),
            (
                self.models.join("rec.onnx"),
                "模型目录缺少识别模型 rec.onnx",
            ),
            (self.models.join("dict.txt"), "模型目录缺少字典 dict.txt"),
        ] {
            if !path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
                return Err(error);
            }
        }
        Ok(())
    }
}

fn directory() -> io::Result<PathBuf> {
    #[cfg(test)]
    return Ok(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/ocr-verify/web"));
    #[cfg(not(test))]
    Ok(std::env::current_exe()?.with_file_name("ocr"))
}

fn scan_codes(frame: &Frame, token: &Cancellation) -> Option<Output> {
    let (w, h) = (frame.w as usize, frame.h as usize);
    let mut gray = Vec::with_capacity(w * h);
    for row in frame.bytes[54..].chunks_exact(4 * w) {
        if token.cancelled() {
            return None;
        }
        gray.extend(
            row.as_chunks::<4>()
                .0
                .iter()
                .map(|p| ((29 * p[0] as u16 + 150 * p[1] as u16 + 77 * p[2] as u16) >> 8) as u8),
        );
    }
    let qr = qr::scan(w, h, &gray);
    use ean13::Scan;
    match (ean13::scan(w, h, &gray, token), qr) {
        (Scan::Multiple | Scan::Number(_), Some(_)) => Some(Output::Retry("请单独框选一个码")),
        (Scan::Number(digits), None) => Some(Output::Barcode(digits)),
        (Scan::Multiple, None) => Some(Output::Retry("请单独框选一条条码")),
        (Scan::Unreadable, None) => Some(Output::Retry("条码校验失败，请重新框选")),
        (_, result) => result,
    }
}

fn worker(hwnd: windows::Win32::Foundation::HWND, paths: OcrPaths) -> Option<Worker> {
    let mut engine = None;
    Latest::new_cancellable(hwnd, WM_OCR_READY, move |job: Job, token| {
        let result = (|| {
            if job.sequence.is_some() {
                if let Some(result) = scan_codes(&job.frame, &token) {
                    return Ok(result);
                }
                if token.cancelled() {
                    return Err("已取消");
                }
            }
            let engine = match &engine {
                Some(active) => active,
                None => {
                    // Restarting Nock or expiring the idle timer also reloads
                    // native code. The saved ready flag is not a file check.
                    crate::options::verify_local_ocr(&paths, &token)?;
                    engine.insert(engine::Engine::load(&paths)?)
                }
            };
            engine.read(&job, &token).map(Output::Text)
        })();
        (result, job.sequence)
    })
}

impl App {
    pub(crate) fn release_idle_ocr(&mut self) {
        if !self.pictures.ocr.as_ref().is_some_and(Latest::pending) {
            self.kill_timer(IDLE_TIMER);
            self.pictures.ocr = None;
        }
    }

    pub(crate) fn set_ocr_ready(&mut self, ready: bool) {
        if !ready {
            self.kill_timer(IDLE_TIMER);
            self.pictures.ocr = None;
        }
        if self.cfg.ocr_ready != ready {
            self.cfg.ocr_ready = ready;
            self.cfg.shortcuts.sync_ocr(self.hwnd, ready);
            self.render();
        }
        crate::store::save_config(&self.cfg);
    }

    pub(crate) fn check_ocr(&mut self) -> &'static str {
        self.set_ocr_ready(false);
        if !self.cfg.ocr_enabled {
            return "请先开启 OCR";
        }
        let Some(frame) = Frame::new(160, 60) else {
            return "无法创建测试图像";
        };
        match self.send_ocr(frame, None) {
            Ok(()) => "正在检测 OCR 组件和模型…",
            Err(problem) => problem,
        }
    }

    fn send_ocr(&mut self, frame: Frame, seq: Option<u32>) -> Result<(), &'static str> {
        if self.pictures.ocr.is_none() {
            let paths = OcrPaths::from_config(&self.cfg)?;
            paths.check()?;
            self.pictures.ocr = worker(self.hwnd, paths);
        }
        let worker = self.pictures.ocr.as_mut().ok_or("OCR 启动失败")?;
        worker.submit(Job {
            frame,
            sequence: seq,
            layout: self.cfg.ocr_layout,
        });
        self.set_timer(IDLE_TIMER, 60_000);
        Ok(())
    }

    pub(super) fn submit_ocr(&mut self, frame: Frame) -> Option<&'static str> {
        Some(
            match self.send_ocr(frame, Some(unsafe { GetClipboardSequenceNumber() })) {
                Ok(()) => "正在识别…",
                Err(problem) => problem,
            },
        )
    }

    pub fn on_ocr_ready(&mut self) {
        let Some((result, seq)) = self.pictures.ocr.as_mut().and_then(Latest::poll) else {
            return;
        };
        self.set_timer(IDLE_TIMER, 60_000);
        let Some(seq) = seq else {
            self.set_ocr_ready(result.is_ok());
            crate::options::ocr_checked(self, result.err());
            return;
        };
        let message = match result {
            Err(problem) => {
                self.set_ocr_ready(false);
                problem
            }
            Ok(Output::Retry(message)) => message,
            Ok(Output::Text(text)) if text.trim().is_empty() => "未识别到文字、二维码或条码",
            Ok(_) if unsafe { GetClipboardSequenceNumber() } != seq => "剪贴板已更新，未覆盖",
            Ok(Output::Qr(text)) if sys::set_clipboard_text(self.hwnd, &text) => "已复制二维码内容",
            Ok(Output::Barcode(digits)) if sys::set_clipboard_text(self.hwnd, &digits) => {
                self.pill_alert(&format!("EAN-13 · {digits}"), 2);
                return;
            }
            Ok(Output::Text(text)) if sys::set_clipboard_text(self.hwnd, &text) => {
                let count = text.chars().filter(|c| !c.is_whitespace()).count();
                self.pill_alert(&format!("已复制 {count} 个字符"), 2);
                return;
            }
            Ok(_) => "剪贴板忙，内容未复制",
        };
        self.pill_alert(message, 2);
    }
}

#[cfg(test)]
fn run_code(worker: &mut Worker, frame: Frame) -> Output {
    use std::time::{Duration, Instant};
    worker.submit(Job {
        frame,
        sequence: Some(42),
        layout: 2,
    });
    let start = Instant::now();
    loop {
        if let Some((result, seq)) = worker.poll() {
            assert_eq!(seq, Some(42));
            return result.expect("code recognition must not need OCR models");
        }
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
fn quarter_turn(frame: &Frame) -> Frame {
    let mut next = Frame::new(frame.h, frame.w).unwrap();
    for y in 0..frame.h as usize {
        for x in 0..frame.w as usize {
            let p = 54 + 4 * (y * frame.w as usize + x);
            let q = 54 + 4 * ((frame.w as usize - 1 - x) * frame.h as usize + y);
            next.bytes[q..q + 4].copy_from_slice(&frame.bytes[p..p + 4]);
        }
    }
    next
}

#[test]
#[ignore = "requires the local OCR pack; draws offscreen, never writes the clipboard"]
fn ocr_reads_frame_and_reloads() {
    use windows::{core::w, Win32::Graphics::Gdi::*};
    let sample = |w, h, size| {
        let mut frame = Frame::new(w, h).unwrap();
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut pixels = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                Some(dc),
                &frame.info(),
                DIB_RGB_COLORS,
                &mut pixels,
                None,
                0,
            )
            .unwrap();
            let old = SelectObject(dc, bitmap.into());
            let font = CreateFontW(
                size,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Microsoft YaHei"),
            );
            let old_font = SelectObject(dc, font.into());
            std::ptr::write_bytes(pixels.cast::<u8>(), 255, frame.bytes.len() - 54);
            if h > w {
                for (x, column) in [(68, "文字识别"), (12, "中文测试")] {
                    for (i, ch) in column.encode_utf16().enumerate() {
                        assert!(TextOutW(dc, x, 8 + 40 * i as i32, &[ch]).as_bool());
                    }
                }
            } else {
                for (y, line) in [(8, "Nock OCR 2026"), (55, "截图识字测试")] {
                    assert!(
                        TextOutW(dc, 12, y, &line.encode_utf16().collect::<Vec<_>>()).as_bool()
                    );
                }
            }
            let _ = GdiFlush();
            std::ptr::copy_nonoverlapping(
                pixels.cast::<u8>(),
                frame.bytes[54..].as_mut_ptr(),
                frame.bytes.len() - 54,
            );
            SelectObject(dc, old_font);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
        frame
    };
    let run = |worker: &mut Worker, image| {
        worker.submit(Job {
            frame: image,
            sequence: Some(1),
            layout: 0,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some((answer, _)) = worker.poll() {
                let Output::Text(text) = answer.unwrap() else {
                    panic!("misclassified text")
                };
                return text;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    for model in [1, 0, 2, 1] {
        let paths = OcrPaths::local(model).unwrap();
        paths.check().unwrap();
        let mut w = worker(Default::default(), paths).unwrap();
        let mut frame = sample(400, 110, -28);
        for turns in 0..4 {
            let next = quarter_turn(&frame);
            assert_eq!(
                run(&mut w, frame),
                "Nock OCR 2026\r\n截图识字测试",
                "model {model}, quarter turns {turns}"
            );
            frame = next;
        }
        assert_eq!(run(&mut w, Frame::new(160, 60).unwrap()), "");
        assert_eq!(run(&mut w, sample(120, 180, -30)), "文字识别\r\n中文测试");
        if model == 1 {
            let small = run(&mut w, sample(1920, 1080, -16));
            assert_eq!(small, "Nock OCR 2026\r\n截图识字测试");
        }
    }
}
