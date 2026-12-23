use super::*;
use crate::app::{
    image_ops::tests::reference,
    psd::stream_tests::{fixture, Sample},
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        crate::icon_work::clear_thread_cache();
        unsafe {
            CoUninitialize();
        }
    }
}
fn sample() -> Sample {
    // White-matted PSD channels for red, half-transparent green, transparent,
    // blue, quarter-transparent white and yellow. Composite Alpha is separate.
    Sample::new(&fixture(
        3,
        3,
        2,
        &[
            vec![255, 127, 255, 0, 255, 255],
            vec![0, 255, 255, 0, 255, 255],
            vec![0, 127, 255, 255, 255, 0],
            vec![255, 128, 0, 255, 64, 255],
        ],
        true,
        true,
        &[],
    ))
}
unsafe fn bytes(block: &ClipBlock) -> Vec<u8> {
    let lock = Locked::new(block).unwrap();
    std::slice::from_raw_parts(lock.ptr, GlobalSize(block.mem)).to_vec()
}
fn spool_files() -> Vec<std::ffi::OsString> {
    let prefix = format!("Nock-Image-{}-", std::process::id());
    let mut paths: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.file_name())
        .collect();
    paths.sort();
    paths
}
#[test]
#[ignore = "Windows WIC and owned memory blocks; checks PNG/DIBV5 without writing clipboard"]
fn psd_copy_preserves_full_pixels_alpha_and_all_eight_orientations() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Com;
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let file = sample();
    let doc = file.doc();
    let colors: [[u8; 4]; 6] = [
        [0, 0, 255, 255],
        [0, 255, 0, 128],
        [0, 0, 0, 0],
        [255, 0, 0, 255],
        [255, 255, 255, 64],
        [0, 255, 255, 255],
    ];
    let before = spool_files();
    for turns in 0..4 {
        for mirror in [false, true] {
            let blocks = copy(&doc, &g.wic, Orientation { turns, mirror }, &|| false).unwrap();
            assert_eq!(blocks.0.len(), 3);
            let expected = reference(turns, mirror);
            let (w, h) = (expected[0].len(), expected.len());
            let expected: Vec<_> = expected
                .into_iter()
                .flatten()
                .flat_map(|i| colors[i])
                .collect();
            unsafe {
                let png = bytes(&blocks.0[0]);
                let stream = windows::Win32::UI::Shell::SHCreateMemStream(Some(&png)).unwrap();
                let frame = g
                    .wic
                    .CreateDecoderFromStream(
                        &stream,
                        std::ptr::null(),
                        WICDecodeMetadataCacheOnDemand,
                    )
                    .unwrap()
                    .GetFrame(0)
                    .unwrap();
                let (mut pw, mut ph) = (0, 0);
                frame.GetSize(&mut pw, &mut ph).unwrap();
                assert_eq!((pw, ph), (w as u32, h as u32));
                let converter = g.wic.CreateFormatConverter().unwrap();
                converter
                    .Initialize(
                        &frame,
                        &GUID_WICPixelFormat32bppBGRA,
                        WICBitmapDitherTypeNone,
                        None,
                        0.,
                        WICBitmapPaletteTypeCustom,
                    )
                    .unwrap();
                let mut pixels = vec![0; w * h * 4];
                converter
                    .CopyPixels(std::ptr::null(), pw * 4, &mut pixels)
                    .unwrap();
                assert_eq!(pixels, expected);
                let dib = bytes(blocks.0.last().unwrap());
                assert_eq!(&dib[..4], &124u32.to_le_bytes());
                assert_eq!(&dib[4..8], &(w as u32).to_le_bytes());
                assert_eq!(&dib[8..12], &(h as u32).to_le_bytes());
                assert_eq!(&dib[52..56], &0xff000000u32.to_le_bytes());
                let rows: Vec<_> = dib[124..124 + w * h * 4]
                    .chunks(w * 4)
                    .rev()
                    .flatten()
                    .copied()
                    .collect();
                assert_eq!(rows, expected);
            }
        }
    }
    assert_eq!(spool_files(), before);
}
#[test]
#[ignore = "Windows WIC owned buffers; cancellation leaves clipboard untouched and removes temporary spool"]
fn psd_copy_cancellation_releases_spool_and_prepared_blocks_at_each_phase() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Com;
    let g = crate::gfx::Gfx::new(16, 16, 1.).unwrap();
    let file = sample();
    let doc = file.doc();
    let before = spool_files();
    let count = std::cell::Cell::new(0);
    drop(
        copy(&doc, &g.wic, Orientation::default(), &|| {
            count.set(count.get() + 1);
            false
        })
        .unwrap(),
    );
    let total = count.get();
    assert!(total > 5);
    for cut in [0, total / 2, total - 1] {
        let count = std::cell::Cell::new(0);
        assert!(copy(&doc, &g.wic, Orientation::default(), &|| {
            count.set(count.get() + 1);
            count.get() > cut
        })
        .is_none());
        assert_eq!(spool_files(), before);
    }
}

#[test]
#[ignore = "Requires NOCK_PSD_ICC_TEST_FILE: a read-only CMYK PSD with an embedded ICC profile"]
fn psd_copy_dispatcher_allows_nested_icc_conversion_without_cache_borrow() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Com;
    let path = std::env::var_os("NOCK_PSD_ICC_TEST_FILE").expect("CMYK ICC fixture path");
    let doc = Document::open(std::path::Path::new(&path)).unwrap();
    let (w, h) = (doc.width, doc.height);
    let before = crate::app::image_ops::context();
    let spool_before = spool_files();
    let reply = crate::app::image_ops::prepare(crate::app::image_ops::CopyRequest {
        source: crate::app::image_ops::CopySource::Psd(doc),
        orientation: Orientation {
            turns: 3,
            mirror: true,
        },
        sequence: before.0,
        foreground: before.1,
    });
    assert!(reply.current(before.0, before.1));
    assert!(reply.image.is_none());
    let blocks = reply
        .prepared
        .expect("full-size ICC conversion through actual copy dispatcher");
    unsafe {
        let dib = bytes(blocks.0.last().unwrap());
        assert_eq!(&dib[4..8], &h.to_le_bytes());
        assert_eq!(&dib[8..12], &w.to_le_bytes());
    }
    drop(blocks);
    assert_eq!(crate::app::image_ops::context().0, before.0);
    assert_eq!(spool_files(), spool_before);
}
