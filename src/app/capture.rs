//! A frozen monitor for window/rectangle selection and clipboard image handling.
use super::*;
use std::{collections::HashMap, fs, mem::size_of};
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, STATFLAG_NONAME,
    STATSTG, STREAM_SEEK_SET,
};
use windows::Win32::System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*};
use windows::Win32::UI::Shell::SHCreateMemStream;

#[path = "rich_clipboard.rs"]
mod rich;
#[path = "capture_picker.rs"]
mod picker;
#[path = "ocr.rs"]
pub(crate) mod ocr;
use picker::Picker;
pub(super) const WM_RICH_READY: u32 = WM_APP + 52;
pub(super) const WM_PASTE_READY: u32 = WM_APP + 53;

pub(super) const T_CAPTURE: usize = 33;
pub(super) const LIMIT: usize = 128 * 1024 * 1024;
pub(super) const T_CLIP_RETRY: usize = 34;
pub(super) const T_DRAG_CLEANUP: usize = 35;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const ILLUSTRATOR_GRACE_MS: u32 = 1000;
const CF_DIBV5: u32 = 17;
const CF_BITMAP: u32 = 2;
pub(super) const PREFIX: &str = "\0截图:";
const DIR: &str = "pinned-images";
pub struct Frame {
    w: i32,
    h: i32,
    // BMP file header + BITMAPINFOHEADER + top-down opaque BGRX scan lines.
    bytes: Vec<u8>,
    // The BMP view is opaque. Retain a transparent PNG for lossless export and preview.
    alpha_png: Option<Vec<u8>>,
    // Large copied PNGs retain their original pixels in alpha_png, while the
    // thumbnail uses a bounded working surface; preview/export decode the original.
    original_size: Option<(u32, u32)>,
}
impl Frame {
    pub(super) fn dimensions(&self) -> (u32, u32) {
        self.original_size.unwrap_or((self.w as u32, self.h as u32))
    }
    fn new(w: i32, h: i32) -> Option<Self> {
        if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) {
            return None;
        }
        let len = 54 + (w as usize) * (h as usize) * 4;
        if len > LIMIT {
            return None;
        }
        let mut b = Vec::new();
        b.try_reserve_exact(len).ok()?;
        b.resize(len, 0);
        b[..2].copy_from_slice(b"BM");
        for (off, n) in [
            (2, len as i32),
            (10, 54),
            (14, 40),
            (18, w),
            (22, -h),
            (26, 1 | (32 << 16)),
            (34, len as i32 - 54),
        ] {
            b[off..off + 4].copy_from_slice(&n.to_le_bytes());
        }
        Some(Self {
            w,
            h,
            bytes: b,
            alpha_png: None,
            original_size: None,
        })
    }
    fn info(&self) -> BITMAPINFO {
        BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40,
                biWidth: self.w,
                biHeight: -self.h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        }
    }
    fn crop(&self, r: RECT) -> Option<Self> {
        if r.left < 0 || r.top < 0 || r.right > self.w || r.bottom > self.h {
            return None;
        }
        let mut result = Self::new(r.right - r.left, r.bottom - r.top)?;
        let width = result.w as usize * 4;
        for (i, out) in result.bytes[54..].chunks_exact_mut(width).enumerate() {
            let at = 54 + ((r.top as usize + i) * self.w as usize + r.left as usize) * 4;
            out.copy_from_slice(&self.bytes[at..at + width]);
        }
        Some(result)
    }
    fn bitmap(dc: HDC, bmp: HBITMAP) -> Option<Self> {
        unsafe {
            let mut b = BITMAP::default();
            if GetObjectW(
                bmp.into(),
                size_of::<BITMAP>() as i32,
                Some((&mut b as *mut BITMAP).cast()),
            ) == 0
            {
                return None;
            }
            let mut frame = Self::new(b.bmWidth, b.bmHeight)?;
            let mut info = frame.info();
            let n = GetDIBits(
                dc,
                bmp,
                0,
                b.bmHeight as u32,
                Some(frame.bytes[54..].as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            (n == b.bmHeight).then_some(frame)
        }
    }
    fn desktop(r: RECT) -> Option<Self> {
        unsafe {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 || (w as i64 * h as i64) > (LIMIT as i64 - 54) / 4 {
                return None;
            }
            let _ = DwmFlush();
            let dc = GetDC(None);
            if dc.is_invalid() {
                return None;
            }
            let mem = CreateCompatibleDC(Some(dc));
            let bmp = CreateCompatibleBitmap(dc, w, h);
            let frame = if !bmp.is_invalid() && !mem.is_invalid() {
                let prev = SelectObject(mem, bmp.into());
                let copy = BitBlt(mem, 0, 0, w, h, Some(dc), r.left, r.top, SRCCOPY | CAPTUREBLT);
                #[cfg(test)]
                if let Err(err) = &copy { eprintln!("BitBlt {r:?} failed: {err}"); }
                SelectObject(mem, prev);
                if copy.is_ok() {
                    Self::bitmap(dc, bmp)
                } else {
                    None
                }
            } else {
                None
            };
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, dc);
            frame
        }
    }
    // GetDIBits supplies BGRX, not BGRA. Ignore the padding channel even
    // when a driver fills it with zero. Each 24-bit row ends on a DWORD.
    fn bgr(&self) -> Vec<u8> {
        let width = self.w as usize;
        let stride = (width * 3 + 3) & !3;
        let mut bgr = vec![0; 40 + stride * self.h as usize];
        bgr[..40].copy_from_slice(&self.bytes[14..54]);
        bgr[8..12].copy_from_slice(&self.h.to_le_bytes());
        bgr[14..16].copy_from_slice(&24u16.to_le_bytes());
        bgr[20..24].copy_from_slice(&(stride as u32 * self.h as u32).to_le_bytes());
        for (row, src) in bgr[40..]
            .chunks_exact_mut(stride)
            .zip(self.bytes[54..].chunks_exact(width * 4))
        {
            for (dst, pixel) in row.chunks_exact_mut(3).zip(src.chunks_exact(4)) {
                dst.copy_from_slice(&pixel[..3]);
            }
        }
        bgr
    }
    fn size(&self) -> usize {
        self.bytes.len() + self.alpha_png.as_ref().map_or(0, Vec::len)
    }
    pub(super) fn preview_bytes(&self) -> &[u8] {
        if self.original_size.is_some() { &self.bytes } else { self.alpha_png.as_deref().unwrap_or(&self.bytes) }
    }
    pub(super) fn original_bytes(&self) -> &[u8] {
        self.alpha_png.as_deref().unwrap_or(&self.bytes)
    }
    fn png(&self, wic: &IWICImagingFactory) -> Option<Vec<u8>> {
        self.alpha_png
            .clone()
            .or_else(|| encode_png(wic, self.w as u32, self.h as u32, &self.bgr()[40..], false))
    }
    fn from_png(wic: &IWICImagingFactory, bytes: &[u8], budget: usize) -> Option<Self> {
        Self::from_encoded(wic, bytes, budget, true)
    }
    fn from_encoded(wic: &IWICImagingFactory, bytes: &[u8], budget: usize, png_only: bool) -> Option<Self> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes))?;
            let decoder = wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let format = decoder.GetContainerFormat().ok()?;
            if (png_only && format != GUID_ContainerFormatPng)
                || ![GUID_ContainerFormatPng, GUID_ContainerFormatJpeg, GUID_ContainerFormatGif, GUID_ContainerFormatBmp].contains(&format) {
                return None;
            }
            let source = decoder.GetFrame(0).ok()?;
            let (mut w, mut h) = (0, 0);
            source.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 || w > 32768 || h > 32768 || u64::from(w) * u64::from(h) > 64_000_000 {
                return None;
            }
            let original = (w, h);
            let scaled = u64::from(w) * u64::from(h) > 8 * 1024 * 1024;
            let original_png = if scaled {
                Some(if format == GUID_ContainerFormatPng { bytes.to_vec() }
                    else { encode_source_png(wic, &source.cast().ok()?)? })
            } else { None };
            let source: IWICBitmapSource = if scaled {
                // Keep full-quality PNG data for export without allocating an
                // unbounded decoded image on the window thread or in history.
                let pixels = budget.checked_sub(bytes.len() + 54)?.min(32 * 1024 * 1024) / 4;
                if pixels == 0 { return None; }
                let ratio = (pixels as f64 / (w as f64 * h as f64)).sqrt().min(1.);
                w = (w as f64 * ratio).floor().max(1.) as u32;
                h = (h as f64 * ratio).floor().max(1.) as u32;
                let scaler = wic.CreateBitmapScaler().ok()?;
                scaler.Initialize(&source, w, h, WICBitmapInterpolationModeFant).ok()?;
                scaler.cast().ok()?
            } else { source.cast().ok()? };
            if 54 + 4 * w as usize * h as usize > budget { return None; }
            let mut frame = Frame::new(w as i32, h as i32)?;
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
            conv.CopyPixels(std::ptr::null(), w * 4, &mut frame.bytes[54..]).ok()?;
            if let Some(png) = original_png {
                if frame.bytes.len() + png.len() > budget { return None; }
                frame.alpha_png = Some(png);
                frame.original_size = Some(original);
            } else if frame.bytes[54..].chunks_exact(4).any(|p| p[3] != 255) {
                let transparent = encode_png(wic, w, h, &frame.bytes[54..], true)?;
                if frame.bytes.len() + transparent.len() > budget {
                    return None;
                }
                frame.alpha_png = Some(transparent);
            }
            Some(frame)
        }
    }

    // Common 24-bit BGR and 32-bit BGRX DIBs, including Qt's bottom-up
    // screenshots. Other palettes, masks and compression go through Windows.
    fn from_dib(data: &[u8]) -> Option<Self> {
        let word = |i| Some(u16::from_le_bytes(data.get(i..i + 2)?.try_into().ok()?));
        let int = |i| Some(i32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?));
        let header = int(0)?;
        let (w, height) = (int(4)?, int(8)?);
        let h = height.checked_abs()?;
        if !matches!(header, 40 | 52 | 56 | 108 | 124)
            || word(12)? != 1
            || int(32)? != 0
            || !(1..=32768).contains(&w)
            || !(1..=32768).contains(&h)
            || (header == 124 && int(116)? != 0)
        {
            return None;
        }
        let mut offset = header as usize;
        let channels = match (word(14)?, int(16)?) {
            (24, 0) => 3,
            (32, 0) => 4,
            (32, 3) if (int(40)?, int(44)?, int(48)?) == (0xff0000, 0xff00, 0xff) => {
                offset = offset.max(52);
                4
            }
            _ => return None,
        };
        let stride = (w as usize * channels + 3) & !3;
        let len = stride.checked_mul(h as usize)?;
        let rows = data.get(offset..offset.checked_add(len)?)?;
        let mut frame = Self::new(w, h)?;
        for (y, src) in rows.chunks_exact(stride).enumerate() {
            let row = if height > 0 { h as usize - 1 - y } else { y };
            let start = 54 + row * w as usize * 4;
            let dst = &mut frame.bytes[start..start + w as usize * 4];
            if channels == 4 {
                dst.copy_from_slice(src);
            } else {
                for (pixel, bgr) in dst.chunks_exact_mut(4).zip(src.chunks_exact(3)) {
                    pixel[..3].copy_from_slice(bgr);
                }
            }
        }
        Some(frame)
    }

    // Validate the notification again after acquiring the clipboard. Delayed
    // rendering can advance the sequence number while GetClipboardData runs.
    fn read_format<T>(owner: HWND, seq: u32, id: u32, read: impl FnOnce(HANDLE) -> Option<T>) -> Option<(T, u32)> {
        unsafe {
            if id == 0 || IsClipboardFormatAvailable(id).is_err() {
                return None;
            }
            OpenClipboard(Some(owner)).ok()?;
            let result = if GetClipboardSequenceNumber() == seq && !sys::clipboard_excluded() {
                GetClipboardData(id)
                    .ok()
                    .and_then(read)
                    .map(|item| (item, GetClipboardSequenceNumber()))
            } else {
                None
            };
            let _ = CloseClipboard();
            result
        }
    }

    fn clipboard_image(owner: HWND, wic: &IWICImagingFactory, mut seq: u32) -> Option<(Self, u32)> {
        // Copy only the current candidate. Decoding takes place after CloseClipboard.
        let copy = |h: HANDLE| unsafe {
            let mem = HGLOBAL(h.0);
            let len = GlobalSize(mem);
            if !(8..=LIMIT).contains(&len) {
                return None;
            }
            let ptr = GlobalLock(mem);
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
            let _ = GlobalUnlock(mem);
            Some(bytes)
        };
        let result = Self::decode_formats(wic, seq, |s, id| {
            let read = Self::read_format(owner, s, id, copy)?;
            seq = read.1;
            Some(read)
        });
        result.or_else(|| {
            Self::read_format(owner, seq, CF_BITMAP, |h| unsafe {
                let dc = GetDC(None);
                let f = Self::bitmap(dc, HBITMAP(h.0));
                ReleaseDC(None, dc);
                f
            })
        })
    }

    fn decode_formats(
        wic: &IWICImagingFactory,
        mut seq: u32,
        mut read: impl FnMut(u32, u32) -> Option<(Vec<u8>, u32)>,
    ) -> Option<(Self, u32)> {
        let formats = unsafe {
            [
                RegisterClipboardFormatW(w!("PNG")),
                RegisterClipboardFormatW(w!("image/png")),
                CF_DIB,
                CF_DIBV5,
            ]
        };
        for id in formats {
            let Some((data, rendered)) = read(seq, id) else {
                continue;
            };
            seq = rendered;
            let frame = if matches!(id, CF_DIB | CF_DIBV5) {
                Self::from_dib(&data)
            } else if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                Self::from_png(wic, &data, LIMIT)
            } else {
                None
            };
            if let Some(frame) = frame {
                return Some((frame, seq));
            }
        }
        None
    }
}

// Input is top-down BGR. Windows Imaging Component writes a real RGB PNG
// in memory, without starting a helper or creating a temporary screenshot.
fn encode_png(wic: &IWICImagingFactory, w: u32, h: u32, pixels: &[u8], alpha: bool) -> Option<Vec<u8>> {
    encode_png_with(wic, w, h, alpha, PngInput::Pixels(pixels))
}
pub(super) fn encode_source_png(wic: &IWICImagingFactory, source: &IWICBitmapSource) -> Option<Vec<u8>> {
    unsafe {
        let (mut w, mut h) = (0, 0);
        source.GetSize(&mut w, &mut h).ok()?;
        let converter = wic.CreateFormatConverter().ok()?;
        converter.Initialize(source, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0., WICBitmapPaletteTypeCustom).ok()?;
        encode_png_with(wic, w, h, true, PngInput::Source(&converter))
    }
}
enum PngInput<'a> { Pixels(&'a [u8]), Source(&'a IWICFormatConverter) }
#[inline(never)]
fn encode_png_with(wic: &IWICImagingFactory, w: u32, h: u32, alpha: bool, input: PngInput<'_>) -> Option<Vec<u8>> {
    unsafe {
        let stream = SHCreateMemStream(None)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut output = None;
        encoder.CreateNewFrame(&mut output, std::ptr::null_mut()).ok()?;
        let output = output?;
        output.Initialize(None).ok()?;
        output.SetSize(w, h).ok()?;
        let desired = if alpha {
            GUID_WICPixelFormat32bppBGRA
        } else {
            GUID_WICPixelFormat24bppBGR
        };
        let mut format = desired;
        output.SetPixelFormat(&mut format).ok()?;
        if format != desired {
            return None;
        }
        match input {
            PngInput::Pixels(pixels) => output.WritePixels(h, if alpha { w * 4 } else { (w * 3 + 3) & !3 }, pixels).ok()?,
            PngInput::Source(source) => output.WriteSource(source, std::ptr::null()).ok()?,
        }
        output.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        if stat.cbSize == 0 || stat.cbSize > LIMIT as u64 {
            return None;
        }
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut png = vec![0; stat.cbSize as usize];
        let mut read = 0;
        stream
            .Read(png.as_mut_ptr().cast(), png.len() as u32, Some(&mut read))
            .ok()
            .ok()?;
        (read as usize == png.len()).then_some(png)
    }
}

pub(super) struct ClipboardImage {
    pub(super) dib: Vec<u8>,
    pub(super) png: Option<Vec<u8>>,
}

impl ClipboardImage {
    fn prepare(frame: &Frame, wic: Option<&IWICImagingFactory>) -> Self {
        if frame.original_size.is_some() {
            return wic.and_then(|wic| Self::from_original_png(wic, frame.alpha_png.clone()?))
                .unwrap_or_else(|| Self { dib: Vec::new(), png: frame.alpha_png.clone() });
        }
        let mut dib = frame.bgr();
        let png = frame
            .alpha_png
            .clone()
            .or_else(|| wic.and_then(|wic| encode_png(wic, frame.w as u32, frame.h as u32, &dib[40..], false)));
        // Positive-height, bottom-up DIB for readers that reject top-down bitmaps.
        let stride = (frame.w as usize * 3 + 3) & !3;
        let (top, bottom) = dib[40..].split_at_mut(stride * (frame.h as usize / 2));
        for (a, b) in top.chunks_exact_mut(stride).zip(bottom.rchunks_exact_mut(stride)) {
            a.swap_with_slice(b);
        }
        Self { dib, png }
    }

    pub(super) fn from_original_png(wic: &IWICImagingFactory, png: Vec<u8>) -> Option<Self> {
        unsafe {
            let stream = SHCreateMemStream(Some(&png))?;
            let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
            let source = decoder.GetFrame(0).ok()?;
            let (mut w, mut h) = (0u32, 0u32);
            source.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 || w > 32768 || h > 32768 || u64::from(w) * u64::from(h) > 64_000_000 { return None; }
            let stride = (w as usize * 3 + 3) & !3;
            let len = 40 + stride * h as usize;
            let mut dib = Vec::new();
            dib.try_reserve_exact(len).ok()?;
            dib.resize(len, 0);
            for (at, value) in [(0, 40u32), (4, w), (8, h), (12, 1 | (24 << 16)), (20, len as u32 - 40)] {
                dib[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            let converter = wic.CreateFormatConverter().ok()?;
            converter.Initialize(&source, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0., WICBitmapPaletteTypeCustom).ok()?;
            converter.CopyPixels(std::ptr::null(), stride as u32, &mut dib[40..]).ok()?;
            // CF_DIB remains bottom-up for compatibility, at the original size.
            let (top, bottom) = dib[40..].split_at_mut(stride * (h as usize / 2));
            for (a, b) in top.chunks_exact_mut(stride).zip(bottom.rchunks_exact_mut(stride)) { a.swap_with_slice(b); }
            Some(Self { dib, png: Some(png) })
        }
    }

    fn on_capture_thread(frame: &Frame) -> Self {
        unsafe {
            if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
                return Self::prepare(frame, None);
            }
            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            let image = Self::prepare(frame, wic.as_ref());
            drop(wic);
            CoUninitialize();
            image
        }
    }

    fn blocks(&self) -> Vec<ClipBlock> {
        let mut blocks = Vec::with_capacity(3);
        if let Some(png) = &self.png {
            for name in [w!("PNG"), w!("image/png")] {
                let format = unsafe { RegisterClipboardFormatW(name) };
                if let Some(block) = ClipBlock::new(format, png) {
                    blocks.push(block)
                }
            }
        }
        if let Some(block) = ClipBlock::new(CF_DIB, &self.dib) {
            blocks.push(block)
        }
        blocks
    }

    pub(super) fn put(&self, owner: HWND) -> Option<u32> {
        // Allocate before opening or clearing the clipboard. One successful
        // format is sufficient; never skip the fallback after publishing PNG.
        put_blocks(self.blocks(),owner,None)
    }
}
pub(super) struct ClipboardBlocks(pub Vec<ClipBlock>);
impl ClipboardBlocks {pub(super) fn put(self,owner:HWND,sequence:u32)->Option<u32>{put_blocks(self.0,owner,Some(sequence))}}
fn put_blocks(mut blocks:Vec<ClipBlock>,owner:HWND,expected:Option<u32>)->Option<u32> {
        unsafe {
            if blocks.is_empty() || OpenClipboard(Some(owner)).is_err() {
                return None;
            }
            if expected.is_some_and(|sequence|sequence!=GetClipboardSequenceNumber()) {
                let _=CloseClipboard();return None;
            }
            let mut wrote = false;
            if EmptyClipboard().is_ok() {
                for block in &mut blocks {
                    if SetClipboardData(block.format, Some(HANDLE(block.mem.0))).is_ok() {
                        block.mem = HGLOBAL::default();
                        wrote = true;
                    }
                }
            }
            let _ = CloseClipboard();
            wrote.then(|| GetClipboardSequenceNumber())
        }
}

// Each successful SetClipboardData transfers a distinct movable block to Windows.
pub(super) struct ClipBlock {
    pub(super) format: u32,
    pub(super) mem: HGLOBAL,
}
// A block exclusively owns movable byte storage, never a COM/GDI object.
// Producers unlock it before passing ownership to the UI thread.
unsafe impl Send for ClipBlock {}
impl ClipBlock {
    pub(super) fn new(format: u32, bytes: &[u8]) -> Option<Self> {
        if format == 0 || bytes.is_empty() {
            return None;
        }
        unsafe {
            let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()).ok()?;
            let block = Self { format, mem };
            let ptr = GlobalLock(mem);
            if ptr.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            let _ = GlobalUnlock(mem);
            Some(block)
        }
    }
}
impl Drop for ClipBlock {
    fn drop(&mut self) {
        if !self.mem.is_invalid() {
            unsafe {
                let _ = GlobalFree(Some(self.mem));
            }
        }
    }
}

fn bounded(mut r: RECT, b: RECT) -> Option<RECT> {
    r.left = r.left.max(b.left);
    r.right = r.right.min(b.right);
    r.top = r.top.max(b.top);
    r.bottom = r.bottom.min(b.bottom);
    (r.right > r.left && r.bottom > r.top).then_some(r)
}
fn selection(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        right: a.x.max(b.x),
        top: a.y.min(b.y),
        bottom: a.y.max(b.y),
    }
}
unsafe extern "system" fn windows_above(h: HWND, lp: LPARAM) -> BOOL {
    let mut class = [0u16; 32];
    let n = GetClassNameW(h, &mut class).max(0) as usize;
    if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && h != GetShellWindow()
        && GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TRANSPARENT.0 as isize == 0
        && !matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW") {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), 4);
        let mut r = RECT::default();
        if cloaked == 0
            && (DwmGetWindowAttribute(
                h,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut r as *mut RECT).cast(),
                size_of::<RECT>() as _,
            )
            .is_ok()
                || GetWindowRect(h, &mut r).is_ok())
            && r.right - r.left > 2
            && r.bottom - r.top > 2
        {
            (*(lp.0 as *mut Vec<RECT>)).push(r)
        }
    }
    BOOL(1)
}
fn window_on_screen(window: RECT, screen: RECT) -> Option<RECT> {
    let r = bounded(window, screen)?;
    Some(RECT {
        left: r.left - screen.left,
        top: r.top - screen.top,
        right: r.right - screen.left,
        bottom: r.bottom - screen.top,
    })
}
fn screen_picker(monitor: &sys::Monitor, mode: CaptureMode) -> Option<Picker> {
    let bounds = monitor.rect;
    let frame = Frame::desktop(bounds)?;
    let mut windows = Vec::<RECT>::new();
    if mode == CaptureMode::Region {
        unsafe { let _ = EnumWindows(Some(windows_above), LPARAM(&mut windows as *mut _ as isize)); }
    }
    let windows = windows.into_iter().filter_map(|r| window_on_screen(r, bounds)).collect();
    Some(Picker::new(frame, windows, monitor.scale))
}
fn capture(keys: Option<picker::PickerKeys>, monitor: sys::Monitor, edit: &mut picker::EditOptions) -> std::result::Result<Option<Frame>, ()> {
    let Some(keys) = keys else {
        return Frame::desktop(monitor.rect).map(Some).ok_or(());
    };
    let picker = screen_picker(&monitor, keys.mode).ok_or(())?;
    Ok(unsafe { picker.pick(monitor.rect, keys, edit) })
}

pub struct Picture {
    pub thumb: Option<ID2D1Bitmap>,
    pub label: String,
    pub(super) frame: Frame,
}
impl Picture {
    fn new(gfx: &Gfx, frame: Frame, kind: &str) -> Self {
        let thumb = gfx.thumbnail(frame.preview_bytes(), 112).ok();
        Self {
            thumb,
            label: { let (w,h) = frame.dimensions(); format!("{kind}   {w} × {h}") },
            frame,
        }
    }
}
// WM_DROPFILES can be delivered after SHDoDragDrop has returned. Keep the
// exported copy around briefly, independent of the history and pinned files.
struct DragPng {
    path: PathBuf,
    stamp: fs::Metadata,
    started: Instant,
}

impl DragPng {
    fn create(name: &str, png: &[u8]) -> Option<Self> {
        use std::io::Write;
        if Path::new(name).file_name()? != name || !name.ends_with(".png") {
            return None;
        }
        let id = unsafe { windows::Win32::System::Com::CoCreateGuid() }.ok()?;
        let dir = std::env::temp_dir().join(format!("Nock-{id:?}"));
        fs::create_dir(&dir).ok()?;
        let path = dir.join(name);
        let Ok(mut file) = fs::File::create_new(&path) else {
            let _ = fs::remove_dir(dir);
            return None;
        };
        let result = file.write_all(png);
        drop(file);
        if let Ok(stamp) = result.and_then(|_| fs::metadata(&path)) {
            Some(Self { path, stamp, started: Instant::now() })
        } else {
            let _ = fs::remove_file(path);
            let _ = fs::remove_dir(dir);
            None
        }
    }
}

impl Drop for DragPng {
    fn drop(&mut self) {
        // Leave a file edited or replaced by the receiving app alone.
        if let Ok(now) = fs::symlink_metadata(&self.path) {
            if now.is_file() && now.len() == self.stamp.len()
                && now.created().ok() == self.stamp.created().ok()
                && now.modified().ok() == self.stamp.modified().ok()
            {
                let _ = fs::remove_file(&self.path);
            }
        }
        if let Some(dir) = self.path.parent() {
            let _ = fs::remove_dir(dir);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CaptureMode {
    Screen,
    Region,
    Ocr,
}
enum Captured {
    Picture(Frame, ClipboardImage),
    Saved(bool),
    Ocr(Frame),
}
type Outcome = std::result::Result<Option<Captured>, ()>;
struct PasteJob {
    key: String,
    png: Vec<u8>,
    sequence: u32,
    destination: Option<isize>,
}
struct PasteReady {
    key: String,
    image: Option<ClipboardImage>,
    sequence: u32,
    destination: Option<isize>,
}
impl PasteReady {
    fn current(&self, sequence: u32, destination: Option<isize>) -> bool {
        self.sequence == sequence && self.destination == destination
    }
}
fn prepare_paste(job: PasteJob) -> PasteReady {
    let image = crate::icon_work::with_gfx(|gfx| ClipboardImage::from_original_png(&gfx.wic, job.png)).flatten();
    PasteReady { key: job.key, image, sequence: job.sequence, destination: job.destination }
}
#[derive(Default)]
pub struct Pictures {
    pub items: HashMap<String, Picture>,
    rx: Option<Receiver<(Outcome, (u8, u8))>>,
    ocr: Option<ocr::Worker>,
    saved_seq: Option<u32>,
    received_seq: Option<u32>,
    incoming: Option<(u32, usize)>,
    illustrator_copy: Option<Instant>,
    exports: Vec<DragPng>,
    pending: Option<(Frame, ClipboardImage)>,
    retries: u32,
    rich: Option<crate::background::Latest<rich::Request, rich::Response>>,
    rich_seq: Option<u32>,
    paste_worker: Option<crate::background::Latest<PasteJob, PasteReady>>,
}
impl Pictures {
    // Reuse the clipboard retry timer. Ignore old WM_TIMER messages that were
    // posted before the most recent copy, and don't read a superseded item.
    fn illustrator_wait(&self, current: u32, now: Instant, ctrl_down: bool) -> Option<u32> {
        let started = self.illustrator_copy?;
        if self.incoming != Some((current, 0)) {
            return None;
        }
        let ms = now.saturating_duration_since(started).as_millis();
        if ms < u128::from(ILLUSTRATOR_GRACE_MS) {
            Some(ILLUSTRATOR_GRACE_MS - ms as u32)
        } else if ctrl_down && ms < 4000 {
            Some(150)
        } else {
            None
        }
    }

    fn take_retry(&mut self, current: u32) -> Option<(u32, usize)> {
        self.illustrator_copy = None;
        self.incoming.take().filter(|&(seq, _)| seq == current)
    }
}

// Querying the owner does not open the clipboard or request delayed formats.
fn illustrator_owns_clipboard() -> bool {
    unsafe {
        let owner = GetClipboardOwner().unwrap_or_else(|_| GetForegroundWindow());
        let mut pid = 0;
        GetWindowThreadProcessId(owner, Some(&mut pid));
        pid != 0 && sys::process_matches_source(pid, "Illustrator.exe")
    }
}
fn pinned_path(key: &str) -> Option<PathBuf> {
    let id = key.strip_prefix(PREFIX)?.parse::<u128>().ok()?;
    Some(store::data_dir().join(DIR).join(format!("{id}.png")))
}
impl App {
    #[cfg(feature = "psd-preview")]
    pub(super) fn mark_internal_picture_copy(&mut self) {
        // Avoid asking Windows to synthesize another enormous CF_BITMAP just
        // to re-import the original-sized image that Nock has just prepared.
        self.pictures.saved_seq=Some(unsafe {GetClipboardSequenceNumber()});
    }
    pub(super) fn picture_copy_pending(&self) -> bool {
        self.pictures.paste_worker.as_ref().is_some_and(crate::background::Latest::pending)
    }
    pub(super) fn paste_clip(&mut self, key: String, pinned: bool) {
        if let Some(worker) = &mut self.pictures.paste_worker { worker.cancel(); }
        let original = self.pictures.items.get(&key)
            .filter(|picture| picture.frame.original_size.is_some())
            .and_then(|picture| picture.frame.alpha_png.clone());
        if let Some(png) = original {
            if self.pictures.paste_worker.is_none() {
                self.pictures.paste_worker = crate::background::Latest::new(self.hwnd, WM_PASTE_READY, prepare_paste);
            }
            if let Some(worker) = &mut self.pictures.paste_worker {
                worker.submit(PasteJob { key, png, sequence: unsafe { GetClipboardSequenceNumber() }, destination: self.panel_prev_fg.map(|hwnd| hwnd.0 as isize) });
            } else { self.pill_alert("图片复制失败，请重试", 2); }
            return;
        }
        if self.copy_clip(&key) { self.complete_clip_paste(key, pinned); }
    }
    fn complete_clip_paste(&mut self, key: String, pinned: bool) {
        if !pinned {
            self.clips.retain(|item| *item != key);
            self.clips.insert(0, key);
            self.persist_history(None);
        }
        self.clip_scroll = 0;
        self.pinned = false;
        self.set_expanded(false);
        self.set_timer(T_PASTE, 170);
    }
    pub fn on_picture_paste_ready(&mut self) {
        let Some(ready) = self.pictures.paste_worker.as_mut().and_then(crate::background::Latest::poll) else { return };
        let foreground = unsafe { GetForegroundWindow() };
        let active = foreground == self.hwnd || ready.destination == Some(foreground.0 as isize);
        if !active || !self.expanded || self.is_entering() || self.modal_open || self.page != Page::Clipboard || !self.pictures.items.contains_key(&ready.key)
            || !ready.current(unsafe { GetClipboardSequenceNumber() }, self.panel_prev_fg.map(|hwnd| hwnd.0 as isize)) {
            if self.expanded && !self.cursor_inside() { self.set_timer(T_LEAVE, 450); }
            return;
        }
        let sequence = ready.image.and_then(|image| image.put(self.hwnd));
        if sequence.is_some() {
            self.pictures.saved_seq = sequence;
            let pinned = self.pins.contains(&ready.key);
            self.complete_clip_paste(ready.key, pinned);
        } else {
            self.pill_alert("图片复制失败，请重试", 2);
            if !self.cursor_inside() { self.set_timer(T_LEAVE, 450); }
        }
    }
    pub fn capturing(&self) -> bool {
        self.pictures.rx.is_some()
    }
    pub(super) fn restore_clip_image(&mut self, key: &str, png: &[u8], budget: usize) -> Option<usize> {
        let frame = Frame::from_png(&self.gfx.wic, png, budget)?;
        let size = frame.size();
        self.pictures
            .items
            .insert(key.to_owned(), Picture::new(&self.gfx, frame, "图片"));
        Some(size)
    }

    pub fn load_pictures(&mut self) {
        let mut sum = 0;
        self.pins.retain(|k| {
            if !k.starts_with('\0') || super::history::file_paths(k).is_some() {
                return true;
            }
            let Some(path) = pinned_path(k) else { return false };
            // Older releases pinned our 32-bit top-down BMPs.
            let path = if path.exists() {
                path
            } else {
                path.with_extension("bmp")
            };
            let Ok(m) = fs::metadata(&path) else { return false };
            if m.len() > LIMIT as u64 {
                return false;
            }
            let Ok(bytes) = fs::read(path) else { return false };
            if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                let Some(frame) = Frame::from_png(&self.gfx.wic, &bytes, LIMIT - sum) else {
                    return false;
                };
                sum += frame.size();
                self.pictures
                    .items
                    .insert(k.clone(), Picture::new(&self.gfx, frame, "图片"));
                return true;
            }
            if bytes.len() < 54 || bytes.len() > LIMIT - sum {
                return false;
            }
            let val = |i: usize| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
            let (w, h) = (val(18), val(22).saturating_neg());
            if !(1..=32768).contains(&w) || !(1..=32768).contains(&h) || bytes.len() != 54 + 4 * w as usize * h as usize
            {
                return false;
            }
            if bytes[..2] != *b"BM" || val(10) != 54 || val(14) != 40 || val(26) != 1 | (32 << 16) || val(30) != 0 {
                return false;
            }
            sum += bytes.len();
            self.pictures.items.insert(
                k.clone(),
                Picture::new(
                    &self.gfx,
                    Frame {
                        bytes,
                        w,
                        h,
                        alpha_png: None,
                        original_size: None,
                    },
                    "图片",
                ),
            );
            true
        });
    }
    pub(super) fn pin_picture(&self, k: &str) -> bool {
        let Some(pic) = self.pictures.items.get(k) else {
            return true;
        };
        let Some(path) = pinned_path(k) else { return false };
        let current: usize = self
            .pins
            .iter()
            .filter_map(|p| self.pictures.items.get(p))
            .map(|p| p.frame.size())
            .sum();
        if current + pic.frame.size() > LIMIT {
            return false;
        }
        let Some(png) = pic.frame.png(&self.gfx.wic) else {
            return false;
        };
        let tmp = path.with_extension("tmp");
        fs::create_dir_all(store::data_dir().join(DIR))
            .and_then(|_| fs::write(&tmp, &png))
            .and_then(|_| fs::rename(&tmp, path))
            .is_ok()
    }
    pub(super) fn unpin_picture(&self, k: &str) {
        if let Some(path) = pinned_path(k) {
            let _ = fs::remove_file(path.with_extension("bmp"));
            let _ = fs::remove_file(path);
        }
    }
    pub(super) fn trim_clips(&mut self) {
        self.clips.truncate(self.cfg.clip_limit);
        let mut sum = 0;
        self.clips.retain(|k| {
            if let Some(p) = self.pictures.items.get(k) {
                sum += p.frame.size();
                return sum <= LIMIT;
            }
            true
        });
        self.pictures
            .items
            .retain(|k, _| self.clips.contains(k) || self.pins.contains(k));
    }
    #[cfg(test)]
    pub(super) fn sample_picture(&mut self) {
        let mut frame = Frame::new(160, 96).unwrap();
        for (i, pixel) in frame.bytes[54..].chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % 160) as i32, (i / 160) as i32);
            let color = if y > 63 + (x - 100).abs() / 5 - 16 {
                [65, 60, 38, 255]
            } else if y > 35 + (x - 46).abs() / 2 {
                [110, 92, 66, 255]
            } else if (x - 103).pow(2) + (y - 32).pow(2) < 196 {
                [165, 222, 255, 255]
            } else {
                [155, 144 + y as u8, 174 + y as u8, 255]
            };
            pixel.copy_from_slice(&color);
        }
        self.add_picture(frame, "截图", None);
    }

    fn add_picture(&mut self, frame: Frame, kind: &str, png: Option<&[u8]>) {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let key = format!("{PREFIX}{id}");
        self.pictures
            .items
            .insert(key.clone(), Picture::new(&self.gfx, frame, kind));
        self.clips.insert(0, key.clone());
        self.trim_clips();
        self.persist_history(png.map(|data| (key.as_str(), data)));
        self.clip_scroll = 0;
        if self.expanded && self.page == Page::Clipboard {
            self.render()
        }
    }
    pub fn on_clipboard(&mut self) {
        let seq = unsafe { GetClipboardSequenceNumber() };
        if self.pictures.rich_seq == Some(seq) { return; }
        if self.pictures.rich_seq.take().is_some() {
            if let Some(worker) = &mut self.pictures.rich { worker.cancel(); }
        }
        if self.pictures.incoming.is_some_and(|(s, _)| s == seq) {
            return;
        }
        if self.pictures.incoming.take().is_some() {
            self.kill_timer(T_CLIP_RETRY);
        }
        self.pictures.illustrator_copy = None;
        if self.pictures.saved_seq == Some(seq) || self.pictures.received_seq == Some(seq) {
            return;
        }
        // Give Illustrator's Copy -> Paste in Place priority over history.
        // No OpenClipboard or GetClipboardData until the grace period ends.
        if illustrator_owns_clipboard() {
            self.pictures.illustrator_copy = Some(Instant::now());
            self.pictures.incoming = Some((seq, 0));
            self.set_timer(T_CLIP_RETRY, ILLUSTRATOR_GRACE_MS);
            return;
        }
        self.receive_clipboard(seq, 0);
    }

    pub(super) fn retry_clipboard(&mut self) {
        self.kill_timer(T_CLIP_RETRY);
        let current = unsafe { GetClipboardSequenceNumber() };
        if self.pictures.illustrator_copy.is_some() {
            let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 };
            if let Some(delay) = self.pictures.illustrator_wait(current, Instant::now(), ctrl) {
                self.set_timer(T_CLIP_RETRY, delay);
                return;
            }
        }
        if let Some((seq, attempt)) = self.pictures.take_retry(current) {
            self.receive_clipboard(seq, attempt);
        }
    }

    fn receive_clipboard(&mut self, seq: u32, attempt: usize) {
        if self.pictures.saved_seq == Some(seq) || self.pictures.received_seq == Some(seq)
            || unsafe { GetClipboardSequenceNumber() } != seq || sys::clipboard_excluded()
        {
            return;
        }
        let has = |id| id != 0 && unsafe { IsClipboardFormatAvailable(id) }.is_ok();
        let named = |name| has(unsafe { RegisterClipboardFormatW(name) });
        let screenshot = named(w!("WeChatScreenshotFormat"));
        // WeChat may offer text or other private formats alongside the image.
        // Keep normal file / URL / text precedence for other applications.
        if !screenshot {
            if self.capture_file_list() {
                return;
            }
            let text = has(CF_UNICODETEXT).then(|| sys::clipboard_text(self.hwnd)).flatten();
            if let Some(text) = text.filter(|s| !s.trim().is_empty()) {
                if rich::is_dispimg(&text) {
                    let current = unsafe { GetClipboardSequenceNumber() };
                    if current != seq {
                        // A delayed text provider may advance the sequence.
                        // Read a consistent snapshot on the next notification.
                        self.pictures.incoming = Some((current, 0));
                        self.set_timer(T_CLIP_RETRY, 40);
                        return;
                    }
                    // Prefer actual image data, then the bounded KDocs HTML
                    // snapshot. Never retain a network reference as the image.
                    if let Some(image) = Frame::clipboard_image(self.hwnd, &self.gfx.wic, seq) {
                        self.finish_image_read(seq, attempt, false, Some(image));
                        return;
                    }
                    if let Some((html, rendered)) = rich::snapshot(self.hwnd, seq) {
                        if self.pictures.rich.is_none() {
                            self.pictures.rich = crate::background::Latest::new(self.hwnd, WM_RICH_READY, rich::convert);
                        }
                        if let Some(worker) = &mut self.pictures.rich {
                            self.pictures.rich_seq = Some(rendered);
                            worker.submit(rich::Request { seq: rendered, attempt, text, html });
                            return;
                        }
                    }
                    // KDocs may publish the formula before its HTML image data,
                    // or another clipboard listener may briefly hold the lock.
                    if self.defer_rich_clipboard(seq, attempt) { return; }
                }
                self.receive_clip_text(text);
                return;
            }
        }
        if !screenshot
            && !has(CF_DIB)
            && !has(CF_DIBV5)
            && !has(CF_BITMAP)
            && !named(w!("PNG"))
            && !named(w!("image/png"))
        {
            if has(CF_UNICODETEXT) || named(w!("HTML Format")) {
                self.finish_image_read(seq, attempt, false, None);
            }
            return;
        }
        let image = Frame::clipboard_image(self.hwnd, &self.gfx.wic, seq);
        self.finish_image_read(seq, attempt, screenshot, image);
    }

    pub fn on_rich_clipboard_ready(&mut self) {
        let result = self.pictures.rich.as_mut().and_then(|w| w.poll());
        if let Some(result) = result {
            self.finish_rich_clipboard(result, unsafe { GetClipboardSequenceNumber() }, sys::clipboard_excluded());
        }
    }

    fn finish_rich_clipboard(&mut self, result: rich::Response, current: u32, excluded: bool) {
        if self.pictures.rich_seq != Some(result.seq) { return; }
        self.pictures.rich_seq = None;
        if current != result.seq || excluded || self.pictures.saved_seq == Some(current) { return; }
        if let Some((frame, png)) = result.image {
            self.pictures.received_seq = Some(current);
            self.add_picture(frame, "金山文档图片", Some(&png));
        } else if !self.defer_rich_clipboard(current, result.attempt) {
            self.pictures.received_seq = Some(current);
            self.receive_clip_text(result.text);
        }
    }

    fn defer_rich_clipboard(&mut self, seq: u32, attempt: usize) -> bool {
        let Some(delay) = rich::retry_delay(attempt) else { return false; };
        // Re-read CF_HTML on a timer so delayed data can settle, then download
        // in the worker again. New clipboard content cancels this timer path.
        self.pictures.incoming = Some((seq, attempt + 1));
        self.set_timer(T_CLIP_RETRY, delay);
        true
    }

    fn finish_image_read(&mut self, seq: u32, attempt: usize, screenshot: bool, image: Option<(Frame, u32)>) {
        if let Some((frame, rendered)) = image {
            self.pictures.received_seq = Some(rendered);
            self.add_picture(frame, if screenshot { "微信截图" } else { "图片" }, None);
        } else if let Some(&delay) = [40, 80, 160, 320, 500].get(attempt) {
            // Another listener can have the clipboard open when Windows notifies
            // us. Never sleep in the window procedure or retry a superseded copy.
            self.pictures.incoming = Some((seq, attempt + 1));
            self.set_timer(T_CLIP_RETRY, delay);
        }
    }
    pub(super) fn picture_png(&self, key: &str) -> Option<Vec<u8>> {
        self.pictures.items.get(key)?.frame.png(&self.gfx.wic)
    }
    pub(crate) fn clean_drag_images(&mut self, exiting: bool) {
        self.pictures.exports.retain(|e| !exiting && (self.shelf_out || e.started.elapsed().as_secs() < 120));
        if self.pictures.exports.is_empty() {
            self.kill_timer(T_DRAG_CLEANUP);
        }
    }

    pub(super) fn picture_drag(&mut self, key: &str, name: &str) -> Option<windows::Win32::System::Com::IDataObject> {
        let pic = self.pictures.items.get(key)?;
        let image = ClipboardImage::prepare(&pic.frame, Some(&self.gfx.wic));
        let png = image.png.as_deref()?;
        let export = DragPng::create(name, png);
        let data = crate::shelf::image_data(name, png, &image.dib, export.as_ref().map(|e| e.path.as_path())).ok()?;
        if let Some(export) = export {
            if self.pictures.exports.is_empty() {
                self.set_timer(T_DRAG_CLEANUP, 30_000);
            }
            self.pictures.exports.push(export);
        }
        Some(data)
    }
    pub(super) fn copy_clip(&mut self, k: &str) -> bool {
        if let Some(paths) = super::history::file_paths(k) {
            if !paths.iter().all(|p| Path::new(p).exists()) {
                self.modal_open = true;
                crate::forms::warn(self.hwnd, "部分文件已移动或删除，请检查路径。");
                self.modal_open = false;
                return false;
            }
            if !crate::shelf::copy_files(&paths) {
                return false;
            }
            self.pictures.saved_seq = Some(unsafe { GetClipboardSequenceNumber() });
            return true;
        }
        if let Some(p) = self.pictures.items.get(k) {
            self.pictures.saved_seq = ClipboardImage::prepare(&p.frame, Some(&self.gfx.wic)).put(self.hwnd);
            return self.pictures.saved_seq.is_some();
        }
        if sys::set_clipboard_text(self.hwnd, k) {
            self.ignore_clip = Some(k.to_owned());
            true
        } else {
            false
        }
    }
    pub(crate) fn capture_screen(&mut self, full: bool) {
        self.start_capture(if full { CaptureMode::Screen } else { CaptureMode::Region });
    }
    pub(crate) fn capture_ocr(&mut self) {
        if !self.cfg.ocr_ready || self.modal_open || self.capturing() { return; }
        if let Err(problem) = OcrPaths::from_config(&self.cfg).and_then(|paths| paths.check()) {
            self.set_ocr_ready(false);
            self.set_expanded(false);
            crate::options::open_ocr(self, problem);
            return;
        }
        self.start_capture(CaptureMode::Ocr);
    }
    fn start_capture(&mut self, mode: CaptureMode) {
        if self.modal_open || self.capturing() || self.pictures.pending.is_some() {
            return;
        }
        // 新截图优先，旧识别结果不能覆盖后续截图。
        if self.cfg.ocr_ready {
            if let Some(worker) = &mut self.pictures.ocr { worker.cancel(); }
        }
        // Full-screen uses this display. The region picker can follow the cursor later.
        let mut cursor = POINT::default();
        let monitor = unsafe { GetCursorPos(&mut cursor) }.ok()
            .and_then(|_| sys::monitor_at_point(cursor.x, cursor.y));
        let Some(monitor) = monitor else {
            self.pill_alert("截图失败", 2);
            return;
        };
        self.close_launcher_now();
        self.close_pop();
        self.cancel_panel_tip();
        self.close_preview();
        self.pinned = false;
        self.set_expanded(false);
        self.kill_timer(T_HOVER);
        self.mouse_down = false;
        self.modal_open = true;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            if let Some(b) = &self.bar {
                let _ = ShowWindow(b.hwnd, SW_HIDE);
            }
            if let Some(b) = &self.buddy {
                let _ = ShowWindow(b.hwnd, SW_HIDE);
            }
            if let Some(b) = &self.stage {
                let _ = ShowWindow(b.hwnd, SW_HIDE);
            }
        }
        let (tx, rx) = mpsc::channel();
        self.pictures.rx = Some(rx);
        let mut edit = picker::EditOptions {
            enabled: self.cfg.capture_edit,
            pen: self.cfg.capture_pen,
            save: None,
        };
        let _ = std::thread::Builder::new().name("nock-capture".into()).spawn(move || {
            let keys = (mode != CaptureMode::Screen).then(|| picker::PickerKeys::register(mode));
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() };
            std::thread::sleep(std::time::Duration::from_millis(65));
            let result = capture(keys, monitor, &mut edit);
            let result = result.map(|frame| frame.map(|frame| {
                if mode == CaptureMode::Ocr {
                    Captured::Ocr(frame)
                } else if let Some(path) = edit.save {
                    let wic: Option<IWICImagingFactory> = unsafe {
                        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()
                    };
                    let png = wic.and_then(|wic| frame.png(&wic));
                    Captured::Saved(png.is_some_and(|bytes| App::write_png(&path, &bytes)))
                } else {
                    let image = ClipboardImage::on_capture_thread(&frame);
                    Captured::Picture(frame, image)
                }
            }));
            let _ = tx.send((result, edit.pen));
            if com { unsafe { CoUninitialize(); } }
        });
        self.set_timer(T_CAPTURE, 35);
    }
    pub(super) fn poll_capture(&mut self) {
        let result = if let Some((frame, image)) = self.pictures.pending.take() {
            Ok(Some(Captured::Picture(frame, image)))
        } else if let Some(rx) = &self.pictures.rx {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err(()),
                Ok((result, pen)) => {
                    if self.cfg.capture_pen != pen {
                        self.cfg.capture_pen = pen;
                        store::save_config(&self.cfg);
                    }
                    result
                }
            }
        } else {
            self.kill_timer(T_CAPTURE);
            return;
        };
        let notice = match result {
            Ok(Some(Captured::Ocr(frame))) => self.submit_ocr(frame),
            Ok(Some(Captured::Saved(ok))) => Some(if ok { "截图已保存" } else { "截图保存失败" }),
            Ok(Some(Captured::Picture(frame, image))) => {
                if let Some(seq) = image.put(self.hwnd) {
                    self.pictures.saved_seq = Some(seq);
                    self.add_picture(frame, "截图", image.png.as_deref());
                    Some("已保存到剪贴板")
                } else if self.pictures.retries < 8 {
                    self.pictures.retries += 1;
                    self.pictures.pending = Some((frame, image));
                    return;
                } else {
                    Some("剪贴板忙，截图未复制")
                }
            }
            Ok(None) => None,
            Err(_) => Some("截图失败"),
        };
        self.pictures.retries = 0;
        self.pictures.rx = None;
        self.kill_timer(T_CAPTURE);
        self.modal_open = false;
        self.peek = false;
        if notice.is_some() && (self.cfg.auto_hide || self.fs_peekable || self.smart_hit) {
            self.peek = true;
            self.set_timer(T_PEEK, 2100);
        }
        self.on_foreground();
        if let Some(msg)=notice {self.pill_alert(msg,2);}
        let (w, h) = self.target_size();
        self.sw = Spring::new(w);
        self.sh = Spring::new(h);
        self.sync_bar();
        self.retarget();
        self.render();
        if !self.hidden {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn illustrator_history_waits_for_paste_and_discards_stale_copies() {
        let now = Instant::now();
        let at = |ms| now + std::time::Duration::from_millis(ms);
        let mut pictures = Pictures::default();
        pictures.incoming = Some((30, 0));
        assert_eq!(pictures.illustrator_wait(30, now, true), None);
        pictures.illustrator_copy = Some(now);
        assert_eq!(pictures.illustrator_wait(30, now, false), Some(1000));
        assert_eq!(pictures.illustrator_wait(30, at(999), false), Some(1));
        assert_eq!(pictures.illustrator_wait(30, at(1000), true), Some(150));
        assert_eq!(pictures.illustrator_wait(30, at(1150), false), None);
        assert_eq!(pictures.illustrator_wait(30, at(4000), true), None);
        assert_eq!(pictures.take_retry(30), Some((30, 0)));
        assert!(pictures.illustrator_copy.is_none());
        assert_eq!(pictures.take_retry(30), None);

        // A second copy replaces the first before its old timer is dispatched.
        pictures.incoming = Some((32, 0));
        pictures.illustrator_copy = Some(at(1900));
        assert_eq!(pictures.illustrator_wait(32, at(2000), false), Some(900));
        assert_eq!(pictures.illustrator_wait(33, at(2000), true), None);
        assert_eq!(pictures.take_retry(33), None);
        assert!(pictures.illustrator_copy.is_none());
    }
    #[test]
    #[ignore = "requires Windows and isolated NOCK_TEST_APPDATA"]
    fn synthetic_picture_history() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.).unwrap();
        let mut frame = Frame::new(80, 40).unwrap();
        frame.bytes[54..].fill(200);
        a.add_picture(frame, "截图", None);
        let k = a.clips[0].clone();
        assert!(a.pictures.items[&k].thumb.is_some());
        a.do_act(Act::ClipPin(0), 0.);
        let path = pinned_path(&k).unwrap();
        assert!(fs::read(&path).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        let old_key = format!("{PREFIX}42");
        let old_path = pinned_path(&old_key).unwrap().with_extension("bmp");
        fs::write(&old_path, &a.pictures.items[&k].frame.bytes).unwrap();
        a.pins.push(old_key.clone());
        store::save_pins(&a.pins);
        a.do_act(Act::ClipClear, 0.);
        a.pictures.items.clear();
        a.pins = store::load_pins();
        a.load_pictures();
        assert!(a.pictures.items[&k].thumb.is_some());
        assert_eq!(a.pictures.items[&k].frame.bytes[54], 200);
        a.do_act(Act::ClipDel(0), 0.);
        assert!(!path.exists());
        assert!(a.pictures.items[&old_key].thumb.is_some());
        a.do_act(Act::ClipDel(0), 0.);
        assert!(!old_path.exists() && a.pictures.items.is_empty());
    }
    #[test]
    fn dib_clipboard_orientations_padding_and_bounds() {
        let mut frame = Frame::new(3, 2).unwrap();
        for (n, p) in frame.bytes[54..].chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[n as u8, 45, 230, 0]);
        }
        let bottom = ClipboardImage::prepare(&frame, None).dib;
        assert_eq!(Frame::from_dib(&bottom).unwrap().bytes, frame.bytes);
        assert_eq!(Frame::from_dib(&frame.bytes[14..]).unwrap().bytes, frame.bytes);
        for length in 0..bottom.len() {
            assert!(Frame::from_dib(&bottom[..length]).is_none());
        }
        let mut v5 = vec![0u8; 124];
        v5[..40].copy_from_slice(&frame.bytes[14..54]);
        v5[0..4].copy_from_slice(&124u32.to_le_bytes());
        v5[16..20].copy_from_slice(&3u32.to_le_bytes());
        v5[40..52].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0]);
        v5.extend_from_slice(&frame.bytes[54..]);
        assert_eq!(Frame::from_dib(&v5).unwrap().bytes, frame.bytes);
        v5[40] = 255;
        assert!(Frame::from_dib(&v5).is_none());
        for (offset, n) in [(4, 0i32), (4, i32::MAX), (8, i32::MIN), (8, 0), (16, 1), (32, 1)] {
            let mut invalid = bottom.clone();
            invalid[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
            assert!(Frame::from_dib(&invalid).is_none());
        }
    }

    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA, uses only synthetic image data"]
    fn wechat_screenshot_retry_and_fallback() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let mut sample = Frame::new(7, 3).unwrap();
        sample.bytes[54..58].copy_from_slice(&[8, 44, 230, 0]);
        let dib = ClipboardImage::prepare(&sample, None).dib;
        let mime = unsafe { RegisterClipboardFormatW(w!("image/png")) };
        let busy = Frame::decode_formats(&app.gfx.wic, 41, |_, _| None);
        app.finish_image_read(41, 0, true, busy);
        assert!(app.clips.is_empty());
        assert_eq!(app.pictures.incoming, Some((41, 1)));
        assert_eq!(app.pictures.take_retry(42), None);
        app.finish_image_read(43, 0, true, None);
        let (seq, attempt) = app.pictures.take_retry(43).unwrap();
        // WeChat offers MIME PNG and a DIB. The MIME payload may be delayed.
        let image = Frame::decode_formats(&app.gfx.wic, seq, |s, id| {
            if id == mime {
                Some((b"not ready".to_vec(), s))
            } else if id == CF_DIB {
                Some((dib.clone(), s))
            } else {
                None
            }
        });
        app.finish_image_read(seq, attempt, true, image);
        assert_eq!(app.clips.len(), 1);
        let pic = &app.pictures.items[&app.clips[0]];
        assert!(pic.label.starts_with("微信截图") && pic.thumb.is_some());
        assert_eq!(pic.frame.bytes, sample.bytes);
        assert!(app.pictures.incoming.is_none());
        assert_eq!(app.pictures.received_seq, Some(43));
        // Bad registered PNG must not hide a valid MIME PNG. Simulate the
        // sequence change that accompanies Windows delayed rendering.
        let png = sample.png(&app.gfx.wic).unwrap();
        let image = Frame::decode_formats(&app.gfx.wic, 44, |s, id| {
            if id == mime {
                Some((png.clone(), s + 1))
            } else {
                Some((vec![0; 12], s))
            }
        });
        app.finish_image_read(44, 0, true, image);
        assert_eq!(app.pictures.received_seq, Some(45));
        app.clip_category = ClipCategory::Image;
        assert_eq!(app.clip_view().len(), 2);
        app.clip_filter = "微信".to_string();
        assert_eq!(app.clip_view().len(), 2);
        app.finish_image_read(46, 5, true, None);
        assert!(app.pictures.incoming.is_none());
        assert_eq!(app.clips.len(), 2);
    }

    #[test]
    fn image_drag_offers_a_real_png_and_cleans_only_unchanged_copies() {
        use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
        unsafe { OleInitialize(None).unwrap() };
        assert!(DragPng::create("../invalid.png", b"").is_none());
        let first = DragPng::create("截图.png", b"first").unwrap();
        let second = DragPng::create("截图.png", b"second").unwrap();
        let path = first.path.clone();
        let edited = second.path.clone();
        let data = crate::shelf::image_data("截图.png", b"first", b"dib", Some(&path)).unwrap();
        assert_eq!(crate::shelf::paths_of(&data), vec![path.to_str().unwrap()]);
        drop(data);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        fs::write(&edited, b"changed by viewer").unwrap();
        drop((first, second));
        assert!(!path.exists() && !path.parent().unwrap().exists());
        assert_eq!(fs::read(&edited).unwrap(), b"changed by viewer");
        fs::remove_file(&edited).unwrap();
        fs::remove_dir(edited.parent().unwrap()).unwrap();
        unsafe { OleUninitialize() };
    }

    #[test]
    fn screenshot_png_and_dib_are_lossless() {
        // A 3x3 odd-sized image catches row padding, orientation and channel errors.
        let mut frame = Frame::new(3, 3).unwrap();
        for (i, pixel) in frame.bytes[54..].chunks_exact_mut(4).enumerate() {
            pixel.copy_from_slice(&[i as u8, 100 + i as u8, 250 - i as u8, 0]);
        }
        let image = std::thread::spawn(move || ClipboardImage::on_capture_thread(&frame))
            .join()
            .unwrap();
        let png = image.png.as_ref().expect("native WIC PNG encoder");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[16..26], &[0, 0, 0, 3, 0, 0, 0, 3, 8, 2]); // 8-bit RGB, no alpha
        assert_eq!(&image.dib[4..16], &[3, 0, 0, 0, 3, 0, 0, 0, 1, 0, 24, 0]);
        assert_eq!(image.dib.len(), 40 + 3 * 12);
        assert_eq!(&image.dib[40..43], &[6, 106, 244]);
        assert_eq!(&image.dib[64..67], &[0, 100, 250]);
        assert_eq!(&image.dib[49..52], &[0; 3]);
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap();
            let alpha = encode_png(&wic, 1, 1, &[12, 122, 38, 127], true).unwrap();
            let transparent = Frame::from_png(&wic, &alpha, LIMIT).unwrap();
            assert_eq!(&transparent.bytes[54..], &[12, 122, 38, 127]);
            assert_eq!(transparent.preview_bytes()[25], 6);
            assert_eq!(transparent.png(&wic).unwrap()[25], 6);
            let decoded = Frame::from_png(&wic, png, LIMIT).unwrap();
            let original = ClipboardImage::from_original_png(&wic, png.clone()).unwrap();
            assert_eq!(original.png.as_ref(), Some(png));
            let original_dib = Frame::from_dib(&original.dib).unwrap();
            assert_eq!((original_dib.w, original_dib.h), (3, 3));
            assert!(Frame::from_png(&wic, png, 89).is_none());
            for (i, pixel) in decoded.bytes[54..].chunks_exact(4).enumerate() {
                assert_eq!(&pixel[..3], &[i as u8, 100 + i as u8, 250 - i as u8]);
                assert_eq!(&original_dib.bytes[54 + i * 4..57 + i * 4], &pixel[..3]);
            }
            let stream = SHCreateMemStream(Some(png)).unwrap();
            let decoder = wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).unwrap();
            let source = decoder.GetFrame(0).unwrap();
            let encoded_source = encode_source_png(&wic, &source.cast().unwrap()).unwrap();
            assert_eq!(Frame::from_png(&wic, &encoded_source, LIMIT).unwrap().bytes, decoded.bytes);
            drop(source);
            drop(decoder);
            drop(stream);
            // Inspect the actual HGLOBAL objects without changing the user's clipboard.
            let blocks = image.blocks();
            assert_eq!(blocks.len(), 3);
            let formats = [
                RegisterClipboardFormatW(w!("PNG")),
                RegisterClipboardFormatW(w!("image/png")),
                CF_DIB,
            ];
            for (block, id) in blocks.iter().zip(formats) {
                assert_eq!(block.format, id);
                let expected = if id == CF_DIB { &image.dib } else { png };
                assert!(GlobalSize(block.mem) >= expected.len());
                let ptr = GlobalLock(block.mem);
                assert!(!ptr.is_null());
                assert_eq!(std::slice::from_raw_parts(ptr.cast::<u8>(), expected.len()), expected);
                let _ = GlobalUnlock(block.mem);
            }
            let fallback = ClipboardImage::prepare(&decoded, None);
            assert_eq!(fallback.dib, image.dib);
            assert_eq!(fallback.blocks().len(), 1);
            drop(wic);
            CoUninitialize();
        }
    }

    #[test]
    fn crop_both_directions_and_reject_invalid_dimensions() {
        assert!(Frame::new(i32::MAX, 1).is_none());
        let mut src = Frame::new(6, 4).unwrap();
        for (n, p) in src.bytes[54..].chunks_exact_mut(4).enumerate() {
            p[0] = n as u8
        }
        let r = selection(POINT { x: 5, y: 3 }, POINT { x: 2, y: 1 });
        let f = src.crop(r).unwrap();
        assert_eq!((f.w, f.h), (3, 2));
        assert_eq!(
            f.bytes[54..].chunks_exact(4).map(|p| p[0]).collect::<Vec<_>>(),
            [8, 9, 10, 14, 15, 16]
        );
        assert!(src.crop(RECT::default()).is_none());
        assert!(pinned_path("\0截图:../test").is_none());
    }
    #[test]
    fn window_selection_is_local_to_one_monitor_even_with_negative_origins() {
        let left = RECT { left: -1920, top: -120, right: 0, bottom: 960 };
        let right = RECT { left: 0, top: 0, right: 2560, bottom: 1440 };
        let window = RECT { left: -300, top: -50, right: 550, bottom: 1050 };
        assert_eq!(window_on_screen(window, left),
            Some(RECT { left: 1620, top: 70, right: 1920, bottom: 1080 }));
        assert_eq!(window_on_screen(window, right),
            Some(RECT { left: 0, top: 0, right: 550, bottom: 1050 }));
        assert_eq!(window_on_screen(left, right), None);
        assert_eq!(window_on_screen(right, left), None);
    }

    #[test]
    #[ignore = "reads each local display into memory, compares dimensions, never saves or copies pixels"]
    fn screen_capture_matches_each_display_in_physical_pixels() {
        use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let displays = sys::monitor_list();
        assert!(!displays.is_empty());
        for display in displays {
            let r = display.rect;
            let selected = sys::monitor_at_point((r.left + r.right) / 2, (r.top + r.bottom) / 2).unwrap();
            assert_eq!(selected.rect, r);
            let frame = capture(None, selected, &mut picker::EditOptions::default())
                .unwrap_or_else(|_| panic!("cannot capture {r:?}")).unwrap();
            assert_eq!((frame.w, frame.h), (r.right - r.left, r.bottom - r.top));
            eprintln!("display at ({}, {}), scale {}: {} x {}", r.left, r.top, display.scale, frame.w, frame.h);
        }
        unsafe { let _ = SetThreadDpiAwarenessContext(previous); }
    }

    #[test]
    fn short_click_picks_front_window_drag_overrides_it() {
        let a = RECT {
            left: 2,
            right: 25,
            top: 2,
            bottom: 12,
        };
        let b = RECT {
            left: 0,
            right: 28,
            top: 0,
            bottom: 24,
        };
        let mut p = Picker::new(Frame::new(30, 25).unwrap(), vec![a, b], 1.);
        p.origin = Some(POINT { x: 5, y: 5 });
        assert_eq!(p.at(POINT { x: 6, y: 5 }), Some(a));
        assert_eq!(
            p.at(POINT { x: 17, y: 18 }),
            Some(RECT {
                left: 5,
                right: 18,
                top: 5,
                bottom: 19
            })
        );
    }
}
