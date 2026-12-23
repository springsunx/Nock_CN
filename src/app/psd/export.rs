//! PSD adapter for the shared bounded clipboard bitmap exporter.
use super::*;
use crate::app::{bitmap_export, capture::ClipboardBlocks, image_ops::Orientation};
#[cfg(test)]
use crate::app::{bitmap_export::Locked, capture::ClipBlock};
use windows::Win32::Graphics::Imaging::IWICImagingFactory;
#[cfg(test)]
use windows::Win32::{Graphics::Imaging::*, System::Memory::GlobalSize};
#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
pub(in crate::app) fn copy(
    doc: &Document,
    wic: &IWICImagingFactory,
    orientation: Orientation,
    cancelled: &dyn Fn() -> bool,
) -> Option<ClipboardBlocks> {
    bitmap_export::copy(
        wic,
        (doc.width, doc.height),
        orientation,
        None,
        cancelled,
        &mut |y, h| {
            let mut pixels = doc
                .render_exact(
                    Region {
                        x: 0,
                        y,
                        w: doc.width,
                        h,
                    },
                    cancelled,
                )
                .ok()?
                .pixels;
            // Preview stores premultiplied BGRA; clipboard PNG/DIBV5 use straight BGRA.
            for p in pixels.as_chunks_mut::<4>().0 {
                let a = u32::from(p[3]);
                if a == 0 {
                    p[..3].fill(0);
                } else if a != 255 {
                    for c in &mut p[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            Some(pixels)
        },
    )
}
