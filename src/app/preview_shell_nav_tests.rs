use super::*;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

#[test]
#[ignore = "isolated offscreen ExplorerBrowser with temporary files; no live desktop or clipboard changes"]
fn native_shell_initials_follow_visible_order_cycle_once_and_refresh_after_rename() {
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
    let folder = PathBuf::from(profile).join("shell-initials");
    std::fs::create_dir_all(&folder).unwrap();
    let filenames = [
        "背景.txt",
        "Beach.txt",
        "报告.txt",
        "book.txt",
        "重庆.txt",
        "2026报告.txt",
        "【合同】.txt",
    ];
    for name in filenames {
        std::fs::write(folder.join(name), "fixture").unwrap();
    }
    unsafe {
        OleInitialize(None).unwrap();
        let host = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            w!("Initials fixture"),
            WS_POPUP,
            -32000,
            -32000,
            640,
            480,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let browser: IExplorerBrowser =
            CoCreateInstance(&ExplorerBrowser, None, CLSCTX_INPROC_SERVER).unwrap();
        let settings = FOLDERSETTINGS {
            ViewMode: FVM_DETAILS.0 as u32,
            fFlags: FWF_NOBROWSERVIEWSTATE.0 as u32,
        };
        browser
            .Initialize(
                host,
                &RECT {
                    left: 0,
                    top: 0,
                    right: 640,
                    bottom: 480,
                },
                Some(&settings),
            )
            .unwrap();
        browser
            .SetPropertyBag(w!("NockPreviewInitialsFixture"))
            .unwrap();
        let absolute = std::fs::canonicalize(&folder).unwrap();
        let text = absolute.to_string_lossy();
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
        let mut pidl = std::ptr::null_mut();
        SHParseDisplayName(&HSTRING::from(text), None, &mut pidl, 0, None).unwrap();
        browser.BrowseToIDList(pidl, SBSP_ABSOLUTE).unwrap();
        let pump = || {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        let view: IFolderView2 = loop {
            pump();
            if let Ok(view) = browser.GetCurrentView::<IFolderView2>() {
                if view.ItemCount(SVGIO_ALLVIEW).ok() == Some(filenames.len() as i32) {
                    break view;
                }
            }
            assert!(Instant::now() < deadline, "fixture folder did not load");
            std::thread::sleep(Duration::from_millis(10));
        };
        let names: Vec<_> = (0..filenames.len())
            .map(|i| item_name(&view, i as i32).unwrap())
            .collect();
        let book = names.iter().position(|name| name == "book.txt").unwrap();
        view.SelectItem(
            book as i32,
            (SVSI_SELECT.0 | SVSI_FOCUSED.0 | SVSI_DESELECTOTHERS.0 | SVSI_SELECTIONMARK.0) as u32,
        )
        .unwrap();
        pump();
        let mut cache = preview_nav::Index::default();
        let mut visited = std::collections::HashSet::new();
        for _ in 0..4 {
            select_commands(&view, &[preview_nav::command(b'B')], &mut cache).unwrap();
            pump();
            let (_, index, _) = selection(&view, 0).unwrap();
            visited.insert(names[index - 1].clone());
        }
        assert_eq!(
            visited,
            ["背景.txt", "Beach.txt", "报告.txt", "book.txt"]
                .map(str::to_owned)
                .into_iter()
                .collect()
        );
        assert_eq!(selection(&view, 0).unwrap().1 - 1, book);
        assert_eq!(
            (0..filenames.len())
                .map(|i| item_name(&view, i as i32).unwrap())
                .collect::<Vec<_>>(),
            names
        );
        for (key, name) in [
            (b'C', "重庆.txt"),
            (b'Z', "重庆.txt"),
            (b'2', "2026报告.txt"),
            (b'H', "【合同】.txt"),
        ] {
            select_commands(&view, &[preview_nav::command(key)], &mut cache).unwrap();
            pump();
            let (_, index, _) = selection(&view, 0).unwrap();
            assert_eq!(item_name(&view, index as i32 - 1).unwrap(), name);
        }
        let before = selection(&view, 0).unwrap();
        select_commands(
            &view,
            &[preview_nav::command(b'B'), preview_nav::RESET],
            &mut cache,
        )
        .unwrap();
        assert_eq!(selection(&view, 0).unwrap(), before);
        std::fs::rename(folder.join("背景.txt"), folder.join("草稿.txt")).unwrap();
        let shell: IShellView = browser.GetCurrentView().unwrap();
        shell.Refresh().unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            pump();
            if (0..filenames.len())
                .any(|i| item_name(&view, i as i32).as_deref() == Some("草稿.txt"))
            {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        select_commands(&view, &[preview_nav::command(b'B')], &mut cache).unwrap();
        pump();
        let (_, index, _) = selection(&view, 0).unwrap();
        assert!(matches!(
            item_name(&view, index as i32 - 1).unwrap().as_str(),
            "Beach.txt" | "报告.txt" | "book.txt"
        ));
        assert!(folder.join("草稿.txt").exists());
        for name in filenames {
            if name != "背景.txt" {
                assert_eq!(
                    std::fs::read_to_string(folder.join(name)).unwrap(),
                    "fixture"
                );
            }
        }
        drop(shell);
        drop(view);
        browser.Destroy().unwrap();
        drop(browser);
        CoTaskMemFree(Some(pidl.cast()));
        DestroyWindow(host).unwrap();
        OleUninitialize();
    }
}
