use super::*;
use image_ops::tests::{fixture, reference, COLORS};
use windows::Win32::System::Com::*;

fn view(owner: HWND, png: Vec<u8>) -> Viewer {
    let mut data = FileData {
        title: "图片操作测试".into(),
        image: Some(png),
        ..Default::default()
    };
    data.prepare();
    Viewer::from_file(
        owner,
        RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        },
        data,
        false,
        (1, 1),
        None,
    )
    .unwrap()
}

#[test]
#[ignore = "offscreen Windows drawing; compares preview pixels with all export orientations at two DPIs"]
fn native_orientation_preview_fit_cycle_and_source_pixels_stay_consistent() {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let g = Gfx::new(16, 16, 1.).unwrap();
    let png = fixture(&g.wic, 120, 80, false);
    for scale in [1., 1.5] {
        let mut v = view(HWND::default(), png.clone());
        v.gfx = Gfx::new(800, 600, scale).unwrap();
        v.dpi = scale;
        v.layout();
        let original_pixels = v.source.as_ref().unwrap().pixels().unwrap().pixels;
        let original_encoded = v.encoded.as_ref().unwrap().clone();
        for turns in 0..4 {
            for mirror in [false, true] {
                v.orientation = Orientation { turns, mirror };
                v.actual_size = false;
                v.layout();
                let fit = v.dest;
                assert!(v.image_key(ImageKey::Fit));
                assert!(v.actual_size);
                let (w, h) = v.orientation.size(120, 80);
                assert_eq!((v.dest.w * scale).round() as u32, w);
                assert_eq!((v.dest.h * scale).round() as u32, h);
                v.toggle_full();
                assert!(v.actual_size);
                assert_eq!((v.dest.w * scale).round() as u32, w);
                v.toggle_full();
                assert!(v.image_key(ImageKey::Fit));
                assert!(!v.actual_size);
                assert!((v.dest.w - fit.w).abs() < 1. && (v.dest.h - fit.h).abs() < 1.);
                assert_eq!(v.image_caption(), format!("图片操作测试    {w} × {h}"));
                v.visible = false;
                v.paint().unwrap();
                let (stride, _, pixels) = v.gfx.snapshot();
                let rows = reference(turns, mirror);
                for (y, row) in rows.iter().enumerate() {
                    for (x, index) in row.iter().enumerate() {
                        let px = ((v.dest.x + v.dest.w * (x as f32 + 0.5) / row.len() as f32)
                            * scale) as usize;
                        let py = ((v.dest.y + v.dest.h * (y as f32 + 0.5) / rows.len() as f32)
                            * scale) as usize;
                        let at = (py * stride as usize + px) * 4;
                        for channel in 0..3 {
                            assert!(pixels[at+channel].abs_diff(COLORS[*index][channel]) <= 1,
                                "preview differs from export at dpi {scale}, orientation {turns}/{mirror}, grid {x},{y}: {:?} vs {:?}", &pixels[at..at+4], COLORS[*index]);
                        }
                    }
                }
                assert_eq!(
                    v.source.as_ref().unwrap().pixels().unwrap().pixels,
                    original_pixels
                );
                assert!(Arc::ptr_eq(v.encoded.as_ref().unwrap(), &original_encoded));
            }
        }
        v.orientation = Orientation::default();
        for key in [
            ImageKey::Left,
            ImageKey::Right,
            ImageKey::Horizontal,
            ImageKey::Vertical,
        ] {
            for _ in 0..if matches!(key, ImageKey::Left | ImageKey::Right) {
                4
            } else {
                2
            } {
                assert!(v.image_key(key));
            }
            assert_eq!(v.orientation, Orientation::default());
        }
        v.orientation = Orientation::default();
        v.image_key(ImageKey::Right);
        v.image_key(ImageKey::Horizontal);
        assert_eq!(
            v.orientation,
            Orientation {
                turns: 3,
                mirror: true
            }
        );
    }
    // File previews also keep all source pixels, beyond the old 8192px bound.
    let wide = fixture(&g.wic, 9000, 2, false);
    let mut v = view(HWND::default(), wide);
    assert_eq!(v.image_dimensions(), Some((9000, 2)));
    v.image_key(ImageKey::Fit);
    assert_eq!((v.dest.w * v.dpi).round() as u32, 9000);
    drop(v);
    crate::icon_work::clear_thread_cache();
    drop(g);
    unsafe {
        CoUninitialize();
    }
}

#[test]
#[ignore = "isolated native app fixture; keys and pending copy cancellation without clipboard writes"]
fn native_panel_image_keys_copy_cancellation_and_navigation_preserve_originals() {
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    let owner = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Image fixture"),
            WS_POPUP,
            -32000,
            -32000,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };
    let mut app = App::new(owner, 1.).unwrap();
    app.expanded = true;
    app.page = Page::Clipboard;
    let png = fixture(&app.gfx.wic, 120, 80, false);
    app.preview = Some(view(owner, png.clone()));
    app.set_preview_image_focus(true);
    for (code, wanted) in [
        (
            0x52,
            Orientation {
                turns: 1,
                mirror: false,
            },
        ),
        (
            0x48,
            Orientation {
                turns: 3,
                mirror: true,
            },
        ),
    ] {
        assert!(app.panel_preview_key(code));
        assert_eq!(app.preview.as_ref().unwrap().orientation, wanted);
    }
    assert!(app.panel_preview_key(0x46));
    assert!(app.preview.as_ref().unwrap().actual_size);
    assert!(app.panel_preview_key(0x46));
    assert!(!app.preview.as_ref().unwrap().actual_size);
    let (started, entered) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    app.preview.as_mut().unwrap().copier =
        image_ops::Copier::new(owner, image_ops::WM_READY, move |request| {
            started.send(()).unwrap();
            gate.recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
            let reply = image_ops::prepare(request);
            finished.send(()).unwrap();
            reply
        });
    let original_sequence = image_ops::context().0;
    app.preview_image_key(ImageKey::Copy);
    entered
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    assert!(app
        .preview
        .as_ref()
        .unwrap()
        .copier
        .as_ref()
        .unwrap()
        .pending());
    app.preview_image_key(ImageKey::Right);
    assert!(!app
        .preview
        .as_ref()
        .unwrap()
        .copier
        .as_ref()
        .unwrap()
        .pending());
    app.close_preview();
    release.send(()).unwrap();
    done.recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    app.on_preview_copy_ready();
    assert_eq!(image_ops::context().0, original_sequence);
    assert!(app.preview.is_none());
    app.preview = Some(view(owner, png));
    assert_eq!(
        app.preview.as_ref().unwrap().orientation,
        Orientation::default()
    );
    assert!(app.panel_preview_key(VK_F11.0));
    assert!(app.preview.as_ref().unwrap().full);
    assert!(app.panel_preview_key(VK_SPACE.0));
    assert!(app.preview.is_none());
    let text = FileData {
        path: "fixture.txt".into(),
        title: "文本".into(),
        lines: vec!["保留文本预览".into()],
        plain: true,
        ..Default::default()
    };
    app.preview = Viewer::from_file(owner, app.mon, text, false, (1, 1), None);
    assert!(!app.preview.as_mut().unwrap().image_key(ImageKey::Right));
    assert!(!app.preview.as_ref().unwrap().editable_image());
    drop(app);
    unsafe {
        let _ = DestroyWindow(owner);
    }
    crate::icon_work::clear_thread_cache();
    unsafe {
        CoUninitialize();
    }
}
