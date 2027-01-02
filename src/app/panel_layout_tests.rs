//! Windows panel layout checks. Set NOCK_PANEL_PREVIEW to also export the native render.
use super::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

pub(crate) fn snapshot(a: &App, name: &str) {
    if preview_dir().is_none() {
        return;
    }
    let (w, h) = (
        (EXP_W * a.scale).round() as u32,
        (a.page.expanded_height() * a.scale).round() as u32,
    );
    a.gfx.begin(w as i32, h as i32).unwrap();
    crate::ui::draw(a, EXP_W, a.page.expanded_height(), &mut Vec::new());
    a.gfx.end().unwrap();
    snapshot_gfx(&a.gfx, name, a.scale, w, h);
}

fn preview_dir() -> Option<std::ffi::OsString> {
    std::env::var_os("NOCK_PANEL_PREVIEW").or_else(|| std::env::var_os("NOCK_MEDIA_PREVIEW"))
}

pub(crate) fn snapshot_gfx(g: &Gfx, name: &str, scale: f32, w: u32, h: u32) {
    let Some(dir) = preview_dir() else { return };
    let (stride, _, pixels) = g.snapshot();
    let pixels: Vec<u8> = pixels
        .chunks_exact(stride as usize * 4)
        .take(h as usize)
        .flat_map(|row| row[..w as usize * 4].iter().copied())
        .collect();
    std::fs::write(
        PathBuf::from(dir).join(format!("{name}-{}.png", scale * 100.)),
        encode_pixels(g, w, h, &pixels),
    )
    .unwrap();
}

fn encode_pixels(g: &Gfx, w: u32, h: u32, pixels: &[u8]) -> Vec<u8> {
    let bmp = unsafe {
        g.wic.CreateBitmapFromMemory(
            w,
            h,
            &windows::Win32::Graphics::Imaging::GUID_WICPixelFormat32bppPBGRA,
            w * 4,
            pixels,
        )
    }
    .unwrap();
    capture::encode_source_png(&g.wic, &bmp.cast().unwrap()).unwrap()
}

/// Exercise the same media event (including artwork decoding and redraws)
/// used by Windows, without a running player or network access.
pub(crate) fn theme_playback(a: &mut App, cover: Option<[u8; 3]>, playing: bool) {
    let mut state = a.mstate.clone();
    state.has_session = true;
    state.title = "Test".into();
    state.playing = playing;
    state.paused = !playing;
    if let Some([r, g, b]) = cover {
        state.art = Some(Arc::new(encode_pixels(
            &a.gfx,
            8,
            8,
            &[b, g, r, 255].repeat(64),
        )));
        state.art_gen += 1;
    }
    a.apply_media_state(state);
}

pub(crate) fn check_pixel(g: &Gfx, scale: f32, x: f32, y: f32, color: Color) {
    let (stride, _, pixels) = g.snapshot();
    let offset = (((y * scale) as i32 * stride + (x * scale) as i32) * 4) as usize;
    let actual = &pixels[offset..offset + 4];
    let expected = [color.2, color.1, color.0, 1.].map(|v| (v * 255.).round() as u8);
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(v, target)| v.abs_diff(target) <= 1),
        "at ({x},{y}) scale {scale}: {actual:?}, expected {expected:?}"
    );
}

#[test]
#[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
fn cover_color_follows_playback_on_black_notch_and_media_controls() {
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut a = App::new(HWND::default(), 1.).unwrap();
    a.page = Page::Media;
    a.prev_page = Page::Media;
    a.cfg.auto_hide = true;
    a.cfg.top_bar = true;
    a.cfg.lyrics_enabled = true;
    a.cfg.buddy = 0;
    a.mstate.has_session = true;
    a.mstate.title = "Test".into();
    a.mstate.dur_ticks = 600_000_000;
    a.mstate.pos_ticks = 300_000_000;
    a.media_volume = Some((0.5, false));
    a.snap_tab();

    let check = |a: &mut App, expected: Color| {
        for expanded in [false, true] {
            a.expanded = expanded;
            let (w, h) = a.target_size();
            a.sw = Spring::new(w);
            a.sh = Spring::new(h);
            a.gfx.begin(w as i32, h as i32).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, w, h, &mut hits);
            a.gfx.end().unwrap();
            let (stride, _, pixels) = a.gfx.snapshot();
            let pixel = |x: i32, y: i32| {
                let offset = ((y * stride + x) * 4) as usize;
                &pixels[offset..offset + 4]
            };
            let color_at = |x, y| {
                let bgra =
                    [expected.2, expected.1, expected.0, 1.].map(|v| (v * 255.).round() as u8);
                let actual = pixel(x, y);
                assert!(
                    actual
                        .iter()
                        .zip(bgra)
                        .all(|(v, target)| v.abs_diff(target) <= 1),
                    "at ({x},{y}): {actual:?}, expected {bgra:?}"
                );
            };
            if expanded {
                let top = crate::ui::CONTENT_Y as i32;
                color_at(100, top + 129); // seek
                let play = hits.iter().find(|hit| hit.act == Act::PlayPause).unwrap().r;
                // Sample the button fill clear of the antialiased glyph.
                color_at(play.cx() as i32 - 16, play.cy() as i32);
                // Sample the tinted capsule outside the text bounds.
                let tint = [expected.2, expected.1, expected.0]
                    .map(|v| (v * 0.17 * 255.).round() as u8);
                assert!(pixel(40, top + 170)[..3].iter().zip(tint)
                    .all(|(actual, target)| actual.abs_diff(target) <= 1));
                color_at(460, top + 170); // volume
            } else {
                let right = (w - AUTO_HIDE_SPACE) as i32;
                assert_eq!(pixel(34, 5), [0, 0, 0, 255]);
                color_at(right + 9, h as i32 / 2);
                if a.mstate.playing {
                    // The equaliser ends before the optional notes button.
                    color_at(right - a.notes_space() as i32 - 29, h as i32 / 2);
                }
            }
        }
    };
    a.mstate.playing = true;
    a.level = 1.;
    check(&mut a, DEFAULT_ACCENT);
    for bgra in [[30, 90, 200, 255], [130, 200, 40, 255]] {
        a.art_bytes = Some(Arc::new(encode_pixels(&a.gfx, 8, 8, &bgra.repeat(64))));
        a.load_art();
        assert!(a.art.is_some());
        let expected = boost(Color::rgb(bgra[2], bgra[1], bgra[0]));
        check(&mut a, expected);
        a.mstate.playing = false;
        a.mstate.paused = true;
        check(&mut a, DEFAULT_ACCENT);
        a.mstate.paused = false;
        check(&mut a, DEFAULT_ACCENT);
        a.mstate.playing = true;
        check(&mut a, expected);
    }
    a.art_bytes = None;
    a.load_art();
    check(&mut a, DEFAULT_ACCENT);
}

#[test]
#[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
fn compact_notch_states_at_each_scale() {
    use crate::notice::{Key, Notice, Priority};
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut a = App::new(HWND::default(), 1.).unwrap();
    a.expanded = false;
    a.cfg.buddy = 0;
    a.cfg.auto_hide = true;
    a.art_bytes = std::env::var_os("NOCK_MEDIA_PREVIEW")
        .and_then(|d| std::fs::read(PathBuf::from(d).join("cover.png")).ok())
        .map(Arc::new);
    for scale in [1., 1.25, 1.5, 2.] {
        a.rebuild_gfx(scale);
        let draw = |a: &mut App, name: &str| {
            let (w, h) = a.target_size();
            a.sw = Spring::new(w);
            a.sh = Spring::new(h);
            let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
            a.gfx.begin(pw, ph).unwrap();
            let mut hits = Vec::new();
            crate::ui::draw(a, w, h, &mut hits);
            a.gfx.end().unwrap();
            let toggle = hits.iter().find(|hit| hit.act == Act::AutoHide).unwrap();
            assert!(toggle.r.x + toggle.r.w <= w && toggle.r.x >= w - AUTO_HIDE_SPACE);
            snapshot_gfx(&a.gfx, name, scale, pw as u32, ph as u32);
        };
        draw(&mut a, "idle-clock");
        a.mstate.has_session = true;
        a.mstate.playing = true;
        a.mstate.title = "突然的自我".into();
        a.mstate.artist = "孙露".into();
        a.media_caption.take();
        let (_, width, title) = a.media_caption();
        assert!(title + 14. + a.gfx.text_width("孙露", &a.gfx.fonts.small) <= width);
        draw(&mut a, "compact-playing");
        a.clock.left = std::time::Duration::from_secs(1500);
        a.clock.since = Some(Instant::now());
        draw(&mut a, "compact-timer");
        let now = Instant::now() - std::time::Duration::from_millis(180);
        let mut notice = Notice::new(Key::Brightness, "亮度", '\u{E706}', Priority::Feedback, now);
        notice.level = Some(72);
        a.notices.push(notice, now);
        draw(&mut a, "compact-feedback");
        a.notices.dismiss(Instant::now());
        a.clock = Default::default();
        a.mstate = Default::default();
    }
}

#[test]
#[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
fn expanded_corners_stay_round_across_tab_transitions() {
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut a = App::new(HWND::default(), 1.).unwrap();
    a.expanded = true;
    a.sw = Spring::new(EXP_W);
    for (from, to) in [(Page::Media, Page::Todo), (Page::Todo, Page::Media)] {
        a.prev_page = from;
        a.page = to;
        a.snap_tab();
        for t in [0., 0.5, 1.] {
            a.page_t = t;
            let h = from.expanded_height() * (1. - t) + to.expanded_height() * t;
            a.sh = Spring::new(h);
            a.gfx.begin(EXP_W as i32, h as i32).unwrap();
            crate::ui::draw(&a, EXP_W, h, &mut Vec::new());
            a.gfx.end().unwrap();
            let (stride, _, pixels) = a.gfx.snapshot();
            // Sample just outside and inside the 26 px arc on both sides.
            for (x, bottom, alpha) in [(6, 7, 0), (10, 8, 255)] {
                for col in [x, EXP_W as i32 - 1 - x] {
                    let offset = ((h as i32 - bottom) * stride + col) as usize * 4;
                    assert_eq!(pixels[offset + 3], alpha, "{from:?} -> {to:?}, t={t}, x={col}");
                }
            }
        }
    }
}

#[test]
#[ignore = "requires Windows drawing surfaces and isolated NOCK_TEST_APPDATA"]
fn expanded_pages_keep_controls_in_bounds_at_each_scale() {
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut a = App::new(HWND::default(), 1.).unwrap();
    a.expanded = true;
    a.cfg.hidden_tabs = 0;
    a.cfg.tab_order = PAGES.to_vec();
    a.cfg.hidden_control_cards = 0;
    a.cfg.hidden_status_cards = 0;
    a.sw = Spring::new(EXP_W);
    a.controls.loaded = true;
    a.controls.window = None;
    a.controls.mic = controls::MicState::Live;
    let device = |name: &str| controls::Device {
        id: name.into(),
        name: name.into(),
        selected: true,
    };
    a.controls.outputs = vec![device("扬声器 (Realtek Audio)")];
    a.controls.inputs = vec![device("麦克风 (USB Audio)")];
    a.recycle_available = Some(true);
    a.stat_cpu = 23;
    a.bar_cpu = 0.23;
    a.bar_mem = 0.63;
    a.stat_mem = Some(sys::MemoryUsage {
        percent: 63,
        used: 21_690_000_000,
        total: 34_250_000_000,
    });
    a.traffic.rate = Some((86 * 1024, 6 * 1024));
    a.status_disks = vec![
        sys::DiskSpace {
            drive: 2,
            total: 512 << 30,
            available: 160 << 30,
        },
        sys::DiskSpace {
            drive: 3,
            total: 1024 << 30,
            available: 752 << 30,
        },
    ];
    a.usage.rows = [
        ("Illustrator", 6600, 600),
        ("Chrome", 3600, 360),
        ("资源管理器", 2200, 240),
        ("foobar2000", 1300, 9000),
        ("记事本", 700, 0),
    ]
    .into_iter()
    .map(|(name, fg, bg)| (name.into(), fg, bg))
    .collect();
    a.usage.total = 14400;
    a.usage.previous_day = 13200;
    a.todos = [
        "整理项目资料",
        "确认包装尺寸和印刷要求",
        "复核本周计划",
        "备份设计文件",
    ]
    .into_iter()
    .enumerate()
    .map(|(i, text)| Todo {
        schedule: Default::default(),
        done: i == 3,
        text: text.into(),
    })
    .collect();
    a.show_done = true;
    a.clips = [
        "https://example.com/docs",
        "下午 3 点半确认校样",
        "印刷文件 · 第二版",
        "会议纪要和修改清单",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    a.pins = vec!["本周项目计划".into()];
    a.shelf = [
        "docs",
        "assets",
        "README.md",
        "build.bat",
        "src",
        "Cargo.toml",
    ]
    .iter()
    .map(|p| {
        std::env::current_dir()
            .unwrap()
            .join(p)
            .to_string_lossy()
            .into_owned()
    })
    .collect();
    a.update_shelf_matches();
    a.app_all = false;
    a.app_tag = None;
    a.app_tags = vec!["设计".into(), "常用工具".into(), "音乐".into()];
    a.apps = [
        "foobar2000",
        "Navidrome",
        "AudioBook",
        "Spotify",
        "网易云音乐",
        "QQ 音乐",
        "VLC",
        "PotPlayer",
    ]
    .iter()
    .enumerate()
    .map(|(i, name)| AppEntry {
        name: name.to_string(),
        target: "browser.exe".into(),
        args: i.to_string(),
        icon: std::env::var_os("NOCK_MEDIA_PREVIEW")
            .map(|dir| {
                PathBuf::from(dir)
                    .join(format!("{i}.png"))
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_default(),
        tags: vec![],
    })
    .collect();
    a.resolve_players();
    for scale in [1., 1.25, 1.5, 2.] {
        a.rebuild_gfx(scale);
        a.wait_for_icons();
        theme_playback(&mut a, Some([225, 135, 80]), true);
        assert_ne!(a.theme_color(), DEFAULT_ACCENT);
        for page in PAGES {
            a.page = page;
            a.prev_page = page;
            let height = page.expanded_height();
            a.sh = Spring::new(height);
            a.snap_tab();
            a.render();
            let tab = a.rect_of(Act::Tab(page)).unwrap();
            let accent = a.theme_color();
            check_pixel(
                &a.gfx,
                scale,
                tab.cx(),
                11.,
                Color(accent.0 * 0.2, accent.1 * 0.2, accent.2 * 0.2, 1.),
            );
            for h in &a.hits {
                let r = h.r;
                assert!(
                    r.x >= -0.1
                        && r.y >= -0.1
                        && r.w > 0.
                        && r.h > 0.
                        && r.x + r.w <= EXP_W + 0.1
                        && r.y + r.h <= height + 0.1,
                    "{page:?} at {scale}x: {:?} outside panel: {r:?}",
                    h.act
                );
            }
            for tab in PAGES {
                let r = a.rect_of(Act::Tab(tab)).unwrap();
                assert!(
                    a.gfx
                        .text_width(crate::ui::tab_label(tab), &a.gfx.fonts.tab)
                        <= r.w
                );
            }
            snapshot(&a, &format!("{page:?}"));
            if page == Page::Stats {
                assert_eq!(crate::ui::status_max_scroll(&a), 0);
                assert_eq!(a.rect_of(Act::StatusOpenDisk(3)).unwrap().h, 54.);
                a.cfg.hidden_status_cards = 1 << 2;
                snapshot(&a, "StatsCompact");
                a.cfg.hidden_status_cards = 0;
            }
            if page == Page::Controls {
                a.control_options = true;
                snapshot(&a, "ControlEdit");
                a.control_options = false;
                a.controls.output_open = true;
                snapshot(&a, "Audio");
                a.controls.output_open = false;
            }
            if page == Page::Shelf {
                a.cfg.shelf_list_view = true;
                snapshot(&a, "ShelfList");
                a.cfg.shelf_list_view = false;
            }
            if page == Page::Apps {
                a.cfg.app_small_icons = true;
                snapshot(&a, "AppsSmall");
                a.cfg.app_small_icons = false;
            }
        }
    }
}
