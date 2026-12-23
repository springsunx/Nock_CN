//! Exact-size copy: bounded decode bands, delete-on-close spool, direct movable
//! clipboard blocks. No full-size CPU Vec and no decode through the fit proxy.
use crate::app::{
    capture::{ClipBlock, ClipboardBlocks},
    image_ops::Orientation,
};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::{fs::OpenOptions, io::Write, os::windows::fs::OpenOptionsExt};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Imaging::*,
        Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE,
        System::{
            Com::{
                IStream,
                StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream},
                STATFLAG_NONAME, STATSTG,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::*,
        },
    },
};
const BAND_BYTES: usize = 8 * 1024 * 1024;

struct PngStream(Option<IStream>);
impl PngStream {
    fn new() -> Option<Self> {
        Some(Self(Some(unsafe {
            CreateStreamOnHGlobal(HGLOBAL::default(), false).ok()?
        })))
    }
    fn finish(mut self) -> Option<ClipBlock> {
        let mem = unsafe { GetHGlobalFromStream(self.0.as_ref()?).ok()? };
        drop(self.0.take());
        Some(ClipBlock {
            format: unsafe { RegisterClipboardFormatW(w!("PNG")) },
            mem,
        })
    }
}
impl Drop for PngStream {
    fn drop(&mut self) {
        if let Some(stream) = self.0.take() {
            unsafe {
                let mem = GetHGlobalFromStream(&stream);
                drop(stream);
                if let Ok(mem) = mem {
                    let _ = GlobalFree(Some(mem));
                }
            }
        }
    }
}
pub(in crate::app) struct Locked<'a> {
    block: &'a ClipBlock,
    pub(in crate::app) ptr: *mut u8,
}
impl<'a> Locked<'a> {
    pub(in crate::app) fn new(block: &'a ClipBlock) -> Option<Self> {
        let ptr = unsafe { GlobalLock(block.mem) }.cast::<u8>();
        (!ptr.is_null()).then_some(Self { block, ptr })
    }
}
impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.block.mem);
        }
    }
}

pub(in crate::app) fn copy(
    wic: &IWICImagingFactory,
    size: (u32, u32),
    orientation: Orientation,
    density: Option<(f64, f64)>,
    cancelled: &dyn Fn() -> bool,
    read_band: &mut dyn FnMut(u32, u32) -> Option<Vec<u8>>,
) -> Option<ClipboardBlocks> {
    let (width, height) = size;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) * 4 > u64::from(u32::MAX) {
        return None;
    }
    if cancelled() {
        return None;
    }
    let id = unsafe { windows::Win32::System::Com::CoCreateGuid().ok()? };
    let path = std::env::temp_dir().join(format!("Nock-Image-{}-{id:?}.tmp", std::process::id()));
    // Windows deletes this file even if Nock exits unexpectedly.
    let mut spool = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
        .open(path)
        .ok()?;
    let rows = (BAND_BYTES / (width as usize * 4)).max(1) as u32;
    for y in (0..height).step_by(rows as usize) {
        if cancelled() {
            return None;
        }
        let count = rows.min(height - y);
        let band = read_band(y, count)?;
        if band.len() != width as usize * count as usize * 4 {
            return None;
        }
        spool.write_all(&band).ok()?;
    }
    if cancelled() {
        return None;
    }
    let (w, h) = orientation.size(width, height);
    let byte_count = u64::from(w) * u64::from(h) * 4;
    let len = usize::try_from(byte_count.checked_add(124)?).ok()?;
    if byte_count > u64::from(u32::MAX) {
        return None;
    }
    let dib = ClipBlock {
        format: 17,
        mem: unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len).ok()? },
    };
    let png = PngStream::new()?;
    unsafe {
        let encoder = wic
            .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
            .ok()?;
        encoder
            .Initialize(png.0.as_ref()?, WICBitmapEncoderNoCache)
            .ok()?;
        let mut frame = None;
        encoder
            .CreateNewFrame(&mut frame, std::ptr::null_mut())
            .ok()?;
        let frame = frame?;
        frame.Initialize(None).ok()?;
        frame.SetSize(w, h).ok()?;
        if let Some((x, y)) = density {
            let (x, y) = orientation.size(x, y);
            frame.SetResolution(x, y).ok()?;
        }
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format).ok()?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return None;
        }
        {
            let target = Locked::new(&dib)?;
            let header = std::slice::from_raw_parts_mut(target.ptr, 124);
            for (at, value) in [
                (0, 124),
                (4, w),
                (8, h),
                (12, 1 | (32 << 16)),
                (16, 3),
                (20, byte_count as u32),
                (40, 0x00ff0000),
                (44, 0x0000ff00),
                (48, 0x000000ff),
                (52, 0xff000000),
                (56, 0x73524742),
                (108, 4),
            ] {
                header[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            if let Some((x, y)) = density {
                let (x, y) = orientation.size(x, y);
                header[24..28].copy_from_slice(&((x / 0.0254).round() as u32).to_le_bytes());
                header[28..32].copy_from_slice(&((y / 0.0254).round() as u32).to_le_bytes());
            }
            let rows = (BAND_BYTES / (w as usize * 4)).max(1) as u32;
            let mut pixels = vec![0; w as usize * rows as usize * 4];
            let mut scratch = vec![0; width as usize * 4];
            for y in (0..h).step_by(rows as usize) {
                if cancelled() {
                    return None;
                }
                let count = rows.min(h - y);
                oriented_band(
                    &mut spool,
                    (width, height),
                    orientation,
                    (y, count),
                    &mut pixels,
                    &mut scratch,
                    cancelled,
                )?;
                for row in 0..count as usize {
                    let source = &pixels[row * w as usize * 4..][..w as usize * 4];
                    let at = 124 + (h as usize - 1 - y as usize - row) * w as usize * 4;
                    std::ptr::copy_nonoverlapping(
                        source.as_ptr(),
                        target.ptr.add(at),
                        source.len(),
                    );
                }
                frame
                    .WritePixels(count, w * 4, &pixels[..w as usize * count as usize * 4])
                    .ok()?;
            }
        }
        if cancelled() {
            return None;
        }
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut stat = STATSTG::default();
        png.0.as_ref()?.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        if stat.cbSize == 0 {
            return None;
        }
        drop(frame);
        drop(encoder);
        let png = png.finish()?;
        let mut blocks = vec![png];
        // Keep the MIME alias for ordinary compressed images, without doubling
        // hundreds of MiB for a poorly compressible original-size PNG.
        if stat.cbSize <= 32 * 1024 * 1024 {
            let lock = Locked::new(&blocks[0])?;
            let bytes = std::slice::from_raw_parts(lock.ptr, stat.cbSize as usize);
            let alias = ClipBlock::new(RegisterClipboardFormatW(w!("image/png")), bytes)?;
            drop(lock);
            blocks.push(alias);
        }
        blocks.push(dib);
        if cancelled() {
            return None;
        }
        Some(ClipboardBlocks(blocks))
    }
}
fn oriented_band(
    file: &mut File,
    size: (u32, u32),
    o: Orientation,
    band: (u32, u32),
    out: &mut [u8],
    scratch: &mut Vec<u8>,
    cancelled: &dyn Fn() -> bool,
) -> Option<()> {
    let (sw, sh) = size;
    let (y, count) = band;
    let (w, _) = o.size(sw, sh);
    if o.turns.is_multiple_of(2) {
        scratch.resize(sw as usize * 4, 0);
        for dy in 0..count {
            if cancelled() {
                return None;
            }
            let (_, sy) = o.source_point(0, y + dy, sw, sh);
            file.seek(SeekFrom::Start(u64::from(sy) * u64::from(sw) * 4))
                .ok()?;
            file.read_exact(scratch).ok()?;
            for x in 0..w {
                let (sx, _) = o.source_point(x, y + dy, sw, sh);
                let at = (dy as usize * w as usize + x as usize) * 4;
                out[at..at + 4].copy_from_slice(&scratch[sx as usize * 4..][..4]);
            }
        }
    } else {
        scratch.resize(count as usize * 4, 0);
        for x in 0..w {
            if cancelled() {
                return None;
            }
            let (first, sy) = o.source_point(x, y, sw, sh);
            let (last, _) = o.source_point(x, y + count - 1, sw, sh);
            let left = first.min(last);
            file.seek(SeekFrom::Start(
                (u64::from(sy) * u64::from(sw) + u64::from(left)) * 4,
            ))
            .ok()?;
            file.read_exact(scratch).ok()?;
            for dy in 0..count {
                let (sx, _) = o.source_point(x, y + dy, sw, sh);
                let at = (dy as usize * w as usize + x as usize) * 4;
                out[at..at + 4].copy_from_slice(&scratch[(sx - left) as usize * 4..][..4]);
            }
        }
    }
    Some(())
}
