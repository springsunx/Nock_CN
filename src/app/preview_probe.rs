//! Opt-in measurement entry. Runs before Nock's normal startup, never touches
//! user configuration, clipboard, global keys, or the single-instance mutex.
use super::{
    viewer::{FileData, Viewer},
    *,
};
use windows::Win32::System::Com::*;
use windows::Win32::UI::HiDpi::*;

#[repr(C)]
#[derive(Default)]
struct Memory {
    size: u32,
    faults: u32,
    peak_working: usize,
    working: usize,
    peak_paged_pool: usize,
    paged_pool: usize,
    peak_nonpaged_pool: usize,
    nonpaged_pool: usize,
    pagefile: usize,
    peak_pagefile: usize,
    private: usize,
}
#[link(name = "kernel32")]
extern "system" {
    fn K32GetProcessMemoryInfo(process: isize, memory: *mut Memory, size: u32) -> i32;
}
fn memory() -> Memory {
    let mut result = Memory {
        size: std::mem::size_of::<Memory>() as u32,
        ..Default::default()
    };
    unsafe {
        K32GetProcessMemoryInfo(-1, &mut result, std::mem::size_of::<Memory>() as u32);
    }
    result
}
fn quoted(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
    )
}
pub(crate) fn entry() -> Option<windows::core::Result<()>> {
    let args: Vec<_> = std::env::args_os().collect();
    if args
        .get(1)
        .is_some_and(|arg| arg == "--ai-copy-probe" || arg == "--pdf-copy-probe")
    {
        return Some(ai_copy_probe(&args));
    }
    #[cfg(feature = "psd-preview")]
    if args.get(1).is_some_and(|arg| arg == "--psd-copy-probe") {
        return Some(copy_probe(&args));
    }
    #[cfg(feature = "psd-preview")]
    if args.get(1).is_some_and(|arg| arg == "--psd-region-probe") {
        return Some(region_probe(&args));
    }
    if args.get(1).is_none_or(|arg| arg != "--preview-probe") {
        return None;
    }
    Some(run(&args))
}
#[cfg(feature = "psd-preview")]
fn copy_probe(args: &[std::ffi::OsString]) -> windows::core::Result<()> {
    use windows::Win32::System::Memory::*;
    if args.len() < 6 {
        return Err(windows::core::Error::from(E_INVALIDARG));
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let turns = args[4].to_string_lossy().parse::<u8>().unwrap_or(0) % 4;
    let mirror = args[5] == "1";
    let base = memory();
    let start = Instant::now();
    let doc = super::psd::Document::open(Path::new(&args[2]))
        .map_err(|_| windows::core::Error::from(E_FAIL))?;
    let wic = crate::icon_work::with_gfx(|g| g.wic.clone());
    let blocks = wic.and_then(|wic| {
        super::psd::copy(
            &doc,
            &wic,
            super::image_ops::Orientation { turns, mirror },
            &|| false,
        )
    });
    let elapsed = start.elapsed().as_secs_f64() * 1000.;
    let peak = memory();
    let mut width = 0;
    let mut height = 0;
    let mut dib_bytes = 0;
    let mut png_bytes = 0;
    if let Some(blocks) = &blocks {
        unsafe {
            for block in &blocks.0 {
                let len = GlobalSize(block.mem);
                let p = GlobalLock(block.mem).cast::<u8>();
                if p.is_null() {
                    return Err(windows::core::Error::from(E_FAIL));
                }
                if block.format == 17 {
                    let header = std::slice::from_raw_parts(p, 124);
                    width = u32::from_le_bytes(header[4..8].try_into().unwrap());
                    height = u32::from_le_bytes(header[8..12].try_into().unwrap());
                    dib_bytes = len;
                } else if png_bytes == 0 {
                    png_bytes = len;
                    if let Some(path) = args.get(6) {
                        std::fs::write(path, std::slice::from_raw_parts(p, len))
                            .map_err(|_| windows::core::Error::from(E_FAIL))?;
                    }
                }
                let _ = GlobalUnlock(block.mem);
            }
        }
    }
    let success = blocks.is_some();
    drop(blocks);
    drop(doc);
    crate::icon_work::clear_thread_cache();
    let closed = memory();
    let report=format!("{{\"success\":{success},\"width\":{width},\"height\":{height},\"elapsed_ms\":{elapsed:.3},\"baseline_working_bytes\":{},\"peak_working_bytes\":{},\"peak_private_bytes\":{},\"closed_private_bytes\":{},\"dib_bytes\":{dib_bytes},\"png_bytes\":{png_bytes}}}",base.working,peak.peak_working,peak.peak_pagefile,closed.private);
    std::fs::write(&args[3], report).map_err(|_| windows::core::Error::from(E_FAIL))?;
    unsafe {
        CoUninitialize();
    }
    Ok(())
}
#[cfg(feature = "psd-preview")]
fn region_probe(args: &[std::ffi::OsString]) -> windows::core::Result<()> {
    if args.len() < 8 {
        return Err(windows::core::Error::from(E_INVALIDARG));
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let numbers: Option<Vec<u32>> = args[4..8]
        .iter()
        .map(|v| v.to_str()?.parse().ok())
        .collect();
    let Some(n) = numbers else {
        return Err(windows::core::Error::from(E_INVALIDARG));
    };
    let start = Instant::now();
    let base = memory();
    let result = super::psd::Document::open(Path::new(&args[2])).and_then(|d| {
        d.render(
            super::psd::Region {
                x: n[0],
                y: n[1],
                w: n[2],
                h: n[3],
            },
            2048,
            || false,
        )
    });
    let elapsed = start.elapsed().as_secs_f64() * 1000.;
    let peak = memory();
    let (success, width, height, error) = match result {
        Ok(image) => {
            if let Some(path) = args.get(8) {
                std::fs::write(path, &image.pixels)
                    .map_err(|_| windows::core::Error::from(E_FAIL))?;
            }
            (true, image.width, image.height, "")
        }
        Err(error) => (false, 0, 0, error),
    };
    let report=format!("{{\"success\":{success},\"width\":{width},\"height\":{height},\"elapsed_ms\":{elapsed:.3},\"baseline_working_bytes\":{},\"peak_working_bytes\":{},\"peak_private_bytes\":{},\"error\":{}}}",base.working,peak.peak_working,peak.peak_pagefile,quoted(error));
    std::fs::write(&args[3], report).map_err(|_| windows::core::Error::from(E_FAIL))?;
    crate::icon_work::clear_thread_cache();
    unsafe {
        CoUninitialize();
    }
    Ok(())
}
fn run(args: &[std::ffi::OsString]) -> windows::core::Result<()> {
    if args.len() < 4 {
        return Err(windows::core::Error::from(E_INVALIDARG));
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let input = args[2].to_string_lossy();
    let base = memory();
    let start = Instant::now();
    let data = FileData::read(&input);
    let load_ms = start.elapsed().as_secs_f64() * 1000.;
    let prepared = data.raster.is_some();
    let (raster_width, raster_height) = data
        .raster
        .as_ref()
        .map(|r| (r.width, r.height))
        .unwrap_or_default();
    let (width, height) = data.display_dimensions.unwrap_or_default();
    let error = if prepared {
        String::new()
    } else {
        data.lines.join("; ")
    };
    let title = data.title.clone();
    // Optional pixel dump is outside the measured open interval.
    if let (Some(path), Some(raster)) = (args.get(4), &data.raster) {
        if std::fs::write(path, &raster.pixels).is_err() {
            return Err(windows::core::Error::from(E_FAIL));
        }
    }
    let before_view = Instant::now();
    let mut view = if prepared {
        Viewer::from_file(
            HWND::default(),
            RECT {
                left: -32000,
                top: -32000,
                right: -30080,
                bottom: -30920,
            },
            data,
            false,
            (1, 1),
            None,
        )
    } else {
        None
    };
    let view_ms = before_view.elapsed().as_secs_f64() * 1000.;
    let mut detail_ms = 0.;
    let mut detail_ok = true;
    #[cfg(feature = "psd-preview")]
    if args.get(5).is_some_and(|arg| arg == "--zoom-check") {
        let start = Instant::now();
        detail_ok = view.as_mut().is_some_and(|v| v.probe_original_viewport());
        detail_ms = start.elapsed().as_secs_f64() * 1000.;
    }
    let peak = memory();
    let shown = prepared
        && view.as_ref().is_some_and(|view| {
            view.has_image()
                && view.image_dimensions() == Some((raster_width, raster_height))
                && view.document_dimensions() == (width, height)
        });
    drop(view);
    crate::icon_work::clear_thread_cache();
    let closed = memory();
    let report = format!(concat!("{{\"success\":{},\"width\":{},\"height\":{},\"raster_width\":{},\"raster_height\":{},\"load_ms\":{:.3},\"view_ms\":{:.3},\"open_ms\":{:.3},",
        "\"baseline_working_bytes\":{},\"baseline_private_bytes\":{},\"peak_working_bytes\":{},\"peak_private_bytes\":{},\"retained_private_bytes\":{},\"closed_private_bytes\":{},\"title\":{},\"error\":{},\"detail_ok\":{},\"detail_ms\":{:.3}}}"),
        shown,width,height,raster_width,raster_height,load_ms,view_ms,load_ms+view_ms,base.working,base.private,peak.peak_working,peak.peak_pagefile,peak.private,closed.private,quoted(&title),quoted(&error),detail_ok,detail_ms);
    if std::fs::write(&args[3], report).is_err() {
        return Err(windows::core::Error::from(E_FAIL));
    }
    unsafe {
        CoUninitialize();
    }
    Ok(())
}

fn ai_copy_probe(args: &[std::ffi::OsString]) -> windows::core::Result<()> {
    use windows::Win32::System::Memory::*;
    if args.len() < 7 {
        return Err(windows::core::Error::from(E_INVALIDARG));
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    }
    let turns = args[5].to_string_lossy().parse::<u8>().unwrap_or(0) % 4;
    let mirror = args[6] == "1";
    let base = memory();
    let start = Instant::now();
    let doc = super::pdf::Pdf::open(&args[2].to_string_lossy())
        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let dpi = args[4].to_string_lossy().parse::<u16>().unwrap_or(150);
    let source = doc
        .copy_source(dpi)
        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    let wic = crate::icon_work::with_gfx(|g| g.wic.clone());
    let blocks = wic
        .and_then(|wic| {
            super::page_image::copy(
                &source,
                &wic,
                super::image_ops::Orientation { turns, mirror },
                &|| false,
            )
        })
        .map(|(blocks, _)| blocks);
    let elapsed = start.elapsed().as_secs_f64() * 1000.;
    let peak = memory();
    let mut width = 0;
    let mut height = 0;
    let mut dib_bytes = 0;
    let mut png_bytes = 0;
    if let Some(blocks) = &blocks {
        unsafe {
            for block in &blocks.0 {
                let len = GlobalSize(block.mem);
                let p = GlobalLock(block.mem).cast::<u8>();
                if p.is_null() {
                    return Err(windows::core::Error::from(E_FAIL));
                }
                if block.format == 17 {
                    let header = std::slice::from_raw_parts(p, 124);
                    width = u32::from_le_bytes(header[4..8].try_into().unwrap());
                    height = u32::from_le_bytes(header[8..12].try_into().unwrap());
                    dib_bytes = len;
                } else if png_bytes == 0 {
                    png_bytes = len;
                    if let Some(path) = args.get(7) {
                        std::fs::write(path, std::slice::from_raw_parts(p, len))
                            .map_err(|_| windows::core::Error::from(E_FAIL))?;
                    }
                }
                let _ = GlobalUnlock(block.mem);
            }
        }
    }
    let success = blocks.is_some();
    drop(blocks);
    drop(source);
    drop(doc);
    crate::icon_work::clear_thread_cache();
    let closed = memory();
    let report=format!("{{\"success\":{success},\"width\":{width},\"height\":{height},\"elapsed_ms\":{elapsed:.3},\"baseline_working_bytes\":{},\"peak_working_bytes\":{},\"peak_private_bytes\":{},\"closed_private_bytes\":{},\"dib_bytes\":{dib_bytes},\"png_bytes\":{png_bytes}}}",base.working,peak.peak_working,peak.peak_pagefile,closed.private);
    std::fs::write(&args[3], report).map_err(|_| windows::core::Error::from(E_FAIL))?;
    unsafe {
        CoUninitialize();
    }
    Ok(())
}
