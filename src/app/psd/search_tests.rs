use super::*;
use windows::Win32::System::Com::*;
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
#[ignore = "isolated native drawing and temporary PSD pixels; no desktop input or clipboard writes"]
fn search_psd_viewport_keeps_original_dimensions_and_replaces_zoomed_detail() {
    let root = std::path::PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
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
    let g = Gfx::new(800, 1000, 1.).unwrap();
    let mut preview = Preview::start(&path.to_string_lossy(), &g, 520., 800., 1.);
    preview.apply(data, &g);
    assert_eq!(preview.original, (2000., 2000.));
    preview.zoom = 4.;
    let draw = |p: &mut Preview| {
        g.begin(520, 800).unwrap();
        p.paint(
            &g,
            Rect::new(0., 0., 520., 800.),
            1.,
            Color::rgb(80, 140, 240),
        );
        g.end().unwrap();
    };
    let wait = |p: &mut Preview| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while p.poll(&g) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(p.psd.as_ref().unwrap().has_detail());
        assert!(!p.psd.as_ref().unwrap().failed());
    };
    draw(&mut preview);
    assert!(preview.bitmap_px.0 <= 1536 && preview.bitmap_px.1 <= 1536);
    assert!(preview.pending());
    wait(&mut preview);
    preview.pan = (-71., -83.);
    draw(&mut preview);
    assert!(preview.pending());
    wait(&mut preview);
    preview.zoom = 1.;
    preview.pan = (0., 0.);
    draw(&mut preview);
    assert!(!preview.pending());
    assert!(!preview.psd.as_ref().unwrap().has_detail());
}
