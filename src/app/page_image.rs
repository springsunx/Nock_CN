//! Shared PDF / PDF-compatible AI export; renders bounded bands with the Windows PDF engine.
use super::{
    bitmap_export, capture::ClipboardBlocks, image_ops::Orientation, pdf::Page as CopyPage,
};
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions},
    Foundation::Rect,
    Storage::Streams::{DataReader, InMemoryRandomAccessStream},
    Win32::Graphics::Imaging::*,
    UI::Color,
};
use windows_future::{AsyncStatus, IAsyncAction, IAsyncOperation};

pub(super) const DEFAULT_DPI: u16 = 150;
pub(super) fn valid_dpi(value: u16) -> u16 {
    crate::store::ai_copy_dpi(value)
}
#[derive(Clone, Debug)]
pub(super) struct Source {
    path: Arc<str>,
    document: PdfDocument,
    _input: Option<windows::core::AgileReference<windows::Storage::Streams::IRandomAccessStream>>,
    length: u64,
    modified: Option<SystemTime>,
    pub page: u32,
    pub dpi: u16,
    pub transparent: bool,
}
impl Source {
    pub fn open(
        path: &str,
        document: PdfDocument,
        input: Option<windows::Storage::Streams::IRandomAccessStream>,
        transparent: bool,
    ) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            path: Arc::from(path),
            document,
            _input: input
                .as_ref()
                .map(windows::core::AgileReference::new)
                .transpose()
                .ok()?,
            length: meta.len(),
            modified: meta.modified().ok(),
            page: 0,
            dpi: DEFAULT_DPI,
            transparent,
        })
    }
    fn current(&self) -> bool {
        std::fs::metadata(self.path.as_ref())
            .ok()
            .is_some_and(|m| m.len() == self.length && m.modified().ok() == self.modified)
    }
    pub fn at_page(&self, page: u32, dpi: u16) -> Self {
        let mut out = self.clone();
        out.page = page;
        out.dpi = valid_dpi(dpi);
        out
    }
}
pub(super) fn dimensions(size: (f32, f32), dpi: u16) -> Option<(u32, u32)> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
        return None;
    }
    let scale = (f64::from(valid_dpi(dpi)) / 96.)
        .min(6000. / w.max(h))
        .min((12_000_000. / (w * h)).sqrt());
    // Floor keeps both hard limits true, including at floating-point boundaries.
    Some((
        (w * scale).floor().max(1.) as u32,
        (h * scale).floor().max(1.) as u32,
    ))
}
fn wait<T: Clone + windows::core::RuntimeType>(
    op: IAsyncOperation<T>,
    cancelled: &dyn Fn() -> bool,
) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if cancelled() || Instant::now() >= deadline {
            let _ = op.Cancel();
            return None;
        }
        match op.Status().ok()? {
            AsyncStatus::Started => std::thread::sleep(Duration::from_millis(2)),
            _ => return op.GetResults().ok(),
        }
    }
}
fn wait_action(op: IAsyncAction, cancelled: &dyn Fn() -> bool) -> Option<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if cancelled() || Instant::now() >= deadline {
            let _ = op.Cancel();
            return None;
        }
        match op.Status().ok()? {
            AsyncStatus::Started => std::thread::sleep(Duration::from_millis(2)),
            _ => return op.GetResults().ok(),
        }
    }
}
fn render_band(
    page: &PdfPage,
    size: (f32, f32),
    target: (u32, u32),
    band: (u32, u32),
    wic: &IWICImagingFactory,
    cancelled: &dyn Fn() -> bool,
    transparent: bool,
) -> Option<Vec<u8>> {
    let (w, h) = target;
    let (y, count) = band;
    // Two shared pixels keep antialiasing stable along neighboring band edges.
    let top = y.saturating_sub(2);
    let bottom = (y + count + 2).min(h);
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let options = PdfPageRenderOptions::new().ok()?;
    options
        .SetSourceRect(Rect {
            X: 0.,
            Y: size.1 * top as f32 / h as f32,
            Width: size.0,
            Height: size.1 * (bottom - top) as f32 / h as f32,
        })
        .ok()?;
    options.SetDestinationWidth(w).ok()?;
    options.SetDestinationHeight(bottom - top).ok()?;
    options
        .SetBackgroundColor(Color {
            A: if transparent { 0 } else { 255 },
            R: if transparent { 0 } else { 255 },
            G: if transparent { 0 } else { 255 },
            B: if transparent { 0 } else { 255 },
        })
        .ok()?;
    options.SetBitmapEncoderId(super::pdf::PNG_ENCODER).ok()?;
    wait_action(
        page.RenderWithOptionsToStreamAsync(&stream, &options)
            .ok()?,
        cancelled,
    )?;
    if cancelled() {
        return None;
    }
    let len = u32::try_from(stream.Size().ok()?).ok()?;
    // The encoded intermediate is bounded by the requested band, never a full page.
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if wait(reader.LoadAsync(len).ok()?, cancelled)? != len {
        return None;
    }
    let mut encoded = vec![0; len as usize];
    reader.ReadBytes(&mut encoded).ok()?;
    unsafe {
        let input = windows::Win32::UI::Shell::SHCreateMemStream(Some(&encoded))?;
        let frame = wic
            .CreateDecoderFromStream(&input, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?
            .GetFrame(0)
            .ok()?;
        let (mut fw, mut fh) = (0, 0);
        frame.GetSize(&mut fw, &mut fh).ok()?;
        if (fw, fh) != (w, bottom - top) {
            return None;
        }
        let converter = wic.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
        let rect = WICRect {
            X: 0,
            Y: (y - top) as i32,
            Width: w as i32,
            Height: count as i32,
        };
        let mut pixels = vec![0; w as usize * count as usize * 4];
        converter.CopyPixels(&rect, w * 4, &mut pixels).ok()?;
        Some(pixels)
    }
}
pub(super) fn copy(
    source: &Source,
    wic: &IWICImagingFactory,
    orientation: Orientation,
    cancelled: &dyn Fn() -> bool,
) -> Option<(ClipboardBlocks, (u32, u32))> {
    if cancelled() || !source.current() {
        return None;
    }
    let page = CopyPage(source.document.GetPage(source.page).ok()?);
    let s = page.0.Size().ok()?;
    let size = (s.Width, s.Height);
    let target = dimensions(size, source.dpi)?;
    let density = (
        f64::from(target.0) * 96. / f64::from(size.0),
        f64::from(target.1) * 96. / f64::from(size.1),
    );
    let mut page = Some(page);
    let blocks = bitmap_export::copy(
        wic,
        target,
        orientation,
        Some(density),
        cancelled,
        &mut |y, count| {
            if !source.current() {
                return None;
            }
            let pixels = render_band(
                &page.as_ref()?.0,
                size,
                target,
                (y, count),
                wic,
                cancelled,
                source.transparent,
            )?;
            // Release native page caches before allocating the full clipboard DIB.
            if y + count == target.1 {
                page.take();
            }
            Some(pixels)
        },
    )?;
    if cancelled() || !source.current() {
        return None;
    }
    Some((blocks, orientation.size(target.0, target.1)))
}

#[cfg(test)]
mod tests;
