use super::*;
use windows::Win32::System::Com::*;

#[test]
#[ignore = "requires Windows controls and isolated NOCK_TEST_APPDATA"]
fn theme_switch_preserves_content_and_selection() {
    use theme::Mode;
    let dir = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(dir.as_os_str()));
    let path = dir.join("theme.db");
    let old = std::fs::read_to_string(store::notes_window_path().unwrap()).unwrap_or_default();
    store::save_notes_window("wrap=true\nzoom=100\n");
    let mut book = Book::default();
    let source = concat!(
        "## 主题测试\r\n`行内代码` 和 [链接](https://example.org)\r\n",
        "> [!NOTE]\r\n> 提示内容\r\n",
        "功能 | 快捷键\r\n:---|:---:\r\n搜索 | Ctrl+F\r\n",
        "```python\r\nprint(123)\r\n```\r\n"
    );
    book.notes[0].update("笔记主题".into(), source.into());
    book.notes[0].tags = vec!["测试".into()];
    book.edit_tag("测试", "测试", Some(0));
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let db = Database::create(&path, book).unwrap();
        let win = Window::create(HWND::default(), db).unwrap();
        let (h, body, scale) = (win.h, win.body, win.scale);
        assert_eq!(win.mode, Mode::System);
        assert_eq!(theme::colors().light, sys::apps_light_theme());
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        let size = |width: f32, height: f32| {
            SetWindowPos(
                h,
                None,
                -20000,
                -20000,
                (width * scale) as i32,
                (height * scale) as i32,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            )
            .unwrap();
        };
        size(965., 685.);
        let unchanged = std::fs::read(&path).unwrap();
        let (pw, ph) = with_window(|w| w.size()).unwrap();
        let g = Gfx::new(pw, ph, 1.).unwrap();
        let switch = |mode: Mode| {
            with_window(|w| w.set_theme(mode)).unwrap();
            send(h, WM_SETTINGCHANGE, 0, 0);
            assert_eq!(local::restore(&mut Book::default()), mode);
            assert_eq!(
                theme::colors().light,
                match mode {
                    Mode::Light => true,
                    Mode::Dark => false,
                    Mode::System => sys::apps_light_theme(),
                }
            );
            let _ = UpdateWindow(h);
            g.print_dialog(h);
            let (_, _, pixels) = g.snapshot();
            let x = (8. * scale) as usize;
            let b = pixels[(x * pw as usize + x) * 4];
            assert_eq!(b > 160, theme::colors().light);
        };
        switch(Mode::Light);
        switch(Mode::Dark);
        switch(Mode::System);
        // Simulate a stale palette without changing the user's Windows settings.
        let light = sys::apps_light_theme();
        if light { Mode::Dark } else { Mode::Light }.apply();
        send(h, WM_THEMECHANGED, 0, 0);
        assert_eq!(theme::colors().light, light);
        send(h, EM_SETSEL, 0, -1);
        let selected = || {
            with_window(|w| w.preview.as_mut()?.selected_text())
                .flatten()
                .unwrap()
        };
        let rendered = selected();
        with_window(|w| w.set_theme(Mode::Light));
        assert_eq!(selected(), rendered);
        perform(h, Action::Preview);
        send(body, EM_SETSEL, 4, 10);
        for mode in [Mode::Dark, Mode::Light, Mode::System] {
            switch(mode);
            assert_eq!(selection(body), (4, 10));
            assert_eq!(text(body), source);
        }
        perform(h, Action::Preview);
        size(540., 330.);
        let _ = UpdateWindow(h);
        with_window(|w| {
            let rect = |action| w.hits.iter().find(|(_, a)| *a == action).unwrap().0;
            let search = rect(Action::Search);
            assert!(search.x + search.w < rect(Action::Theme).x);
            let pos = POINT {
                x: (rect(Action::Theme).cx() * w.scale) as i32,
                y: (rect(Action::Theme).cy() * w.scale) as i32,
            };
            assert_eq!(w.hit(pos), Some(Action::Theme));
            assert_eq!(w.non_client(pos), HTCLIENT);
            assert!(rect(Action::Theme).x + rect(Action::Theme).w < rect(Action::Top).x);
            w.scroll_preview(80);
            assert_eq!(w.preview.as_ref().unwrap().scroll, 80);
            w.set_theme(Mode::Dark);
            w.set_theme(Mode::Light);
        })
        .unwrap();
        let _ = UpdateWindow(h);
        assert_eq!(with_window(|w| w.preview.as_ref().unwrap().scroll), Some(80));
        assert!(flush());
        assert_eq!(std::fs::read(&path).unwrap(), unchanged);
        DestroyWindow(h).unwrap();
        let restored = Window::create(HWND::default(), Database::open(&path).unwrap()).unwrap();
        assert_eq!(restored.mode, Mode::Light);
        DestroyWindow(restored.h).unwrap();
        drop(restored);
        drop(g);
        CoUninitialize();
    }
    store::save_notes_window(&old);
}

#[test]
fn pasted_line_breaks_preserve_blank_lines_and_unicode() {
    for input in [
        "一\n\n📝\n",
        "一\r\n\r\n📝\r\n",
        "一\r\r📝\r",
        "一\u{2028}\u{2029}📝\u{85}",
    ] {
        assert_eq!(
            String::from_utf16(&edit_units(input)).unwrap(),
            "一\r\n\r\n📝\r\n"
        );
    }
}

#[test]
#[ignore = "requires Windows controls and isolated NOCK_TEST_APPDATA"]
fn queued_pin_and_failed_save_keep_latest_edits() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
    let path = root.join("queued.db");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let mut book = Book::default();
        book.notes[0].update("旧标题".into(), "正文".into());
        book.new_note();
        book.notes[1].update("第二篇".into(), "内容".into());
        book.selected = 0;
        let db = Database::create(&path, book).unwrap();
        let mut win = Window::create(HWND::default(), db).unwrap();
        let (h, title) = (win.h, win.title);
        let (send, gate) = mpsc::channel();
        let (writes, log) = mpsc::channel();
        let mut first = true;
        win.writer = Some(
            Writer::new(h, WM_SAVED, move |(book, db)| {
                if first {
                    first = false;
                    gate.recv_timeout(Duration::from_secs(5)).unwrap();
                }
                writes.send(()).unwrap();
                db.save(book)
            })
            .unwrap(),
        );
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        perform(h, Action::All);
        let drain = || {
            let start = Instant::now();
            while with_window(|w| w.writing()).unwrap() {
                assert!(start.elapsed() < Duration::from_secs(5));
                let mut msg = MSG::default();
                if PeekMessageW(&mut msg, Some(h), WM_SAVED, WM_SAVED, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        };
        perform(h, Action::Pin);
        assert_eq!(with_window(|w| w.order[0]), Some(Row::Note(0)));
        set_text(title, "新标题");
        perform(h, Action::Pin);
        perform(h, Action::Select(1));
        perform(h, Action::Pin);
        assert_eq!(with_window(|w| w.order[0]), Some(Row::Note(1)));
        send.send(()).unwrap();
        drain();
        assert_eq!(log.try_iter().count(), 2);
        let saved = Database::open(&path).unwrap().snapshot();
        assert_eq!(saved.notes[0].title, "新标题");
        assert_eq!(&*saved.notes[0].body, "正文");
        assert!(!saved.notes[0].pinned && saved.notes[1].pinned);
        assert_eq!(
            sqlite::Connection::open(&path)
                .unwrap()
                .number(c"SELECT count(*) FROM previous WHERE title='旧标题'")
                .unwrap(),
            1
        );
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        set_text(title, "重试保存");
        perform(h, Action::Pin);
        drain();
        assert!(with_window(|w| w.save_error.is_some() && w.dirty).unwrap());
        drop(lock);
        assert!(flush());
        let saved = Database::open(&path).unwrap().snapshot();
        assert_eq!(saved.notes[1].title, "重试保存");
        assert!(!saved.notes[1].pinned);
        perform(h, Action::Pin);
        hide(h);
        assert!(Database::open(&path).unwrap().snapshot().notes[1].pinned);
        DestroyWindow(h).unwrap();
        CoUninitialize();
    }
}

#[test]
#[ignore = "requires Windows edit controls and isolated NOCK_TEST_APPDATA"]
fn notes_location_switch() {
    use std::fs;
    let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
    let mut cfg = store::load_config();
    assert_eq!(
        directory(""),
        std::env::current_exe().unwrap().with_file_name("Notes")
    );
    let default_dir = root.join("Notes");
    let original = default_dir.join("notes.db");
    fs::create_dir(&default_dir).unwrap();
    cfg.notes_dir = default_dir.to_string_lossy().into_owned();
    let original_json = default_dir.join("notes.json");
    fs::write(&original_json, b"untouched").unwrap();
    let new = root.join("笔记 自定义=1");
    let path = new.join("notes.db");
    fs::create_dir(&new).unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        assert!(location::load(&cfg.notes_dir).is_err());
        let db = Database::create(&original, Book::default()).unwrap();
        assert!(db.snapshot().current().title.is_empty());
        let win = Window::create(HWND::default(), db).unwrap();
        let (h, title, body) = (win.h, win.title, win.body);
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        set_text(title, "第一版");
        assert!(flush());
        set_text(title, "保存前的修改");
        set_text(body, "保留正文");
        change_directory(&mut cfg, &new, false).unwrap();
        let saved = store::load_config();
        assert_eq!(directory(&saved.notes_dir), new);
        assert_eq!(
            location::load(&saved.notes_dir)
                .unwrap()
                .snapshot()
                .current()
                .body
                .as_ref(),
            "保留正文"
        );
        assert_eq!(
            sqlite::Connection::open(&path)
                .unwrap()
                .number(c"SELECT count(*) FROM previous WHERE title='第一版'")
                .unwrap(),
            1
        );
        assert_eq!(fs::read(&original_json).unwrap(), b"untouched");
        assert_eq!(
            Database::open(&path).unwrap().snapshot(),
            Database::open(&original).unwrap().snapshot()
        );
        set_text(title, "只改新目录");
        assert!(flush());
        assert_eq!(
            Database::open(&original).unwrap().snapshot().current().title,
            "保存前的修改"
        );
        assert_eq!(
            Database::open(&path).unwrap().snapshot().current().title,
            "只改新目录"
        );
        assert!(change_directory(&mut cfg, &default_dir, false).is_err());
        assert_eq!(directory(&cfg.notes_dir), new);
        change_directory(&mut cfg, &default_dir, true).unwrap();
        assert_eq!(text(title), "保存前的修改");
        assert!(store::load_config().notes_dir == default_dir.to_string_lossy());
        // Deny replacement of the isolated config and verify both the live
        // editor and the next startup still point to the previous library.
        use std::os::windows::fs::OpenOptionsExt;
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(store::data_dir().join("config.ini"))
            .unwrap();
        assert!(change_directory(&mut cfg, &new, true).is_err());
        drop(locked);
        assert_eq!(with_window(|w| w.database.path.clone()).unwrap(), original);
        assert!(
            store::load_config().notes_dir == default_dir.to_string_lossy()
                && cfg.notes_dir == default_dir.to_string_lossy()
        );
        assert_eq!(text(title), "保存前的修改");
        let permissions = fs::metadata(&path).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        assert!(change_directory(&mut cfg, &new, true).is_err());
        fs::set_permissions(&path, permissions).unwrap();
        let empty = root.join("空目录");
        fs::create_dir(&empty).unwrap();
        let hidden = original.with_extension("offline");
        assert!(flush());
        fs::rename(&original, &hidden).unwrap();
        assert!(change_directory(&mut cfg, &empty, false).is_err());
        assert!(!empty.join("notes.db").exists());
        assert_eq!(with_window(|w| w.database.path.clone()).unwrap(), original);
        fs::rename(hidden, &original).unwrap();
        let invalid = root.join("损坏文件");
        fs::create_dir(&invalid).unwrap();
        let bad = invalid.join("notes.db");
        fs::write(&bad, b"{").unwrap();
        assert!(change_directory(&mut cfg, &invalid, true).is_err());
        assert!(change_directory(&mut cfg, &invalid, false).is_err());
        assert_eq!(fs::read(&bad).unwrap(), b"{");
        assert!(cfg.notes_dir == default_dir.to_string_lossy());
        assert!(location::load(root.join("missing").to_str().unwrap()).is_err());
        DestroyWindow(h).unwrap();
        CoUninitialize();
    }
}

#[test]
#[ignore = "requires Windows edit controls and isolated NOCK_TEST_APPDATA"]
fn native_notes_window() {
    let dir = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(
        std::env::var_os("APPDATA").as_ref(),
        Some(&dir.clone().into_os_string())
    );
    let path = dir.join("notes-preview.db");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let win = Window::create(HWND::default(), Database::create(&path, Book::default()).unwrap()).unwrap();
        let (h, title, body, search) = (win.h, win.title, win.body, win.search);
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        SetWindowPos(
            h,
            None,
            -20000,
            -20000,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE | SWP_SHOWWINDOW,
        )
        .unwrap();
        let lines = |field| SendMessageW(field, windows::Win32::UI::Controls::EM_GETLINECOUNT, None, None).0;
        let line = "测试📝".repeat(140);
        set_text(body, &line);
        let _ = SetFocus(Some(body));
        send(body, EM_SETSEL, 2, 8);
        assert!(lines(body) > 1);
        perform(h, Action::Wrap);
        let flat = with_window(|w| w.body).unwrap();
        assert_ne!(flat, body);
        assert_eq!(lines(flat), 1);
        assert_eq!(text(flat), line);
        assert_eq!(GetFocus(), flat);
        assert_eq!(caret(flat), 8);
        let mut begin = 0u32;
        send(flat, EM_GETSEL, std::ptr::from_mut(&mut begin) as usize, 0);
        assert_eq!(begin, 2);
        let old_height = with_window(|w| w.line_height).unwrap();
        let mut pos = POINT { x: 540, y: 220 };
        assert!(ClientToScreen(h, &mut pos).as_bool());
        let pt = ((pos.x as u16 as usize) | ((pos.y as u16 as usize) << 16)) as isize;
        send(flat, WM_MOUSEWHEEL, (120 << 16) | 8, pt);
        assert!(with_window(|w| w.book.zoom == 110 && w.line_height > old_height).unwrap());
        let x = || {
            SendMessageW(
                flat,
                windows::Win32::UI::Controls::EM_POSFROMCHAR,
                Some(WPARAM(0)),
                None,
            )
            .0 as i16
        };
        let origin = x();
        send(flat, WM_MOUSEWHEEL, ((-120i16) as u16 as usize) << 16 | 4, pt);
        assert!(x() < origin);
        assert!(flush());
        let unchanged = std::fs::read(&path).unwrap();
        let mut restored = Database::open(&path).unwrap().snapshot();
        assert!(restored.wrap && restored.zoom == 100);
        local::restore(&mut restored);
        assert!(!restored.wrap && restored.zoom == 110);
        with_window(|w| w.set_zoom(100));
        perform(h, Action::Wrap);
        let body = with_window(|w| w.body).unwrap();
        assert!(lines(body) > 1);
        assert_eq!(text(body), line);
        assert_eq!(caret(body), 8);
        assert!(flush());
        assert_eq!(std::fs::read(&path).unwrap(), unchanged);
        let can_undo = |h| SendMessageW(h, windows::Win32::UI::Controls::EM_CANUNDO, None, None).0 != 0;
        with_window(|w| w.redraw());
        let _ = UpdateWindow(h);
        let button = |action| {
            with_window(|w| {
                let r = w.hits.iter().find(|(_, a)| *a == action).unwrap().0;
                POINT {
                    x: (r.cx() * w.scale) as i32,
                    y: (r.cy() * w.scale) as i32,
                }
            })
            .unwrap()
        };
        let wrap = button(Action::Wrap);
        let info_btn = button(Action::Properties);
        let delete_btn = button(Action::Delete);
        let click = |p: POINT| {
            let at = (p.x | (p.y << 16)) as isize;
            send(h, WM_LBUTTONDOWN, 1, at);
            send(h, WM_LBUTTONUP, 0, at);
        };
        let toggle = |previous| {
            click(wrap);
            let new = with_window(|w| w.body).unwrap();
            assert_ne!(previous, new);
            // The next click can arrive before another paint or editor interaction.
            with_window(|w| {
                assert_eq!(w.hit(wrap), Some(Action::Wrap));
                assert_eq!(w.hit(info_btn), Some(Action::Properties));
                assert_eq!(w.hit(delete_btn), Some(Action::Delete));
            })
            .unwrap();
            new
        };
        assert!(!can_undo(body));
        set_text(body, "前后");
        send(body, EM_SETSEL, 1, 1);
        send(body, WM_CHAR, 'a' as usize, 1);
        send(body, WM_CHAR, 'b' as usize, 1);
        assert!(can_undo(body));
        assert!(flush());
        let before_wrap = std::fs::read(&path).unwrap();
        let body = toggle(toggle(body));
        click(info_btn);
        assert_eq!(GetFocus(), with_window(|w| w.info).unwrap());
        click(info_btn);
        assert_eq!(GetFocus(), body);
        assert!(flush());
        assert_eq!(before_wrap, std::fs::read(&path).unwrap());
        assert_eq!(text(body), "前ab后");
        assert!(can_undo(body));
        send(body, WM_CHAR, 26, 1);
        assert_eq!(text(body), "前后");
        let body = toggle(body);
        send(body, WM_CHAR, 25, 1);
        assert_eq!(text(body), "前ab后");
        send(body, EM_SETSEL, 1, 3);
        send(body, WM_CLEAR, 0, 0);
        assert_eq!(text(body), "前后");
        let body = toggle(body);
        send(body, WM_UNDO, 0, 0);
        assert_eq!(text(body), "前ab后");
        set_text(body, "");
        paste_text(title, body, "开头\n\n二\r三\r\n📝\u{2028}四\u{2029}五\n");
        let expected = "开头\r\n\r\n二\r\n三\r\n📝\r\n四\r\n五\r\n";
        assert_eq!(text(title), "");
        let body = toggle(body);
        assert_eq!(text(body), expected);
        send(body, WM_UNDO, 0, 0);
        assert_eq!(text(body), "");
        send(body, WM_CHAR, 25, 1);
        assert_eq!(text(body), expected);
        send(body, EM_SETSEL, 0, 2);
        paste_text(body, body, "A\nB");
        assert_eq!(text(body), expected.replacen("开头", "A\r\nB", 1));
        send(body, EM_SETSEL, 2, 4);
        let body = toggle(body);
        assert_eq!(selection(body), (2, 4));
        send(body, WM_UNDO, 0, 0);
        assert_eq!(text(body), expected);
        assert!(flush());
        assert_eq!(
            Database::open(&path).unwrap().snapshot().current().body.as_ref(),
            expected
        );
        send(body, EM_SETSEL, 0, -1);
        paste_text(title, body, "追加\n内容");
        assert_eq!(text(body), format!("{expected}追加\r\n内容"));
        let long = "长".repeat(70_000);
        send(body, EM_SETSEL, 0, -1);
        paste_text(body, body, &long);
        assert_eq!(text(body), long);
        send(body, EM_SETSEL, 69000, 69003);
        paste_text(body, body, "📝\n多行");
        let body = toggle(toggle(body));
        send(body, WM_UNDO, 0, 0);
        assert_eq!(text(body), long);
        assert_eq!(selection(body), (69000, 69003));
        let content="铁棍怀山药粉 · 第二版\r\n\r\n正面保留米黄色底，品名改为竖排。\r\n净含量放在右下角，字号再大一档。\r\n\r\n周五拿到样品后，在自然光下对比两版色差。";
        set_text(title, "包装打样记录");
        set_text(body, content);
        assert!(with_window(|w| w.edited).unwrap());
        send(body, EM_SETSEL, 8, 8);
        send(h, WM_TIMER, SAVE, 0);
        assert!(flush());
        assert_eq!(
            Database::open(&path).unwrap().snapshot().current().body.as_ref(),
            content
        );
        perform(h, Action::Pin);
        perform(h, Action::New);
        assert_eq!(text(body), "");
        set_text(title, "常用印刷尺寸");
        set_text(body, &"中文 📝\r\n".repeat(8000));
        // Wheel messages can target the focused edit or its parent, even if
        // the pointer is over the other pane. Never change focus or selection.
        let wheel = |target: HWND, x: i32, y: i32, delta: i16| {
            let mut pt = POINT { x, y };
            assert!(ClientToScreen(h, &mut pt).as_bool());
            send(
                target,
                WM_MOUSEWHEEL,
                (delta as u16 as usize) << 16,
                ((pt.x as u16 as usize) | ((pt.y as u16 as usize) << 16)) as isize,
            );
        };
        let top_line = || {
            SendMessageW(
                body,
                windows::Win32::UI::Controls::EM_GETFIRSTVISIBLELINE,
                None,
                None,
            )
            .0
        };
        let (x, y) = with_window(|w| (w.size().0 * 3 / 4, w.size().1 / 2)).unwrap();
        send(body, EM_SETSEL, 0, 2);
        let _ = SetFocus(Some(title));
        assert_eq!(top_line(), 0);
        wheel(h, x, y, -120);
        assert!(top_line() > 0, "parent ignored the editor wheel");
        let first = top_line();
        wheel(body, x, y, -120);
        assert!(top_line() > first, "body ignored the wheel");
        let down = top_line();
        wheel(body, 20, y, -120);
        assert_eq!(top_line(), down);
        wheel(title, x, y, 120);
        assert_eq!(top_line(), first);
        wheel(body, x, y, 120);
        assert_eq!(top_line(), 0);
        assert_eq!(GetFocus(), title);
        assert_eq!(caret(body), 2);
        for _ in 0..8 {
            wheel(body, x, y, -15);
        }
        assert_eq!(top_line(), first);
        wheel(body, x, y, 120);
        assert_eq!(top_line(), 0);
        assert_eq!(GetWindowLongW(body, GWL_STYLE) as u32 & WS_VSCROLL.0, 0);
        let _ = UpdateWindow(h);
        let (track, thumb, scale) =
            with_window(|w| (w.body_track, w.body_scroll().unwrap().0, w.scale)).unwrap();
        assert_eq!(thumb.w, 3.);
        let at = |y: f32| {
            (((track.x + 2.) * scale).round() as isize & 0xffff) | (((y * scale).round() as isize) << 16)
        };
        send(h, WM_MOUSEMOVE, 0, at(thumb.cy()));
        assert_eq!(with_window(|w| w.body_scroll().unwrap().0.w), Some(5.));
        send(h, WM_LBUTTONDOWN, 1, at(thumb.cy()));
        assert_eq!(GetCapture(), h);
        send(h, WM_MOUSEMOVE, 1, at(track.y + track.h + 15.));
        assert!(top_line() > 7950);
        send(h, WM_LBUTTONUP, 0, at(track.y + track.h + 15.));
        assert_ne!(GetCapture(), h);
        let bottom = with_window(|w| w.body_scroll().unwrap().0).unwrap();
        assert!((bottom.y + bottom.h - track.y - track.h).abs() < 0.2);
        send(h, WM_LBUTTONDOWN, 1, at(bottom.cy()));
        send(h, WM_LBUTTONUP, 0, at(track.y - 15.));
        assert_eq!(top_line(), 0);
        assert_eq!(caret(body), 2);
        assert_eq!(GetFocus(), title);
        send(h, WM_LBUTTONDOWN, 1, at(track.cy()));
        send(h, WM_LBUTTONUP, 0, at(track.cy()));
        assert!((3900..4100).contains(&top_line()));
        let _ = SetFocus(Some(body));
        send(body, EM_SETSEL, 0, 0);
        send(body, EM_SCROLLCARET, 0, 0);
        let _ = UpdateWindow(h);
        send(body, WM_KEYDOWN, VK_NEXT.0 as usize, 0);
        assert!(top_line() > 0);
        let mut update = RECT::default();
        assert!(GetUpdateRect(h, Some(&mut update), false).as_bool());
        assert!(update.right as f32 >= track.cx() * scale);
        perform(h, Action::Wide);
        wheel(h, 50, y, -120);
        assert!(top_line() > 0);
        perform(h, Action::Wide);
        perform(h, Action::Select(0));
        assert!(flush());
        assert_eq!(
            Database::open(&path).unwrap().snapshot().notes[1].body.as_ref(),
            "中文 📝\r\n".repeat(8000)
        );
        assert_eq!(caret(body), 8);
        assert!(with_window(|w| w.body_scroll().is_none()).unwrap());
        assert_eq!(text(title), "包装打样记录");
        assert_ne!(GetWindowLongW(title, GWL_STYLE) as u32 & WS_VISIBLE.0, 0);
        assert_eq!(text(body), content);
        let tag = with_window(|w| w.tag).unwrap();
        let enter_tag = |value: &str| {
            perform(h, Action::AddTag);
            set_text(tag, value);
            with_window(|w| assert!(w.tag_key(VK_RETURN))).unwrap();
        };
        enter_tag("＃包装设计");
        enter_tag("待确认");
        perform(h, Action::Select(1));
        enter_tag("bzsj");
        enter_tag("#印刷资料");
        perform(h, Action::Select(0));
        perform(h, Action::Chip(0));
        assert!(with_window(|w| w.preview.is_some()).unwrap());
        perform(h, Action::Preview);
        assert!(IsWindowVisible(body).as_bool());
        assert!(flush());
        let (pw, ph) = with_window(|w| {
            assert_eq!(w.book.current().tags, ["包装设计", "待确认"]);
            assert_eq!(w.book.notes[1].tags, ["包装设计", "印刷资料"]);
            assert_eq!(w.book.opened.as_deref(), Some("包装设计"));
            assert_eq!(w.order.iter().filter(|r| matches!(r, Row::Note(_))).count(), 2);
            assert!(w.book.current().pinned);
            assert_eq!(w.tag_layout.input.w, 165.);
            w.size()
        })
        .unwrap();
        let _ = UpdateWindow(h);
        // Hovering a toolbar button may repaint its hint but never the editor.
        for action in [Action::Pin, Action::Copy, Action::Wide] {
            let (x, y) = with_window(|w| {
                let r = w.hits.iter().find(|(_, a)| *a == action).unwrap().0;
                ((r.cx() * w.scale) as i32, (r.cy() * w.scale) as i32)
            })
            .unwrap();
            send(h, WM_MOUSEMOVE, 0, (x | (y << 16)) as isize);
            let region = CreateRectRgn(0, 0, 0, 0);
            let _ = GetUpdateRgn(h, region, false);
            assert!(PtInRegion(region, x, y).as_bool());
            assert!(!PtInRegion(region, pw * 3 / 4, ph / 2).as_bool());
            assert!(!PtInRegion(region, pw / 8, ph / 2).as_bool());
            let _ = DeleteObject(region.into());
            let _ = UpdateWindow(h);
            assert!(
                with_window(|w| w.hits.iter().filter(|(_, a)| *a == Action::Properties).count() == 2)
                    .unwrap()
            );
        }
        send(h, crate::WM_MOUSELEAVE, 0, 0);
        let _ = UpdateWindow(h);
        let g = Gfx::new(pw, ph, 1.).unwrap();
        g.print_dialog(h);
        with_window(|w| {
            for a in [
                Action::New,
                Action::Search,
                Action::All,
                Action::Tags,
                Action::Remove(1),
                Action::Chip(0),
                Action::Properties,
                Action::Pin,
                Action::Copy,
                Action::Wide,
                Action::Wrap,
                Action::Delete,
                Action::Top,
                Action::Min,
                Action::Max,
                Action::Close,
            ] {
                assert!(w.hits.iter().any(|(_, act)| *act == a), "{a:?}");
            }
        })
        .unwrap();
        perform(h, Action::All);
        g.print_dialog(h);
        perform(h, Action::Properties);
        let info = with_window(|w| w.info).unwrap();
        assert!(IsWindowVisible(info).as_bool());
        assert_eq!(GetFocus(), info);
        assert_eq!(GetWindow(h, GW_CHILD).unwrap(), info);
        let mut r = RECT::default();
        GetClientRect(info, &mut r).unwrap();
        let mut center = POINT {
            x: r.right / 2,
            y: r.bottom / 2,
        };
        assert!(ClientToScreen(info, &mut center).as_bool());
        let mut child = center;
        assert!(ScreenToClient(h, &mut child).as_bool());
        assert_eq!(ChildWindowFromPoint(h, child), info);
        assert!(ScreenToClient(body, &mut center).as_bool());
        let body_dc = GetDC(Some(body));
        let clipped = !PtVisible(body_dc, center.x, center.y).as_bool();
        ReleaseDC(Some(body), body_dc);
        assert!(clipped, "body must not paint over properties");
        perform(h, Action::Properties);
        assert!(!IsWindowVisible(info).as_bool());
        with_window(|w| w.properties(1));
        assert_eq!(GetWindowLongPtrW(info, GWLP_USERDATA), 1);
        assert_eq!(text(title), "包装打样记录");
        let _ = SetFocus(Some(body));
        assert!(!IsWindowVisible(info).as_bool());
        perform(h, Action::Chip(0));
        // Exercise native move/resize and the splitter with a live selection.
        // Inspect just the first line inside the edit, excluding the parent.
        send(body, EM_SETSEL, 2, 8);
        let check_body = || {
            let _ = RedrawWindow(Some(h), None, None, RDW_UPDATENOW | RDW_ALLCHILDREN);
            assert_eq!(text(body), content);
            assert_eq!(caret(body), 8);
            let mut start = 0u32;
            send(body, EM_GETSEL, &mut start as *mut u32 as usize, 0);
            assert_eq!(start, 2);
            let mut p = POINT::default();
            assert!(ClientToScreen(body, &mut p).as_bool());
            assert!(ScreenToClient(h, &mut p).as_bool());
            g.print_dialog(h);
            let (stride, _, pixels) = g.snapshot();
            let mut rect = RECT::default();
            GetClientRect(body, &mut rect).unwrap();
            let ink = (p.y..p.y + rect.bottom.min(48)).any(|y| {
                let index = ((y * stride + p.x) * 4) as usize;
                pixels[index..index + rect.right as usize * 4]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| {
                        if theme::colors().light {
                            pixel[1] < 140 && pixel[2] < 140
                        } else {
                            pixel[1] > 150 && pixel[2] > 150
                        }
                    })
            });
            assert!(ink, "missing text in the body after relayout");
        };
        assert!(flush());
        let unchanged = std::fs::read(&path).unwrap();
        send(h, WM_ENTERSIZEMOVE, 0, 0);
        for (dx, dw) in [(12, 0), (24, 0), (48, 32), (72, 70), (36, 44), (0, 0)] {
            SetWindowPos(
                h,
                None,
                -20000 + dx,
                -20000 + dx,
                pw - dw,
                ph - dw / 2,
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
            .unwrap();
            check_body();
        }
        send(h, WM_EXITSIZEMOVE, 0, 0);
        assert!(flush());
        perform(h, Action::All);
        perform(h, Action::Select(1));
        send(body, EM_SETSEL, 13, 13);
        assert!(flush());
        let mut restored = Database::open(&path).unwrap().snapshot();
        local::restore(&mut restored);
        assert_eq!(restored.selected, 1);
        assert_eq!(restored.current().caret, 13);
        perform(h, Action::Select(0));
        perform(h, Action::Preview);
        perform(h, Action::Tags);
        send(body, EM_SETSEL, 2, 8);
        let split = |target: f32| {
            let (scale, start) = with_window(|w| (w.scale, w.editor_x() - 5.)).unwrap();
            let point =
                |x: f32| ((x * scale).round() as isize & 0xffff) | (((120. * scale).round() as isize) << 16);
            send(h, WM_LBUTTONDOWN, 1, point(start));
            assert_eq!(GetCapture(), h);
            send(h, WM_MOUSEMOVE, 1, point(target + 25.));
            check_body();
            let during = with_window(|w| w.editor_x() - 30.).unwrap();
            send(h, WM_LBUTTONUP, 0, point(target + 25.));
            assert_ne!(GetCapture(), h);
            during
        };
        assert_eq!(split(60.), 184.);
        let max = split(1200.);
        assert!((max - (pw as f32 / with_window(|w| w.scale).unwrap() - 325.)).abs() < 1.);
        assert!((split(312.) - 312.).abs() <= 1.);
        assert!(flush());
        assert_eq!(
            store::notes_window_path().unwrap(),
            dir.join("Nock").join("notes-window.ini")
        );
        let mut local_book = Database::open(&path).unwrap().snapshot();
        assert_eq!(std::fs::read(&path).unwrap(), unchanged);
        assert_eq!(local_book.notes[1].caret, 0);
        assert_eq!(local_book.list_width, None);
        local::restore(&mut local_book);
        assert_eq!(local_book.notes[1].caret, 13);
        assert!(local_book.tree);
        assert_eq!(local_book.opened.as_deref(), Some("包装设计"));
        assert_eq!(local_book.notes[0].caret, 8);
        let preferred = local_book.list_width.unwrap();
        assert!((preferred - 312).abs() <= 1);
        assert_eq!(text(body), content);
        perform(h, Action::Wide);
        assert_eq!(with_window(|w| w.editor_x()), Some(15.));
        perform(h, Action::Wide);
        assert_eq!(with_window(|w| w.editor_x()), Some(preferred as f32 + 30.));
        perform(h, Action::Search);
        set_text(search, "样品");
        assert_eq!(with_window(|w| w.order.clone()).unwrap(), vec![Row::Note(0)]);
        perform(h, Action::Select(0));
        assert_eq!(
            caret(body),
            content.split_once("样品").unwrap().0.encode_utf16().count() + 2
        );
        assert!(with_window(|w| w.searching).unwrap());
        let _ = UpdateWindow(h);
        assert_eq!(
            with_window(|w| w.preview.as_mut()?.selected_text())
                .flatten()
                .as_deref(),
            Some("样品")
        );
        // Rename a shared tag, keep its expanded group and apply one palette
        // choice to both notes. Duplicate and cancelled edits must be harmless.
        perform(h, Action::Clear);
        let (popup, rename, dpi, group_anchor) = with_window(|w| {
            let i = w.groups.iter().position(|g| g.name == "包装设计").unwrap();
            let source = Action::Group(i);
            let anchor = w.tag_anchor(source).unwrap();
            w.edit_tag(source);
            (w.popup, w.rename, w.scale, anchor)
        })
        .unwrap();
        assert_eq!(GetFocus(), rename);
        assert!(IsWindowVisible(popup).as_bool());
        assert_eq!(text(rename), "包装设计");
        assert!(text(tag).is_empty());
        let check_anchor = |anchor: Rect| {
            let mut p = POINT::default();
            assert!(ClientToScreen(h, &mut p).as_bool());
            let mut panel = RECT::default();
            let mut field = RECT::default();
            GetWindowRect(popup, &mut panel).unwrap();
            GetWindowRect(rename, &mut field).unwrap();
            assert!(
                field.left > panel.left
                    && field.right < panel.right
                    && field.top > panel.top
                    && field.bottom < panel.bottom
            );
            assert_eq!(panel.left - p.x, (anchor.x * dpi).round() as i32);
            assert_eq!(panel.top - p.y, ((anchor.y + anchor.h + 5.) * dpi).round() as i32);
        };
        check_anchor(group_anchor);
        let click = |x: f32, y: f32| {
            send(
                popup,
                WM_LBUTTONDOWN,
                1,
                ((x * dpi).round() as isize) | (((y * dpi).round() as isize) << 16),
            )
        };
        for name in ["未分类", " # "] {
            set_text(rename, name);
            click(160., 119.);
            assert!(with_window(|w| w.tag_edit.is_some()).unwrap());
        }
        set_text(rename, "待确认");
        with_window(|w| assert!(w.tag_key(VK_RETURN)));
        assert!(with_window(|w| w.tag_edit.is_some() && w.book.current().belongs("包装设计")).unwrap());
        set_text(rename, "#外包装");
        click(118., 84.);
        click(160., 119.);
        assert!(!IsWindowVisible(popup).as_bool());
        assert!(flush());
        let edited = Database::open(&path).unwrap().snapshot();
        assert!(edited
            .notes
            .iter()
            .all(|n| n.belongs("外包装") && !n.belongs("包装设计")));
        assert_eq!(edited.color("外包装"), Some(2));
        assert_eq!(edited.tag_color("外包装"), crate::gfx::NAME_COLORS[2]);
        assert_eq!(edited.order("#外包装").len(), 2);
        with_window(|w| {
            assert_eq!(w.book.opened.as_deref(), Some("外包装"));
            w.edit_tag(Action::Chip(0));
        });
        check_anchor(with_window(|w| w.tag_anchor(Action::Chip(0)).unwrap()).unwrap());
        set_text(rename, "取消修改");
        click(20., 82.);
        with_window(|w| assert!(w.tag_key(VK_ESCAPE)));
        assert_eq!(with_window(|w| w.book.color("外包装")), Some(Some(2)));
        with_window(|w| w.edit_tag(Action::Chip(0)));
        set_text(rename, "包装设计");
        click(20., 82.);
        with_window(|w| assert!(w.tag_key(VK_RETURN)));
        assert!(flush());
        assert!(Database::open(&path).unwrap().snapshot().colors.is_empty());
        perform(h, Action::Search);
        set_text(search, "#包装");
        assert_eq!(with_window(|w| w.order.len()).unwrap(), 2);
        perform(h, Action::Clear);
        with_window(|w| {
            let group = |w: &Window, name: &str| w.groups.iter().position(|g| g.name == name).unwrap();
            let printing = group(w, "印刷资料");
            w.action(Action::Group(printing));
            assert_eq!(w.book.selected, 0);
            assert_eq!(w.order.iter().filter(|r| matches!(r, Row::Note(_))).count(), 1);
            w.action(Action::Group(printing));
            assert!(w.book.opened.is_none());
            w.action(Action::Chip(0));
            w.transfer(0, printing, true);
            assert_eq!(w.book.current().tags.len(), 3);
            w.transfer(0, group(w, "包装设计"), false);
            assert_eq!(w.book.current().tags, ["包装设计", "待确认"]);
            w.edit_tag(Action::Chip(1));
        })
        .unwrap();
        click(66., 84.);
        click(160., 119.);
        assert!(flush());
        let colored = Database::open(&path).unwrap().snapshot();
        assert_eq!(colored.color("待确认"), Some(0));
        assert_eq!(colored.current().body.as_ref(), content);
        with_window(|w| w.edit_tag(Action::Chip(1)));
        set_text(rename, "#包装设计");
        click(160., 119.);
        with_window(|w| {
            assert_eq!(w.book.current().tags, ["包装设计"]);
            assert!(w.book.colors.is_empty());
            assert!(!w.groups.iter().any(|g| g.name == "待确认"));
            w.action(Action::New);
            assert_eq!(w.book.current().tags, ["包装设计"]);
            w.action(Action::Select(0));
        })
        .unwrap();
        assert!(flush());
        assert!(Database::open(&path).unwrap().snapshot().colors.is_empty());
        perform(h, Action::Search);
        set_text(search, "印刷");
        assert_eq!(with_window(|w| w.order.clone()).unwrap(), vec![Row::Note(1)]);
        perform(h, Action::Clear);
        perform(h, Action::AddTag);
        set_text(tag, "未分类");
        with_window(|w| assert!(w.choices.is_empty())).unwrap();
        set_text(tag, "包装设计");
        with_window(|w| assert!(w.choices.is_empty())).unwrap();
        for i in 0..9 {
            enter_tag(&format!("测试组{i}"));
        }
        let scale = with_window(|w| w.scale).unwrap();
        SetWindowPos(
            h,
            None,
            0,
            0,
            (540. * scale) as i32,
            (320. * scale) as i32,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .unwrap();
        perform(h, Action::Tags);
        with_window(|w| w.scroll_to(0));
        let row_y = (156. * scale) as i32;
        let initial = top_line();
        wheel(body, 30, row_y, -120);
        let list_pos = with_window(|w| w.scroll).unwrap();
        assert!(list_pos > 0);
        assert_eq!(top_line(), initial);
        wheel(h, (460. * scale) as i32, (211. * scale) as i32, -120);
        assert_eq!(with_window(|w| w.scroll), Some(list_pos));
        wheel(body, 30, row_y, 120);
        assert_eq!(with_window(|w| w.scroll), Some(0));
        perform(h, Action::Search);
        set_text(search, "样品");
        with_window(|w| {
            let input = w.tag_layout.input;
            assert!(w.editor_x() < preferred as f32 + 30.);
            assert_eq!(w.book.list_width, Some(preferred));
            assert!(input.y <= 136. && (84.0..=165.0).contains(&input.w));
            assert!(input.x + input.w < w.size().0 as f32 / w.scale);
        })
        .unwrap();
        SetWindowPos(h, None, 0, 0, pw, ph, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE).unwrap();
        assert_eq!(with_window(|w| w.editor_x()), Some(preferred as f32 + 30.));
        perform(h, Action::Wide);
        assert!(with_window(|w| w.wide && !w.searching).unwrap());
        perform(h, Action::Preview);
        send(body, EM_SETSEL, 0, -1);
        send(
            body,
            windows::Win32::UI::Controls::EM_REPLACESEL,
            1,
            w!("关闭前最后修改").as_ptr() as isize,
        );
        assert!(with_window(|w| w.edited).unwrap());
        assert!(flush());
        send(h, WM_CLOSE, 0, 0);
        assert!(!IsWindowVisible(h).as_bool());
        let b = Database::open(&path).unwrap().snapshot();
        assert_eq!(b.current().body.as_ref(), "关闭前最后修改");
        assert!(b.bounds.is_none());
        DestroyWindow(h).unwrap();
        assert!(with_window(|_| ()).is_none());
        let reopened = Window::create(HWND::default(), Database::open(&path).unwrap()).unwrap();
        assert!(reopened.book.bounds.is_some());
        assert!(reopened.preview.is_some());
        assert_eq!(reopened.editor_x(), preferred as f32 + 30.);
        DestroyWindow(reopened.h).unwrap();
        drop(reopened);
        drop(g);
        CoUninitialize();
    }
}

#[test]
#[ignore = "requires Windows controls and isolated NOCK_TEST_APPDATA"]
fn undo_and_redo_follow_the_note_across_fields_and_switches() {
    let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
    let path = root.join("history.db");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let win = Window::create(HWND::default(), Database::create(&path, Book::default()).unwrap()).unwrap();
        let (h, title, body) = (win.h, win.title, win.body);
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        let step = |redo| with_window(|w| w.replay(redo)).unwrap();
        let check_menu = |field, undo, redo| {
            let menu = with_window(|w| edit_menu::build(w, field)).flatten().unwrap();
            for (id, label, enabled) in [
                (WM_UNDO, "撤销\tCtrl+Z", undo),
                (edit_menu::REDO, "重做\tCtrl+Y", redo),
            ] {
                let mut buf = [0; 64];
                let len = GetMenuStringW(menu, id, Some(&mut buf), MF_BYCOMMAND);
                assert_eq!(String::from_utf16_lossy(&buf[..len as usize]), label);
                assert_eq!(GetMenuState(menu, id, MF_BYCOMMAND) & MF_GRAYED.0 == 0, enabled);
            }
            DestroyMenu(menu).unwrap();
        };
        check_menu(body, false, false);
        paste_text(title, body, "标题");
        check_menu(title, true, false);
        edit_menu::execute(title, WM_UNDO);
        assert_eq!(text(title), "");
        check_menu(body, false, true);
        edit_menu::execute(body, edit_menu::REDO);
        assert_eq!(text(title), "标题");
        paste_text(body, body, "一📝");
        paste_text(body, body, "\n二");
        paste_text(body, body, "三");
        assert_eq!(text(body), "一📝\r\n二三");
        assert!(step(false));
        assert_eq!(text(body), "一📝\r\n二");
        check_menu(body, true, true);
        assert!(step(false));
        assert_eq!(text(body), "一📝");
        assert!(flush());
        perform(h, Action::New);
        check_menu(body, false, false);
        assert!(!step(false));
        paste_text(body, body, "独立");
        paste_text(body, body, "记录");
        assert!(step(false));
        assert_eq!(text(body), "独立");
        perform(h, Action::Select(0));
        perform(h, Action::Preview);
        assert!(step(false));
        assert_eq!(text(body), "");
        assert!(step(false));
        assert_eq!(text(title), "");
        assert!(!step(false));
        perform(h, Action::Wrap);
        let body = with_window(|w| w.body).unwrap();
        for _ in 0..4 {
            assert!(step(true));
        }
        assert!(!step(true));
        assert_eq!(text(title), "标题");
        assert_eq!(text(body), "一📝\r\n二三");
        assert!(step(false));
        paste_text(body, body, "新");
        assert!(!step(true));
        assert_eq!(text(body), "一📝\r\n二新");
        perform(h, Action::Select(1));
        perform(h, Action::Preview);
        assert!(step(true));
        assert_eq!(text(body), "独立记录");
        assert!(flush());
        let saved = Database::open(&path).unwrap().snapshot();
        assert_eq!(saved.notes[0].body.as_ref(), "一📝\r\n二新");
        assert_eq!(saved.notes[1].body.as_ref(), "独立记录");
        DestroyWindow(h).unwrap();
        CoUninitialize();
    }
}

#[test]
#[ignore = "requires Windows controls and isolated NOCK_TEST_APPDATA"]
fn markdown_preview_keeps_the_native_editor_and_undo_history() {
    let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
    let path = root.join("markdown.db");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let mut book = Book::default();
        book.notes[0].tags = vec!["MarkDown".into(), "WWWW中文排版测试Markdown".into()];
        let win = Window::create(HWND::default(), Database::create(&path, book).unwrap()).unwrap();
        let (h, title, body) = (win.h, win.title, win.body);
        let scale = win.scale;
        let original_zoom = win.book.zoom;
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
        SetWindowPos(
            h,
            None,
            -20000,
            -20000,
            (960. * scale) as i32,
            (720. * scale) as i32,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        )
        .unwrap();
        paste_text(title, body, "包装打样记录");
        let _ = SetFocus(Some(body));
        let md = "# 山药粉包装 · 第二版\n**净含量** 200 克，保质期 *12 个月*。\n> 印刷前请核对配料顺序。\n\n## 打样清单\n- [x] 确认正面配色\n- [ ] 校对背面文案\n- 旧版 ~~180 克~~ 改为 200 克\n---\n1. 检查条码\n2. 确认批次 `A-002`\n```text\nSKU = YAM-200\n```\n[参考资料](https://example.com)\n";
        paste_text(body, body, md);
        send(body, EM_SETSEL, 2, 7);
        let source = text(body);
        let paint = || {
            let _ = RedrawWindow(
                Some(h),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        };
        paint();
        let click = || {
            let pos = with_window(|w| {
                let r = w.hits.iter().find(|(_, a)| *a == Action::Preview).unwrap().0;
                ((r.cx() * w.scale) as i32 | (((r.cy() * w.scale) as i32) << 16)) as isize
            })
            .unwrap();
            send(h, WM_LBUTTONDOWN, 1, pos);
            send(h, WM_LBUTTONUP, 0, pos);
            paint();
        };
        click();
        assert_eq!(GetFocus(), h);
        assert!(!IsWindowVisible(body).as_bool());
        assert!(with_window(|w| w.preview.as_ref().unwrap().height > 150).unwrap());
        let (left, top) = with_window(|w| (w.editor_x() + 20., w.body_track.y)).unwrap();
        let point = |x: f32, y: f32| {
            (((left + x) * scale).round() as isize) | ((((top + y) * scale).round() as isize) << 16)
        };
        let selected = || with_window(|w| w.preview.as_mut().unwrap().selected_text()).flatten();
        let menu = with_window(|w| edit_menu::build(w, h)).flatten().unwrap();
        assert_ne!(GetMenuState(menu, WM_COPY, MF_BYCOMMAND) & MF_GRAYED.0, 0);
        DestroyMenu(menu).unwrap();
        send(h, WM_LBUTTONDOWN, 1, point(1., 16.));
        send(h, WM_MOUSEMOVE, 1, point(400., 16.));
        send(h, WM_LBUTTONUP, 0, point(400., 16.));
        paint();
        assert_eq!(selected().as_deref().unwrap().trim_end(), "山药粉包装 · 第二版");
        let menu = with_window(|w| edit_menu::build(w, h)).flatten().unwrap();
        assert_eq!(GetMenuState(menu, WM_COPY, MF_BYCOMMAND) & MF_GRAYED.0, 0);
        assert_eq!(GetMenuItemCount(Some(menu)), 2);
        DestroyMenu(menu).unwrap();
        edit_menu::execute(h, EM_SETSEL);
        let rendered = selected().unwrap();
        assert!(rendered.starts_with("山药粉包装 · 第二版\r\n净含量 200 克"));
        assert!(rendered.contains("SKU = YAM-200\r\n参考资料"));
        assert!(!rendered.contains("https://"));
        send(h, WM_LBUTTONDOWN, 1, point(5., 16.));
        send(h, WM_LBUTTONUP, 0, point(5., 16.));
        assert!(selected().is_none());
        with_window(|w| {
            let g = &w.surface.as_ref().unwrap().2;
            for (i, tag) in w.book.current().tags.iter().enumerate() {
                let r = w.tag_anchor(Action::Chip(i)).unwrap();
                let del = w.hits.iter().find(|(_, a)| *a == Action::Remove(i)).unwrap().0;
                let text = g.text_width(&format!("#{tag}"), &g.fonts.tab);
                assert!(r.x + 8. + text < del.x);
                let input = w.tag_layout.input;
                assert!(input.y > r.y || input.x >= r.x + r.w);
            }
        })
        .unwrap();
        let link_y = with_window(|w| {
            let p = w.preview.as_ref().unwrap();
            (0..w.body_track.h as i32).find(|&y| p.link_at(left + 2., top + y as f32).is_some())
        })
        .flatten()
        .unwrap() as f32
            + 6.;
        send(h, WM_LBUTTONDOWN, 1, point(2., link_y));
        assert!(matches!(with_window(|w| w.pressed), Some(Some(Action::Link(..)))));
        send(h, WM_MOUSEMOVE, 1, point(175., link_y));
        send(h, WM_LBUTTONUP, 0, point(175., link_y));
        assert_eq!(selected().as_deref().unwrap().trim(), "参考资料");
        assert!(flush());
        assert_eq!(
            Database::open(&path).unwrap().snapshot().current().body.as_ref(),
            source
        );
        click();
        assert_eq!(GetFocus(), body);
        assert_eq!(selection(body), (2, 7));
        assert_eq!(text(body), source);
        send(body, WM_UNDO, 0, 0);
        assert!(text(body).is_empty());
        send(body, WM_CHAR, 25, 0);
        assert_eq!(text(body), source);
        send(body, EM_SETSEL, 0, -1);
        paste_text(body, body, include_str!("../../docs/notes-markdown.md"));
        click();
        let button =
            |a: Action| with_window(|w| w.hits.iter().find(|(_, v)| *v == a).map(|(r, _)| *r)).flatten();
        let toggle = button(Action::CodeWrap(1)).unwrap();
        let copy = button(Action::BlockCopy(1)).unwrap();
        assert!(with_window(|w| w
            .preview
            .as_ref()
            .unwrap()
            .copy_text(1)
            .unwrap()
            .starts_with("def greet(name):\r\n    message"))
        .unwrap());
        assert!(copy.x > toggle.x);
        assert!(button(Action::BlockScroll(1)).is_none());
        let at = ((toggle.cx() * scale) as i32 | (((toggle.cy() * scale) as i32) << 16)) as isize;
        let toggle_code = || {
            send(h, WM_LBUTTONDOWN, 1, at);
            send(h, WM_LBUTTONUP, 0, at);
            paint();
        };
        toggle_code();
        let horizontal = button(Action::BlockScroll(1)).unwrap();
        assert!(horizontal.w > 100.);
        assert!(with_window(|w| w
            .preview
            .as_mut()
            .unwrap()
            .pan(horizontal.cx(), horizontal.cy(), 100.))
        .unwrap());
        paint();
        toggle_code();
        assert!(button(Action::BlockScroll(1)).is_none());
        click();
        send(body, EM_SETSEL, 0, -1);
        paste_text(body, body, &md.repeat(80));
        click();
        let old = with_window(|w| w.preview.as_ref().unwrap().height).unwrap();
        with_window(|w| w.set_zoom(130));
        paint();
        assert!(with_window(|w| w.preview.as_ref().unwrap().height > old).unwrap());
        SetWindowPos(
            h,
            None,
            0,
            0,
            680,
            480,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOZORDER,
        )
        .unwrap();
        paint();
        assert!(!IsWindowVisible(body).as_bool());
        let keypress = |vk: VIRTUAL_KEY| {
            assert!(key(&MSG {
                hwnd: h,
                message: WM_KEYDOWN,
                wParam: WPARAM(vk.0 as usize),
                ..Default::default()
            }))
        };
        keypress(VK_END);
        let (_, first, max) = with_window(|w| w.body_scroll().unwrap()).unwrap();
        assert!(first == max && max > 0);
        with_window(|w| w.drag_body((w.body_track.y * w.scale) as i32, true));
        assert_eq!(with_window(|w| w.body_scroll().unwrap().1), Some(0));
        keypress(VK_ESCAPE);
        assert!(IsWindowVisible(body).as_bool());
        with_window(|w| w.set_zoom(original_zoom));
        paint();
        click();
        perform(h, Action::New);
        assert!(with_window(|w| w.preview.is_none()).unwrap());
        assert!(IsWindowVisible(body).as_bool());
        assert!(text(body).is_empty());
        perform(h, Action::Select(0));
        assert!(with_window(|w| w.preview.is_some()).unwrap());
        assert!(!IsWindowVisible(body).as_bool());
        assert!(flush());
        DestroyWindow(h).unwrap();
        CoUninitialize();
    }
}
