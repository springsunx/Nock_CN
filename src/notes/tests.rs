use super::*;
use windows::Win32::System::Com::*;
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
                db.save(book).is_ok()
            })
            .unwrap(),
        );
        WINDOW.with(|slot| *slot.borrow_mut() = Some(win));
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
        assert!(with_window(|w| w.failed && w.dirty).unwrap());
        drop(lock);
        assert!(flush());
        let saved = Database::open(&path).unwrap().snapshot();
        assert_eq!(saved.current().title, "重试保存");
        assert!(!saved.current().pinned);
        perform(h, Action::Pin);
        hide(h);
        assert!(Database::open(&path).unwrap().snapshot().current().pinned);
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
        paste_text(title, body, "开头\n\n二\r三\r\n📝\u{2028}四\u{2029}五\n");
        let expected = "开头\r\n\r\n二\r\n三\r\n📝\r\n四\r\n五\r\n";
        assert_eq!(text(title), "");
        assert_eq!(text(body), expected);
        send(body, EM_SETSEL, 0, 2);
        paste_text(body, body, "A\nB");
        assert_eq!(text(body), expected.replacen("开头", "A\r\nB", 1));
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
        perform(h, Action::Select(0));
        assert!(flush());
        assert_eq!(
            Database::open(&path).unwrap().snapshot().notes[1].body.as_ref(),
            "中文 📝\r\n".repeat(8000)
        );
        assert_eq!(caret(body), 8);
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
        assert!(flush());
        let (pw, ph) = with_window(|w| {
            assert_eq!(w.book.current().tags, ["包装设计", "待确认"]);
            assert_eq!(w.book.notes[1].tags, ["包装设计", "印刷资料"]);
            assert_eq!(w.book.opened.as_deref(), Some("包装设计"));
            assert_eq!(w.order.iter().filter(|r| matches!(r, Row::Note(_))).count(), 2);
            assert!(w.book.current().pinned);
            assert_eq!(w.tag_layout().input.w, 165.);
            w.size()
        })
        .unwrap();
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
                    .any(|pixel| pixel[1] > 150 && pixel[2] > 150)
            });
            assert!(ink, "missing text in the body after relayout");
        };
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
        let preferred = Database::open(&path).unwrap().snapshot().list_width.unwrap();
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
            w.action(Action::Remove(1));
            assert!(!w.groups.iter().any(|g| g.name == "待确认"));
            w.action(Action::New);
            assert_eq!(w.book.current().tags, ["包装设计"]);
            w.action(Action::Select(0));
        })
        .unwrap();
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
        perform(h, Action::Search);
        set_text(search, "样品");
        with_window(|w| {
            let input = w.tag_layout().input;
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
        send(body, EM_SETSEL, 0, -1);
        send(
            body,
            windows::Win32::UI::Controls::EM_REPLACESEL,
            1,
            w!("关闭前最后修改").as_ptr() as isize,
        );
        assert!(with_window(|w| w.edited).unwrap());
        send(h, WM_CLOSE, 0, 0);
        let b = Database::open(&path).unwrap().snapshot();
        assert_eq!(b.current().body.as_ref(), "关闭前最后修改");
        assert!(b.bounds.is_some());
        DestroyWindow(h).unwrap();
        assert!(with_window(|_| ()).is_none());
        let reopened = Window::create(HWND::default(), Database::open(&path).unwrap()).unwrap();
        assert_eq!(reopened.editor_x(), preferred as f32 + 30.);
        DestroyWindow(reopened.h).unwrap();
        drop(reopened);
        drop(g);
        CoUninitialize();
    }
}
