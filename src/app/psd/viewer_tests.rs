use super::*;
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
#[test]
#[ignore = "isolated native preview; creates only temporary PSD test pixels, no clipboard or user configuration"]
fn psd_proxy_preserves_document_geometry_and_loads_original_viewport_after_zoom_and_pan() {
    let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(
        std::env::var_os("APPDATA"),
        Some(root.clone().into_os_string())
    );
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Com;
    let path = crate::app::psd::viewport_test_file(&root);
    let data = FileData::read(&path.to_string_lossy());
    assert_eq!(data.display_dimensions, Some((2000, 2000)));
    assert_eq!(
        data.raster.as_ref().map(|r| (r.width, r.height)),
        Some((1536, 1536))
    );
    let mut view = Viewer::from_file(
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
    .unwrap();
    assert_eq!(view.document_dimensions(), (2000, 2000));
    assert_eq!(view.image_dimensions(), Some((1536, 1536)));
    let (w, h) = view.dims();
    view.magnify(w / 2., h / 2., None);
    assert_eq!((view.dest.w * view.dpi).round() as u32, 2000);
    assert_eq!((view.pixel_dest().w * view.dpi).round() as u32, 2000);
    assert_eq!((view.pixel_dest().h * view.dpi).round() as u32, 2000);
    let _ = view.paint();
    assert!(view.psd.as_ref().unwrap().pending());
    let wait = |view: &mut Viewer| {
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while view.poll_render() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(view.psd.as_ref().unwrap().has_detail());
        assert!(!view.psd.as_ref().unwrap().failed());
    };
    wait(&mut view);
    for turns in 0..4 {
        for mirror in [false, true] {
            view.orientation = Orientation { turns, mirror };
            view.actual_size = true;
            view.layout();
            let _ = view.paint();
            wait(&mut view);
            let dest = view.pixel_dest();
            let ox = (-dest.x * view.dpi).round() as u32;
            let oy = (-dest.y * view.dpi).round() as u32;
            let (x0, y0) = view.orientation.source_point(ox, oy, 2000, 2000);
            let (x1, y1) = view.orientation.source_point(
                ox + view.size.0 as u32 - 1,
                oy + view.size.1 as u32 - 1,
                2000,
                2000,
            );
            let region = view.psd.as_ref().unwrap().cached_region().unwrap();
            assert!(region.x.abs_diff(x0.min(x1)) <= 1 && region.y.abs_diff(y0.min(y1)) <= 1);
            assert!(
                region.w.abs_diff(x0.abs_diff(x1) + 1) <= 1
                    && region.h.abs_diff(y0.abs_diff(y1) + 1) <= 1
            );
        }
    }
    view.dest.x -= 37.;
    view.dest.y -= 51.;
    let _ = view.paint();
    wait(&mut view);
    assert!(view.bitmap_px.0 <= 1536 && view.bitmap_px.1 <= 1536);
    view.magnify(w / 2., h / 2., None);
    let _ = view.paint();
    assert!(!view.psd.as_ref().unwrap().pending());
    assert!(!view.psd.as_ref().unwrap().has_detail());
    drop(view);
}

#[test]
#[ignore = "isolated native PSD viewer and owned clipboard blocks; does not publish clipboard data"]
fn psd_image_focus_keys_caption_and_async_copy_use_full_document() {
    use crate::app::psd::stream_tests::{fixture, Sample};
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let _com = Com;
    let file = Sample::new(&fixture(
        3,
        3,
        2,
        &[
            vec![255, 0, 0, 0, 255, 255],
            vec![0, 255, 0, 0, 255, 255],
            vec![0, 0, 255, 255, 255, 0],
        ],
        true,
        false,
        &[],
    ));
    struct Owner(HWND);
    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    let owner = Owner(unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            -32000,
            -32000,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    });
    let data = FileData::read(&file.0.to_string_lossy());
    let mut view = Viewer::from_file(
        owner.0,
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
    .unwrap();
    assert!(view.editable_image());
    view.set_image_focus(true);
    assert!(view.image_focused());
    assert!(view.image_key(ImageKey::Right));
    assert_eq!(view.orientation.turns, 1);
    assert!(view.image_caption().contains("2 × 3"));
    assert!(view.image_key(ImageKey::Fit));
    assert!(view.actual_size);
    assert_eq!(view.pixel_dest().w * view.dpi, 2.);
    assert!(view.image_key(ImageKey::Fit));
    assert!(!view.actual_size);
    for key in [ImageKey::Horizontal, ImageKey::Horizontal, ImageKey::Left] {
        assert!(view.image_key(key));
    }
    assert_eq!(view.orientation, Orientation::default());
    let sequence = image_ops::context().0;
    assert!(view.image_key(ImageKey::Right));
    assert!(view.image_key(ImageKey::Copy));
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    let reply = loop {
        if let Some(reply) = view.copier.as_mut().unwrap().poll() {
            break reply;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    let blocks = reply.prepared.unwrap();
    let dib = blocks.0.iter().find(|b| b.format == 17).unwrap();
    unsafe {
        use windows::Win32::System::Memory::*;
        let p = GlobalLock(dib.mem).cast::<u8>();
        assert!(!p.is_null());
        let header = std::slice::from_raw_parts(p, 124);
        assert_eq!(&header[4..8], &2u32.to_le_bytes());
        assert_eq!(&header[8..12], &3u32.to_le_bytes());
        let _ = GlobalUnlock(dib.mem);
    }
    assert_eq!(image_ops::context().0, sequence);
}
