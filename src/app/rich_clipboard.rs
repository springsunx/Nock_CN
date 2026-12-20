//! KDocs image cells offer DISPIMG text plus an expiring image URL in CF_HTML.
//! Snapshot only while the copy is current; fetch/decode on the background worker.
use super::*;
use windows::Win32::Networking::WinHttp::*;

const HTML_LIMIT: usize = 4 * 1024 * 1024;
const IMAGE_LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct Request {
    pub seq: u32,
    pub attempt: usize,
    pub text: String,
    pub html: Vec<u8>,
}
pub(super) struct Response {
    pub seq: u32,
    pub attempt: usize,
    pub text: String,
    pub image: Option<(Frame, Vec<u8>)>,
}

pub(super) fn retry_delay(attempt: usize) -> Option<u32> {
    [120, 300, 700, 1500].get(attempt).copied()
}

pub(super) fn is_dispimg(text: &str) -> bool {
    let upper = text.trim().to_ascii_uppercase();
    let formula = upper.strip_prefix('=').unwrap_or(&upper).trim_start();
    let formula = formula.strip_prefix("_XLFN.").unwrap_or(formula);
    let Some(args) = formula.strip_prefix("DISPIMG(") else {
        return false;
    };
    let Some(args) = args.strip_prefix('"') else {
        return false;
    };
    let Some((id, tail)) = args.split_once('"') else {
        return false;
    };
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        && matches!(tail.trim().replace(' ', "").as_str(), ",1)" | ";1)")
}

pub(super) fn snapshot(owner: HWND, seq: u32) -> Option<(Vec<u8>, u32)> {
    let id = unsafe { RegisterClipboardFormatW(w!("HTML Format")) };
    Frame::read_format(owner, seq, id, |h| unsafe {
        let mem = HGLOBAL(h.0);
        let len = GlobalSize(mem);
        if !(1..=HTML_LIMIT).contains(&len) {
            return None;
        }
        let ptr = GlobalLock(mem);
        if ptr.is_null() {
            return None;
        }
        let data = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
        let _ = GlobalUnlock(mem);
        Some(data)
    })
}

// A deliberately small HTML attribute scanner: no browser, script execution,
// local file access, or general-purpose fetching of arbitrary web resources.
fn image_path(data: &[u8]) -> Option<String> {
    if data.len() > HTML_LIMIT {
        return None;
    }
    let data = data.split(|&b| b == 0).next()?;
    let html = std::str::from_utf8(data).ok()?;
    let offset = |name: &str| {
        html.lines()
            .take(10)
            .find_map(|line| line.strip_prefix(name))?
            .trim()
            .parse::<usize>()
            .ok()
    };
    let html = match (offset("StartFragment:"), offset("EndFragment:")) {
        (Some(start), Some(end)) => html.get(start..end)?,
        (None, None) => html,
        _ => return None,
    };
    let mut rest = html;
    let mut src = None;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            rest = comment.get(comment.find("-->")? + 3..)?;
            continue;
        }
        if rest.starts_with(['/', '!', '?']) {
            rest = rest.get(rest.find('>')? + 1..)?;
            continue;
        }
        let name_end = rest
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len());
        let name = &rest[..name_end];
        let mut attrs = &rest[name_end..];
        let mut found = None;
        loop {
            attrs = attrs.trim_start();
            if let Some(tail) = attrs.strip_prefix('>') {
                rest = tail;
                break;
            }
            if let Some(tail) = attrs.strip_prefix("/>") {
                rest = tail;
                break;
            }
            if attrs.is_empty() {
                return None;
            }
            let end = attrs
                .find(|c: char| c.is_ascii_whitespace() || matches!(c, '=' | '>' | '/'))
                .unwrap_or(attrs.len());
            if end == 0 {
                return None;
            }
            let key = &attrs[..end];
            attrs = attrs[end..].trim_start();
            if !attrs.starts_with('=') {
                continue;
            }
            attrs = attrs[1..].trim_start();
            let value;
            if let Some(quote) = attrs.chars().next().filter(|c| matches!(c, '\'' | '"')) {
                attrs = &attrs[1..];
                let end = attrs.find(quote)?;
                value = &attrs[..end];
                attrs = &attrs[end + 1..];
            } else {
                let end = attrs
                    .find(|c: char| c.is_ascii_whitespace() || c == '>')
                    .unwrap_or(attrs.len());
                value = &attrs[..end];
                attrs = &attrs[end..];
            }
            if key.eq_ignore_ascii_case("src") {
                if found.is_some() {
                    return None;
                }
                found = Some(value);
            }
        }
        if name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style") {
            let close = format!("</{}>", name.to_ascii_lowercase());
            let end = rest
                .as_bytes()
                .windows(close.len())
                .position(|candidate| candidate.eq_ignore_ascii_case(close.as_bytes()))?;
            rest = &rest[end + close.len()..];
            continue;
        }
        if name.eq_ignore_ascii_case("img") {
            if src.is_some() {
                return None;
            } // A single DISPIMG must identify one image.
            src = Some(found?);
        }
    }
    kdocs_path(src?)
}

fn kdocs_path(url: &str) -> Option<String> {
    let url = url.trim();
    // KDocs appends an empty query marker to its copied object URLs.
    let url = url.strip_suffix('?').unwrap_or(url);
    let url = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = url.split_once('/')?;
    if !host.eq_ignore_ascii_case("www.kdocs.cn") || path.len() > 4096 {
        return None;
    }
    let path = path.strip_prefix("api/v3/office/copy/")?;
    let (token, object) = path.split_once("/attach/object/")?;
    let safe = |s: &str| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'=' | b'+' | b'.' | b'~')
            })
    };
    if !safe(token)
        || !safe(object)
        || token == "."
        || token == ".."
        || object == "."
        || object == ".."
    {
        return None;
    }
    Some(format!(
        "/api/v3/office/copy/{token}/attach/object/{object}"
    ))
}

struct Internet(*mut std::ffi::c_void);
impl Internet {
    fn new(handle: *mut std::ffi::c_void) -> Option<Self> {
        (!handle.is_null()).then_some(Self(handle))
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn fetch(path: &str) -> Option<Vec<u8>> {
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Nock/0.13"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 3000, 3000, 3000, 5000).ok()?;
        let connection = Internet::new(WinHttpConnect(session.0, w!("www.kdocs.cn"), 443, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            w!("https://www.kdocs.cn/"),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        for (option, value) in [
            (
                WINHTTP_OPTION_REDIRECT_POLICY,
                WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
            ),
            (
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            ),
        ] {
            WinHttpSetOption(Some(request.0), option, Some(&value.to_ne_bytes())).ok()?;
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
        let mut status = 0u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()?;
        if status != 200 {
            #[cfg(test)]
            if std::env::var_os("NOCK_TEST_RICH_BATCH").is_some() {
                println!("HTTP status {status}");
            }
            return None;
        }
        let started = Instant::now();
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 32 * 1024];
        loop {
            if started.elapsed().as_secs() >= 15 {
                return None;
            }
            let mut read = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .ok()?;
            if read == 0 {
                break;
            }
            if bytes.len() + read as usize > IMAGE_LIMIT {
                return None;
            }
            bytes.try_reserve(read as usize).ok()?;
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
        #[cfg(test)]
        if std::env::var_os("NOCK_TEST_RICH_BATCH").is_some() {
            println!("HTTP status {status}, {} bytes", bytes.len());
        }
        (!bytes.is_empty()).then_some(bytes)
    }
}

pub(super) fn convert(request: Request) -> Response {
    convert_with(request, fetch)
}

fn convert_with(request: Request, download: impl FnOnce(&str) -> Option<Vec<u8>>) -> Response {
    let image = (|| {
        if !is_dispimg(&request.text) {
            return None;
        }
        let path = image_path(&request.html)?;
        let bytes = download(&path)?;
        if bytes.len() > IMAGE_LIMIT {
            return None;
        }
        crate::icon_work::with_gfx(|gfx| {
            let frame = Frame::from_encoded(&gfx.wic, &bytes, LIMIT, false)?;
            let png = frame.png(&gfx.wic)?;
            Some((frame, png))
        })
        .flatten()
    })();
    Response {
        seq: request.seq,
        attempt: request.attempt,
        text: request.text,
        image,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const URL: &str = "http://www.kdocs.cn/api/v3/office/copy/test_token/attach/object/image_id";
    const TEXT: &str = "=DISPIMG(\"ID_test\",1)";

    #[test]
    #[ignore = "explicit manual KDocs multi-copy test; isolated APPDATA; copies only, never pastes or changes source documents"]
    fn live_dispimg_multiple_copies() {
        assert_eq!(std::env::var("NOCK_TEST_RICH_BATCH").as_deref(), Ok("1"));
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let mut app = App::new(hwnd, 1.).unwrap();
        let mut seen = unsafe { GetClipboardSequenceNumber() };
        let count: usize = std::env::var("NOCK_TEST_RICH_COUNT")
            .unwrap_or("4".into())
            .parse()
            .unwrap();
        let mut failures = 0;
        println!("READY for {count} separate copies");
        for sample in 1..=count {
            let waiting = Instant::now();
            loop {
                assert!(
                    waiting.elapsed().as_secs() < 180,
                    "waiting for copy {sample}"
                );
                let seq = unsafe { GetClipboardSequenceNumber() };
                if seq != seen {
                    seen = seq;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let before = app.clips.len();
            let started = Instant::now();
            app.on_clipboard();
            loop {
                let seq = unsafe { GetClipboardSequenceNumber() };
                if seq != seen {
                    seen = seq;
                    app.on_clipboard();
                }
                app.on_rich_clipboard_ready();
                let mut msg = MSG::default();
                while unsafe { PeekMessageW(&mut msg, Some(hwnd), WM_TIMER, WM_TIMER, PM_REMOVE) }
                    .as_bool()
                {
                    if msg.wParam.0 == T_CLIP_RETRY {
                        app.retry_clipboard();
                    }
                }
                if app.clips.len() > before || started.elapsed().as_secs() >= 45 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let picture = app
                .clips
                .first()
                .filter(|_| app.clips.len() > before)
                .and_then(|k| app.pictures.items.get(k));
            if let Some(picture) = picture {
                println!(
                    "SAMPLE {sample}: IMAGE {:?} working {}x{} in {:.2}s",
                    picture.frame.original_size,
                    picture.frame.w,
                    picture.frame.h,
                    started.elapsed().as_secs_f32()
                );
                assert_eq!(
                    ClipboardImage::prepare(&picture.frame, Some(&app.gfx.wic))
                        .blocks()
                        .len(),
                    3
                );
            } else {
                failures += 1;
                let key = app.clips.first().map(String::as_str).unwrap_or("");
                println!(
                    "SAMPLE {sample}: TEXT/EMPTY in {:.2}s; text chars {}, DISPIMG {}, file {}",
                    started.elapsed().as_secs_f32(),
                    key.chars().count(),
                    is_dispimg(key),
                    key.starts_with("\0文件:")
                );
            }
            println!("READY for next copy");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
        drop(app);
        unsafe {
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
        }
        assert_eq!(failures, 0, "some first-copy image captures failed");
    }
    #[test]
    fn dispimg_formula_and_html_are_narrowly_recognized() {
        for s in [
            TEXT,
            " =_xlfn.dispimg(\"ID_test\", 1) ",
            "DISPIMG(\"ID_x\";1)",
        ] {
            assert!(is_dispimg(s));
        }
        for s in [
            "ordinary text",
            "说明 DISPIMG(\"ID_x\",1)",
            "=DISPIMG(\"ID_x\",1)+1",
            "=DISPIMG(\"\",1)",
            "=DISPIMG(\"ID_x\",1)\tother",
        ] {
            assert!(!is_dispimg(s));
        }
        let html = format!("<table><tr><td><IMG width='1' SRC=\"{URL}\"></td></tr></table>");
        assert_eq!(image_path(html.as_bytes()), kdocs_path(URL));
        let header = "StartFragment:0000000000\r\nEndFragment:0000000000\r\n";
        let clipped = format!(
            "StartFragment:{:010}\r\nEndFragment:{:010}\r\n{html}<img src='ignored'>",
            header.len(),
            header.len() + html.len()
        );
        assert_eq!(image_path(clipped.as_bytes()), kdocs_path(URL));
        assert_eq!(
            image_path(format!("<img src='{URL}?'>").as_bytes()),
            kdocs_path(URL)
        );
        assert_eq!(
            image_path(
                format!(
                    "<html><head><style>.x {{color:red}}</style></head><body>{html}</body></html>"
                )
                .as_bytes()
            ),
            kdocs_path(URL)
        );
        assert!(image_path(format!("{html}<img src='{URL}'>").as_bytes()).is_none());
        assert!(image_path(format!("<!--<img src='{URL}'>-->").as_bytes()).is_none());
        assert!(image_path(b"StartFragment:9999\r\nEndFragment:99999\r\n<img src='x'>").is_none());
        for url in [
            "file:///C:/secret.png",
            "http://127.0.0.1/a",
            "https://www.kdocs.cn.evil/a",
            "https://www.kdocs.cn@evil/a",
            "https://www.kdocs.cn/api/v3/office/copy/../attach/object/..",
        ] {
            assert!(kdocs_path(url).is_none());
        }
    }

    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; synthetic clipboard data only"]
    fn dispimg_converts_to_png_dib_preserves_original_and_ignores_stale_results() {
        let root = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(root));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let sample = Frame::new(3, 2).unwrap();
        let png = sample.png(&app.gfx.wic).unwrap();
        let request = || Request {
            seq: 7,
            attempt: 0,
            text: TEXT.into(),
            html: format!("<img src='{URL}'>").into_bytes(),
        };
        let response = convert_with(request(), |_| Some(png.clone()));
        let (frame, exported) = response.image.as_ref().unwrap();
        assert_eq!(exported, &png);
        let formats = ClipboardImage::prepare(frame, Some(&app.gfx.wic));
        assert_eq!(formats.blocks().len(), 3);
        assert_eq!((Frame::from_dib(&formats.dib).unwrap().w, frame.h), (3, 2));
        app.pictures.rich_seq = Some(7);
        app.finish_rich_clipboard(response, 8, false);
        assert!(app.clips.is_empty());
        app.pictures.rich_seq = Some(7);
        app.finish_rich_clipboard(convert_with(request(), |_| Some(png.clone())), 7, false);
        assert_eq!(app.pictures.items.len(), 1);
        app.pictures.rich_seq = Some(7);
        app.finish_rich_clipboard(convert_with(request(), |_| None), 7, false);
        assert_eq!(app.pictures.incoming, Some((7, 1)));
        assert_ne!(
            app.clips[0], TEXT,
            "a transient failure must not record formula text"
        );
        let mut last = request();
        last.attempt = 4;
        app.pictures.rich_seq = Some(7);
        app.finish_rich_clipboard(convert_with(last, |_| None), 7, false);
        assert_eq!(app.clips[0], TEXT);
        app.pictures.rich_seq = Some(7);
        let count = app.clips.len();
        app.finish_rich_clipboard(
            convert_with(request(), |_| Some(b"not an image".to_vec())),
            7,
            true,
        );
        assert_eq!(app.clips.len(), count);
        let source = Frame::new(4096, 6144).unwrap();
        let original = source.png(&app.gfx.wic).unwrap();
        drop(source);
        let bounded = Frame::from_png(&app.gfx.wic, &original, LIMIT).unwrap();
        assert_eq!(bounded.original_size, Some((4096, 6144)));
        assert!(bounded.w * bounded.h <= 8 * 1024 * 1024);
        assert_eq!(bounded.png(&app.gfx.wic).unwrap(), original);
        assert_eq!(bounded.preview_bytes()[..2], *b"BM");
        assert!(bounded.size() <= LIMIT);
        app.add_picture(bounded, "金山文档图片", Some(&original));
        assert!(app.pictures.items[&app.clips[0]].label.ends_with("4096 × 6144"));
        app.preview_picture(0);
        app.wait_for_preview();
        let preview = app.preview.as_ref().unwrap();
        assert!(preview.has_image());
        assert_eq!(preview.image_caption(), "剪贴板图片    4096 × 6144");
        assert_eq!(preview.image_dimensions(), Some((4096, 6144)), "preview must decode the original pixels, not just relabel a smaller copy");
        app.close_preview();
        let unavailable = crate::app::viewer::FileData {
            image: Some(original.clone()),
            display_dimensions: Some((4096, 6144)),
            ..Default::default()
        };
        assert!(crate::app::viewer::Viewer::from_file(app.hwnd, app.mon, unavailable, false, (1, 1), None).is_none(),
            "a failed original decode must not fall back to a smaller image with an original-size caption");
        let ready = super::prepare_paste(super::PasteJob { key: app.clips[0].clone(), png: original.clone(), sequence: 80, destination: Some(40) });
        assert!(ready.current(80, Some(40)));
        assert!(!ready.current(81, Some(40)) && !ready.current(80, Some(41)));
        let image = ready.image.unwrap();
        assert_eq!(image.png.as_ref().unwrap(), &original);
        let int = |at| i32::from_le_bytes(image.dib[at..at + 4].try_into().unwrap());
        assert_eq!((int(4), int(8)), (4096, 6144), "DIB and PNG must have the same dimensions");
        assert_eq!(image.dib.len(), 40 + 4096 * 3 * 6144);
        drop(image);
        let sequence = unsafe { GetClipboardSequenceNumber() };
        let key = app.clips[0].clone();
        app.expanded = true;
        app.cfg.auto_close = true;
        app.pinned = false;
        app.paste_clip(key, false);
        assert!(app.picture_copy_pending());
        assert!(!app.can_auto_close(), "auto-close must not cancel a paste while original pixels are being prepared");
        app.expanded = false;
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        while app.picture_copy_pending() {
            app.on_picture_paste_ready();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, sequence, "closing the panel must cancel the pending paste without changing the clipboard");
        crate::icon_work::clear_thread_cache();
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    #[ignore = "requires isolated APPDATA and native drawing; synthetic data only"]
    fn dispimg_retry_recovers_without_another_copy_and_stops_after_limit() {
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let png = Frame::new(2, 3).unwrap().png(&app.gfx.wic).unwrap();
        let request = |seq, attempt| Request {
            seq,
            attempt,
            text: TEXT.into(),
            html: format!("<img src='{URL}'>").into_bytes(),
        };
        for attempt in 0..3 {
            app.pictures.rich_seq = Some(70);
            app.finish_rich_clipboard(convert_with(request(70, attempt), |_| None), 70, false);
            assert!(app.clips.is_empty());
            assert_eq!(app.pictures.received_seq, None);
            assert_eq!(app.pictures.take_retry(70), Some((70, attempt + 1)));
        }
        app.pictures.rich_seq = Some(70);
        app.finish_rich_clipboard(convert_with(request(70, 3), |_| Some(png)), 70, false);
        assert_eq!(app.pictures.items.len(), 1);
        assert_eq!(app.pictures.received_seq, Some(70));
        assert!(app.pictures.incoming.is_none());
        // Missing/busy HTML reads use the same bounded timer policy.
        assert!(app.defer_rich_clipboard(71, 0));
        assert_eq!(app.pictures.take_retry(72), None);
        let before = app.clips.len();
        for attempt in 0..=4 {
            app.pictures.rich_seq = Some(72);
            app.finish_rich_clipboard(
                convert_with(request(72, attempt), |_| Some(Vec::new())),
                72,
                false,
            );
            if attempt < 4 {
                assert_eq!(app.clips.len(), before);
                assert_eq!(app.pictures.take_retry(72), Some((72, attempt + 1)));
            }
        }
        assert_eq!(app.clips[0], TEXT);
        assert_eq!(app.clips.len(), before + 1);
        assert!(!app.defer_rich_clipboard(72, 4));
        let before = app.clips.len();
        app.pictures.rich_seq = Some(80);
        app.finish_rich_clipboard(convert_with(request(80, 0), |_| None), 81, false);
        assert_eq!(app.clips.len(), before);
        assert!(
            app.pictures.incoming.is_none(),
            "stale results must not restart retries"
        );
        drop(app);
        crate::icon_work::clear_thread_cache();
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    #[ignore = "explicit live KDocs clipboard read and isolated APPDATA; never changes clipboard or sends messages"]
    fn live_dispimg_clipboard_converts_without_changing_source() {
        assert_eq!(
            std::env::var("NOCK_TEST_RICH_CLIPBOARD").as_deref(),
            Ok("1")
        );
        let root = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(root));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let seq = unsafe { GetClipboardSequenceNumber() };
        let text = sys::clipboard_text(HWND::default()).unwrap();
        assert!(is_dispimg(&text));
        let (html, seq) = snapshot(HWND::default(), seq).unwrap();
        assert!(image_path(&html).is_some(), "parse live CF_HTML image path");
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let started = Instant::now();
        app.on_clipboard();
        assert!(
            started.elapsed().as_secs_f32() < 1.,
            "image acquisition must leave the UI thread promptly"
        );
        assert_eq!(app.pictures.rich_seq, Some(seq));
        app.on_clipboard(); // Duplicate notifications must not submit again.
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        while app.pictures.rich_seq.is_some() {
            assert!(
                Instant::now() < deadline,
                "background image acquisition timed out"
            );
            app.on_rich_clipboard_ready();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(app.clips.len(), 1);
        let picture = app
            .pictures
            .items
            .get(&app.clips[0])
            .expect("KDocs image must be recorded as a picture, not formula text");
        assert!(picture.thumb.is_some());
        let frame = &picture.frame;
        let png = frame.png(&app.gfx.wic).unwrap();
        let formats = ClipboardImage::prepare(frame, Some(&app.gfx.wic));
        assert_eq!(formats.blocks().len(), 3);
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, seq);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        println!(
            "PNG {} bytes; original {:?}; compatibility DIB {}x{}; clipboard unchanged",
            png.len(),
            frame.original_size,
            frame.w,
            frame.h
        );
        // The encrypted history must restore the original PNG as an image too.
        let key = app.clips[0].clone();
        let mut restored = App::new(HWND::default(), 1.).unwrap();
        assert_eq!(
            restored.pictures.items[&key]
                .frame
                .png(&restored.gfx.wic)
                .unwrap(),
            png
        );
        restored.pictures.items.clear();
        drop(restored);
        drop(app);
        crate::icon_work::clear_thread_cache();
        unsafe {
            CoUninitialize();
        }
    }
}
