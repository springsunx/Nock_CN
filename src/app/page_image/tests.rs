use super::*;
use crate::app::{
    bitmap_export::Locked,
    image_ops::{self, CopyRequest, CopySource},
};
use windows::Win32::System::{Com::*, Memory::GlobalSize};

struct Com;
impl Com {
    fn new() -> Self {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        Self
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        crate::icon_work::clear_thread_cache();
        unsafe {
            CoUninitialize();
        }
    }
}
struct Fixture(std::path::PathBuf);
impl Fixture {
    fn new() -> Self {
        Self::with_extension("ai")
    }
    fn with_extension(extension: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "Nock-Page-Test-{}-{:?}.{extension}",
            std::process::id(),
            unsafe { CoCreateGuid().unwrap() }
        ));
        std::fs::write(&path, fixture()).unwrap();
        Self(path)
    }
    fn pdf(&self) -> crate::app::pdf::Pdf {
        crate::app::pdf::Pdf::open(self.0.to_str().unwrap()).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn fixture() -> Vec<u8> {
    let drawing="q 1 0 0 rg 3 3 47 31 re f 0 0 1 rg 153 98 51 34 re f /G1 gs 0 1 0 rg 80 42 48 61 re f 0 0 0 RG 0.7 w 0 0 m 216 144 l S Q";
    let objects=[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 216 144] /Resources << /ExtGState << /G1 6 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 144 216] /Resources << /ExtGState << /G1 6 0 R >> >> /Contents 5 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{}\nendstream",drawing.len(),drawing),
        "<< /Type /ExtGState /ca 0.5 /CA 0.5 >>".into(),
    ];
    encode_pdf(&objects)
}
fn encode_pdf(objects: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{}\nendobj\n", i + 1, obj).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes());
    for offset in &offsets[1..] {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            offsets.len(),
            xref
        )
        .as_bytes(),
    );
    out
}
unsafe fn block_bytes(block: &crate::app::capture::ClipBlock) -> Vec<u8> {
    let lock = Locked::new(block).unwrap();
    std::slice::from_raw_parts(lock.ptr, GlobalSize(block.mem)).to_vec()
}
fn png_pixels(wic: &IWICImagingFactory, bytes: &[u8]) -> ((u32, u32), Vec<u8>, (f64, f64)) {
    unsafe {
        let stream = windows::Win32::UI::Shell::SHCreateMemStream(Some(bytes)).unwrap();
        let frame = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .unwrap()
            .GetFrame(0)
            .unwrap();
        let (mut w, mut h, mut dx, mut dy) = (0, 0, 0., 0.);
        frame.GetSize(&mut w, &mut h).unwrap();
        frame.GetResolution(&mut dx, &mut dy).unwrap();
        let cv = wic.CreateFormatConverter().unwrap();
        cv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.,
            WICBitmapPaletteTypeCustom,
        )
        .unwrap();
        let mut pixels = vec![0; w as usize * h as usize * 4];
        cv.CopyPixels(std::ptr::null(), w * 4, &mut pixels).unwrap();
        ((w, h), pixels, (dx, dy))
    }
}
fn reference(pixels: &[u8], mut w: usize, mut h: usize, turns: u8, mirror: bool) -> Vec<u8> {
    let mut rows: Vec<Vec<[u8; 4]>> = pixels
        .chunks(w * 4)
        .map(|r| r.chunks(4).map(|p| p.try_into().unwrap()).collect())
        .collect();
    if mirror {
        for row in &mut rows {
            row.reverse();
        }
    }
    for _ in 0..turns {
        rows = (0..w)
            .map(|x| (0..h).rev().map(|y| rows[y][x]).collect())
            .collect();
        std::mem::swap(&mut w, &mut h);
    }
    rows.into_iter().flatten().flatten().collect()
}
#[test]
fn ai_copy_dpi_and_size_limits_cover_large_and_extreme_artboards() {
    assert_eq!(valid_dpi(0), 150);
    assert_eq!(valid_dpi(601), 150);
    assert_eq!(dimensions((288., 192.), 150), Some((450, 300)));
    assert_eq!(dimensions((288., 192.), 300), Some((900, 600)));
    for size in [
        (100000., 100000.),
        (1., 100000.),
        (100000., 1.),
        (800., 200000.),
        (1000., 1000.),
    ] {
        for dpi in [72, 96, 150, 200, 300, 600] {
            let (w, h) = dimensions(size, dpi).unwrap();
            assert!(
                w > 0 && h > 0 && w.max(h) <= 6000 && u64::from(w) * u64::from(h) <= 12_000_000
            );
        }
    }
    for size in [(0., 1.), (f32::NAN, 100.), (1., f32::INFINITY), (-1., 1.)] {
        assert!(dimensions(size, 150).is_none());
    }
}
#[test]
#[ignore = "Windows PDF/WIC; verifies native transparency, tiled seams, eight orientations and PNG/DIBV5 without clipboard writes"]
fn ai_copy_matches_native_page_pixels_transparency_and_all_orientations() {
    let _com = Com::new();
    let file = Fixture::new();
    let pdf = file.pdf();
    let source = pdf.copy_source(150).unwrap();
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let page = source.document.GetPage(0).unwrap();
    let size = page.Size().unwrap();
    let size = (size.Width, size.Height);
    let target = dimensions(size, 150).unwrap();
    assert_eq!(target, (450, 300));
    let full = render_band(&page, size, target, (0, target.1), &g.wic, &|| false, true).unwrap();
    assert!(full.chunks(4).any(|p| p[3] == 0));
    assert!(full.chunks(4).any(|p| p[3] > 100 && p[3] < 150));
    let mut tiled = vec![];
    for y in (0..target.1).step_by(17) {
        tiled.extend(
            render_band(
                &page,
                size,
                target,
                (y, 17.min(target.1 - y)),
                &g.wic,
                &|| false,
                true,
            )
            .unwrap(),
        );
    }
    assert_eq!(tiled, full, "band boundaries must not introduce seams");
    let before = image_ops::context();
    for turns in 0..4 {
        for mirror in [false, true] {
            let reply = image_ops::prepare(CopyRequest {
                source: CopySource::Document(source.clone()),
                orientation: Orientation { turns, mirror },
                sequence: before.0,
                foreground: before.1,
            });
            let size = if turns % 2 == 0 {
                target
            } else {
                (target.1, target.0)
            };
            assert_eq!(reply.dimensions, Some(size));
            let blocks = reply.prepared.unwrap();
            let png = unsafe { block_bytes(&blocks.0[0]) };
            let (decoded, pixels, density) = png_pixels(&g.wic, &png);
            assert_eq!(decoded, size);
            assert!((density.0 - 150.).abs() < 0.1 && (density.1 - 150.).abs() < 0.1);
            let expected = reference(&full, target.0 as usize, target.1 as usize, turns, mirror);
            assert_eq!(pixels, expected);
            let dib = unsafe { block_bytes(blocks.0.last().unwrap()) };
            assert_eq!(&dib[4..8], &size.0.to_le_bytes());
            assert_eq!(&dib[8..12], &size.1.to_le_bytes());
            let pixels: Vec<_> = dib[124..124 + size.0 as usize * size.1 as usize * 4]
                .chunks(size.0 as usize * 4)
                .rev()
                .flatten()
                .copied()
                .collect();
            assert_eq!(pixels, expected);
        }
    }
    assert_eq!(image_ops::context().0, before.0);
}

#[test]
#[ignore = "Windows PDF/WIC; PDF white paper, band seams, eight transforms and lossless clipboard formats without clipboard writes"]
fn pdf_copy_preserves_white_paper_content_and_all_eight_orientations() {
    let _com = Com::new();
    let file = Fixture::with_extension("pdf");
    let pdf = file.pdf();
    assert!(pdf.supports_image_ops());
    let source = pdf.copy_source(150).unwrap();
    assert!(!source.transparent);
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let page = source.document.GetPage(0).unwrap();
    let s = page.Size().unwrap();
    let logical = (s.Width, s.Height);
    let target = dimensions(logical, 150).unwrap();
    let full = render_band(
        &page,
        logical,
        target,
        (0, target.1),
        &g.wic,
        &|| false,
        false,
    )
    .unwrap();
    assert!(full.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    assert!(full.as_chunks::<4>().0.contains(&[255, 255, 255, 255]));
    assert!(full.as_chunks::<4>().0.contains(&[0, 0, 255, 255]));
    let mut tiled = Vec::new();
    for y in (0..target.1).step_by(17) {
        tiled.extend(
            render_band(
                &page,
                logical,
                target,
                (y, 17.min(target.1 - y)),
                &g.wic,
                &|| false,
                false,
            )
            .unwrap(),
        );
    }
    assert!(
        tiled == full,
        "PDF band seams differ from full-page white render"
    );
    page.Close().unwrap();
    let before = image_ops::context();
    for turns in 0..4 {
        for mirror in [false, true] {
            let reply = image_ops::prepare(CopyRequest {
                source: CopySource::Document(source.clone()),
                orientation: Orientation { turns, mirror },
                sequence: before.0,
                foreground: before.1,
            });
            let expected_size = if turns % 2 == 0 {
                target
            } else {
                (target.1, target.0)
            };
            assert_eq!(reply.dimensions, Some(expected_size));
            let blocks = reply.prepared.unwrap();
            let png = unsafe { block_bytes(&blocks.0[0]) };
            let (size, pixels, density) = png_pixels(&g.wic, &png);
            let expected = reference(&full, target.0 as usize, target.1 as usize, turns, mirror);
            assert_eq!(size, expected_size);
            assert!(pixels == expected, "PDF PNG orientation {turns}/{mirror}");
            assert!((density.0 - 150.).abs() < 0.1 && (density.1 - 150.).abs() < 0.1);
            let dib = unsafe { block_bytes(blocks.0.last().unwrap()) };
            assert_eq!(&dib[4..8], &size.0.to_le_bytes());
            assert_eq!(&dib[8..12], &size.1.to_le_bytes());
            let decoded: Vec<_> = dib[124..124 + size.0 as usize * size.1 as usize * 4]
                .chunks(size.0 as usize * 4)
                .rev()
                .flatten()
                .copied()
                .collect();
            assert!(
                decoded == expected,
                "PDF DIBV5 orientation {turns}/{mirror}"
            );
        }
    }
    assert_eq!(image_ops::context().0, before.0);
}

fn scanned_pdf() -> Vec<u8> {
    let draw = "q 288 0 0 216 0 0 cm /Im1 Do Q";
    let pixels = "FF000000FF000000FFFFFFFFFF000000FF000000FFFFFFFFFF000000FF000000FFFFFFFF>";
    encode_pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 288 216] /Rotate 90 /Resources << /XObject << /Im1 5 0 R >> >> /Contents 4 0 R >>".into(),
        format!("<< /Length {} >>\nstream\n{draw}\nendstream",draw.len()),
        format!("<< /Type /XObject /Subtype /Image /Width 4 /Height 3 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /ASCIIHexDecode /Length {} >>\nstream\n{pixels}\nendstream",pixels.len()),
    ])
}
#[test]
#[ignore = "Windows PDF/WIC; shared DPI and scanned rotated pages identified by content without clipboard writes"]
fn pdf_scanned_pages_use_shared_dpi_and_content_detection() {
    let _com = Com::new();
    let wic: IWICImagingFactory = unsafe {
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).unwrap()
    };
    for extension in ["pdf", "data"] {
        let file = Fixture::with_extension(extension);
        std::fs::write(&file.0, scanned_pdf()).unwrap();
        let data = crate::app::viewer::FileData::read(file.0.to_str().unwrap());
        assert!(data.pdf);
        let pdf = data.document.unwrap();
        assert_eq!((pdf.size.0 as u32, pdf.size.1 as u32), (288, 384));
        for dpi in [96, 150, 300] {
            let source = pdf.copy_source(dpi).unwrap();
            assert_eq!(source.dpi, dpi);
            assert!(!source.transparent);
            let target = dimensions(pdf.size, dpi).unwrap();
            let (blocks, size) = copy(
                &source,
                &wic,
                Orientation {
                    turns: 1,
                    mirror: true,
                },
                &|| false,
            )
            .unwrap();
            assert_eq!(size, (target.1, target.0));
            let png = unsafe { block_bytes(&blocks.0[0]) };
            let (decoded, pixels, _) = png_pixels(&wic, &png);
            assert_eq!(decoded, size);
            assert!(pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[2] > 200 && p[0] < 50 && p[1] < 50),
                "scanned image content missing"
            );
        }
    }
}

#[test]
#[ignore = "Windows PDF/WIC; PDF cancellation and file changes keep the clipboard intact"]
fn pdf_copy_cancels_and_rejects_changed_source_files() {
    let _com = Com::new();
    let file = Fixture::with_extension("pdf");
    let pdf = file.pdf();
    let source = pdf.copy_source(300).unwrap();
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let before = image_ops::context();
    let count = std::cell::Cell::new(0);
    assert!(copy(&source, &g.wic, Orientation::default(), &|| {
        count.set(count.get() + 1);
        count.get() > 4
    })
    .is_none());
    {
        use std::io::Write;
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&file.0)
            .unwrap();
        writer.write_all(b"%PDF-1.5").unwrap();
        writer.sync_all().unwrap();
    }
    assert!(copy(&source, &g.wic, Orientation::default(), &|| false).is_none());
    assert_eq!(image_ops::context().0, before.0);
}
#[test]
#[ignore = "Windows PDF/WIC; cancellation and source-change protection without clipboard writes"]
fn ai_copy_cancels_and_rejects_changed_source_files() {
    let _com = Com::new();
    let file = Fixture::new();
    let pdf = file.pdf();
    let source = pdf.copy_source(300).unwrap();
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let count = std::cell::Cell::new(0);
    assert!(copy(&source, &g.wic, Orientation::default(), &|| {
        count.set(count.get() + 1);
        count.get() > 4
    })
    .is_none());
    // Windows maps an open PDF and prevents truncation. An in-place save still
    // changes its timestamp and must invalidate the captured source snapshot.
    {
        use std::io::Write;
        let mut writer = std::fs::OpenOptions::new()
            .write(true)
            .open(&file.0)
            .unwrap();
        writer.write_all(b"%PDF-1.5").unwrap();
        writer.sync_all().unwrap();
    }
    assert!(copy(&source, &g.wic, Orientation::default(), &|| false).is_none());
}

#[test]
#[ignore = "Optional read-only AI sample via NOCK_AI_TEST_FILE"]
fn ai_real_file_copy_preserves_native_geometry_without_tile_seams() {
    let _com = Com::new();
    let path = std::env::var("NOCK_AI_TEST_FILE").unwrap();
    let started = Instant::now();
    let pdf = crate::app::pdf::Pdf::open(&path).expect("PDF-compatible AI");
    let open_ms = started.elapsed().as_secs_f64() * 1000.;
    let source = pdf.copy_source(150).unwrap();
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let started = Instant::now();
    let (blocks, size) = copy(
        &source,
        &g.wic,
        Orientation {
            turns: 1,
            mirror: true,
        },
        &|| false,
    )
    .unwrap();
    println!(
        "AI copy {}x{}, page count {}, open {:.1} ms, copy {:.1} ms",
        size.0,
        size.1,
        pdf.pages,
        open_ms,
        started.elapsed().as_secs_f64() * 1000.
    );
    assert!(size.0.max(size.1) <= 6000 && u64::from(size.0) * u64::from(size.1) <= 12_000_000);
    let page = source.document.GetPage(source.page).unwrap();
    let s = page.Size().unwrap();
    let logical = (s.Width, s.Height);
    let target = dimensions(logical, 150).unwrap();
    let full = render_band(
        &page,
        logical,
        target,
        (0, target.1),
        &g.wic,
        &|| false,
        true,
    )
    .unwrap();
    page.Close().unwrap();
    let png = unsafe { block_bytes(&blocks.0[0]) };
    let (actual, pixels, _) = png_pixels(&g.wic, &png);
    assert_eq!(actual, size);
    let expected = reference(&full, target.0 as usize, target.1 as usize, 1, true);
    let changed = pixels.iter().zip(&expected).filter(|(a, b)| a != b).count();
    let maximum = pixels
        .iter()
        .zip(&expected)
        .map(|(&a, &b)| a.abs_diff(b))
        .max()
        .unwrap();
    if let Some(dir) = std::env::var_os("NOCK_AI_PIXEL_REPORT") {
        std::fs::write(std::path::Path::new(&dir).join("actual.bgra"), &pixels).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("expected.bgra"), &expected).unwrap();
        std::fs::write(
            std::path::Path::new(&dir).join("size.txt"),
            format!("{} {}", size.0, size.1),
        )
        .unwrap();
    }
    // The system PDF rasterizer can quantize a few vector antialiasing pixels
    // differently for a cropped render. Check geometry and every actual seam;
    // do not require bit identity between different native render rectangles.
    let changed_pixels = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed_pixels<=pixels.len()/4/10_000 && maximum<=32,
        "native antialiasing difference too large: {changed_pixels} pixels, {changed} channels, max {maximum}");
    let rows = 8 * 1024 * 1024 / (target.0 * 4);
    for y in (rows..target.1).step_by(rows as usize) {
        // A right turn after a horizontal flip maps the source row seam to x.
        let x = target.1 - y;
        for py in 0..size.1 {
            for px in x.saturating_sub(2)..=(x + 2).min(size.0 - 1) {
                let at = (py as usize * size.0 as usize + px as usize) * 4;
                assert!(
                    pixels[at..at + 4] == expected[at..at + 4],
                    "native band seam mismatch at ({px},{py})"
                );
            }
        }
    }
    println!("Native reference: {changed_pixels} antialiased pixels differ, max channel difference {maximum}; all band seams exact");
    drop(blocks);
}
