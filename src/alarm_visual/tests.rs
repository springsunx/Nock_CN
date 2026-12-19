use super::*;

fn contains(rect: RECT, point: POINT) -> bool {
    (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
}
fn export(name: &str, size: SIZE, pixels: &[u8]) {
    if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
        let mut raw = Vec::new();
        raw.extend((size.cx as u32).to_le_bytes());
        raw.extend((size.cy as u32).to_le_bytes());
        raw.extend(pixels);
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.raw")), raw).unwrap();
    }
}

#[test]
fn edge_tiles_feather_inward_and_leave_the_desktop_center_clear() {
    let size = SIZE { cx: 1280, cy: 720 };
    let tiles = glow::tiles(size, 1.);
    assert_eq!(tiles.len(), 4);
    let center = POINT {
        x: size.cx / 2,
        y: size.cy / 2,
    };
    assert!(tiles.iter().all(|rect| !contains(*rect, center)));
    let mut preview = vec![0; size.cx as usize * size.cy as usize * 4];
    let mut allocated = 0;
    for tile in tiles {
        let pixels = glow::edge_pixels(size, tile, 1.);
        allocated += pixels.len();
        let width = (tile.right - tile.left) as usize;
        for y in tile.top..tile.bottom {
            let from = (y - tile.top) as usize * width * 4;
            let to = (y * size.cx + tile.left) as usize * 4;
            preview[to..to + width * 4].copy_from_slice(&pixels[from..from + width * 4]);
        }
    }
    assert!(allocated < preview.len());
    let sample = |x: i32, y: i32| &preview[((y * size.cx + x) * 4) as usize..][..4];
    assert!(sample(640, 1)[3] > 180);
    assert!(sample(640, 71)[3] >= 70);
    assert!(sample(640, 120)[3] >= 30);
    assert_eq!(sample(640, 179)[3], 0);
    assert_eq!(sample(640, 360), &[0, 0, 0, 0]);
    assert!(sample(100, 1)[1] > sample(1180, 1)[1]); // cyan -> violet
    assert!(sample(1180, 1)[2] > sample(100, 1)[2]);
    for pixel in preview.as_chunks::<4>().0 {
        assert!(pixel[..3].iter().all(|v| *v <= pixel[3]));
    }
    export("alarm_glow", size, &preview);
}

#[test]
fn flowing_colors_are_smooth_and_loop_without_changing_glow_coverage() {
    let size = SIZE { cx: 640, cy: 360 };
    let tile = glow::tiles(size, 0.5)[0];
    let edge = glow::Edge::new(size, tile, 0.5);
    let len = ((tile.right - tile.left) * (tile.bottom - tile.top)) as usize * 4;
    let render = |elapsed| {
        let mut pixels = vec![0; len];
        edge.render(&glow::Palette::new(elapsed), &mut pixels);
        pixels
    };
    let first = render(Duration::ZERO);
    let next = render(Duration::from_millis(33));
    let shifted = render(Duration::from_secs(6));
    assert_ne!(first, shifted);
    assert_eq!(first, render(Duration::from_secs(12)));
    let before_wrap = render(Duration::from_millis(11_999));
    for i in 0..len {
        if i % 4 == 3 {
            assert_eq!(first[i], next[i]);
            assert_eq!(first[i], shifted[i]);
        } else {
            assert!(first[i].abs_diff(next[i]) <= 6);
            assert!(first[i].abs_diff(before_wrap[i]) <= 2);
            assert!(shifted[i] <= shifted[i / 4 * 4 + 3]);
        }
    }
}

#[test]
fn cursor_color_changes_only_the_original_cursor_pixels() {
    let size = 48;
    let mut mask = vec![0.; size * size];
    for y in 16..30 {
        for x in 16..=16 + (y - 16) / 2 {
            mask[y * size + x] = 1.;
        }
    }
    let pixels = glow::tint_cursor(&mask, size, size);
    let sample = |x: usize, y: usize| &pixels[(y * size + x) * 4..][..4];
    assert_eq!(sample(16, 24)[3], 255);
    assert_eq!(sample(14, 24), &[0, 0, 0, 0]);
    assert_eq!(sample(0, 0), &[0, 0, 0, 0]);
    assert!(sample(16, 24)[0] > sample(16, 24)[2]);
    for (coverage, pixel) in mask.iter().zip(pixels.as_chunks::<4>().0) {
        assert_eq!(pixel[3], (coverage * 255.).round() as u8);
    }
}
fn cursor_frame(cursor: HCURSOR) -> (SIZE, POINT, Vec<u8>) {
    let image = cursor_image(cursor).unwrap();
    let surface = Surface::solid(image.size.cx, image.size.cy, 0).unwrap();
    unsafe {
        DrawIconEx(
            surface.dc,
            0,
            0,
            HICON(cursor.0),
            image.size.cx,
            image.size.cy,
            0,
            None,
            DI_NORMAL,
        )
        .unwrap();
    }
    let mut pixels = surface.pixels();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    (image.size, image.hotspot, pixels)
}
#[test]
#[ignore = "requires Windows; hidden edge windows and real colored cursor objects are created, but no system cursor is replaced"]
fn alarm_overlays_are_hollow_click_through_and_release_all_windows() {
    let foreground = unsafe { GetForegroundWindow() };
    let mut visuals = Visuals::create(false);
    assert_eq!(visuals.borders.len(), crate::sys::monitors().len() * 4);
    assert!(visuals.cursor_tint.is_none());
    let initial = visuals.borders[0].surface.pixels();
    visuals.tick(Duration::from_secs(3));
    let flowing = visuals.borders[0].surface.pixels();
    assert_ne!(initial, flowing);
    assert!(initial
        .as_chunks::<4>()
        .0
        .iter()
        .zip(flowing.as_chunks::<4>().0)
        .all(|(a, b)| a[3] == b[3]));
    let windows: Vec<_> = visuals.borders.iter().map(|b| b.window.0).collect();
    for monitor in crate::sys::monitors() {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetMonitorInfoW(monitor, &mut info).unwrap();
        }
        let center = POINT {
            x: (info.rcMonitor.left + info.rcMonitor.right) / 2,
            y: (info.rcMonitor.top + info.rcMonitor.bottom) / 2,
        };
        assert!(visuals.borders.iter().all(|b| !contains(b.bounds, center)));
    }
    for border in &visuals.borders {
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(border.window.0, &mut rect).unwrap();
        }
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (
                border.bounds.left,
                border.bounds.top,
                border.bounds.right,
                border.bounds.bottom
            )
        );
        let pixels = border.surface.pixels();
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 150));
        assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] < 10));
    }
    for (id, name) in [
        (IDC_ARROW, "alarm_pointer"),
        (IDC_IBEAM, "alarm_pointer_text"),
        (IDC_SIZEWE, "alarm_pointer_resize"),
    ] {
        let original = unsafe { LoadCursorW(None, id).unwrap() };
        let before = cursor_image(original).unwrap();
        let colored = cursor::color_cursor(original).unwrap();
        let after = cursor_image(colored.0).unwrap();
        assert_eq!(
            (
                before.size.cx,
                before.size.cy,
                before.hotspot.x,
                before.hotspot.y
            ),
            (
                after.size.cx,
                after.size.cy,
                after.hotspot.x,
                after.hotspot.y
            )
        );
        for (a, b) in before.coverage.iter().zip(&after.coverage) {
            assert!((a - b).abs() <= 2. / 255.);
        }
        let (size, _, pixels) = cursor_frame(colored.0);
        assert!(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 100 && p[0] > p[2] + 20));
        export(name, size, &pixels);
    }
    for hwnd in &windows {
        unsafe {
            let style = GetWindowLongPtrW(*hwnd, GWL_EXSTYLE) as u32;
            let required = (WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_LAYERED
                | WS_EX_TOPMOST)
                .0;
            assert_eq!(style & required, required);
            assert!(!IsWindowVisible(*hwnd).as_bool());
            assert_eq!(
                SendMessageW(*hwnd, WM_NCHITTEST, None, None).0,
                HTTRANSPARENT as isize
            );
            assert_eq!(
                SendMessageW(*hwnd, WM_MOUSEACTIVATE, None, None).0,
                MA_NOACTIVATE as isize
            );
        }
    }
    drop(visuals);
    for hwnd in windows {
        assert!(!unsafe { IsWindow(Some(hwnd)).as_bool() });
    }
    assert_eq!(unsafe { GetForegroundWindow() }, foreground);
}
fn current_roles() -> Vec<(u32, Vec<u8>)> {
    cursor::ROLES
        .iter()
        .map(|id| {
            let current =
                unsafe { LoadCursorW(None, PCWSTR(id.0 as usize as *const u16)).unwrap() };
            let copy = cursor::OwnedCursor::copy(current)
                .unwrap_or_else(|error| panic!("copy cursor role {}: {error:?}", id.0));
            (id.0, cursor_frame(copy.0).2)
        })
        .collect()
}
fn assert_restored(before: &[(u32, Vec<u8>)]) {
    for ((id, expected), (actual_id, actual)) in before.iter().zip(current_roles()) {
        assert_eq!(*id, actual_id);
        assert!(*expected == actual, "cursor role {id} was not restored");
    }
}
#[test]
#[ignore = "requires NOCK_TEST_CURSOR_EXE pointing to a built nock.exe; watchdog lifecycle only, without system cursor changes"]
fn cursor_guard_recovers_after_stop_and_parent_exit_without_tinting() {
    let exe = std::env::var_os("NOCK_TEST_CURSOR_EXE").expect("built nock.exe");
    let before = current_roles();
    let mut guard =
        cursor::Guard::spawn_for(std::path::Path::new(&exe), std::process::id(), true).unwrap();
    guard.stop();
    assert!(guard.restored());
    assert_restored(&before);
    let mut parent = sleeper();
    let mut guard =
        cursor::Guard::spawn_for(std::path::Path::new(&exe), parent.0.id(), true).unwrap();
    parent.0.kill().unwrap();
    parent.0.wait().unwrap();
    assert!(guard.wait_restored(3000));
    guard.check();
    assert_restored(&before);
}
struct Sleeper(std::process::Child);
impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn sleeper() -> Sleeper {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    Sleeper(
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 30",
            ])
            .creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}
#[test]
#[ignore = "requires NOCK_TEST_CURSOR_EXE and explicit NOCK_TEST_LIVE_CURSOR=1; briefly tints the real cursors, then verifies exact restoration"]
fn live_cursor_tint_restores_originals_on_stop_and_helper_failure() {
    assert_eq!(std::env::var("NOCK_TEST_LIVE_CURSOR").as_deref(), Ok("1"));
    let exe = std::env::var_os("NOCK_TEST_CURSOR_EXE").expect("built nock.exe");
    let before = current_roles();
    let foreground = unsafe { GetForegroundWindow() };
    {
        let mut guard =
            cursor::Guard::spawn_for(std::path::Path::new(&exe), std::process::id(), false)
                .unwrap();
        assert!(
            before[0].1 != current_roles()[0].1,
            "the actual system arrow must change, not an underlay"
        );
        std::thread::sleep(Duration::from_millis(300));
        guard.stop();
        assert!(guard.restored());
    }
    assert_restored(&before);
    {
        let mut guard =
            cursor::Guard::spawn_for(std::path::Path::new(&exe), std::process::id(), false)
                .unwrap();
        assert!(before[0].1 != current_roles()[0].1);
        guard.simulate_helper_exit();
    }
    assert_restored(&before);
    {
        let mut parent = sleeper();
        let mut guard =
            cursor::Guard::spawn_for(std::path::Path::new(&exe), parent.0.id(), false).unwrap();
        assert!(before[0].1 != current_roles()[0].1);
        parent.0.kill().unwrap();
        parent.0.wait().unwrap();
        assert!(guard.wait_restored(3000));
        guard.check();
    }
    assert_restored(&before);
    assert_eq!(unsafe { GetForegroundWindow() }, foreground);
}
