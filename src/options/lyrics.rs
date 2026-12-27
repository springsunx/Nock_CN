//! Media settings and source-list drag preview. Commit only when the drag ends.
use super::*;
use crate::lyrics::{Kind, Source, MAX_SOURCES};
pub(super) const SCROLL_TIMER: usize = 1;
const ROW: f32 = 52.;
const LIST_TOP: f32 = 112.;

#[derive(Clone, Copy)]
pub(super) struct SourceDrag {
    from: usize,
    to: usize,
    count: usize,
    start: f32,
    pointer: f32,
    grab: f32,
    top: f32,
    moved: bool,
}
impl SourceDrag {
    fn update(&mut self, y: f32, scroll: f32) {
        self.pointer = y;
        self.moved |= (y - self.start).abs() > 4.;
        if self.moved {
            self.to = ((y + scroll - self.top - self.grab) / ROW)
                .round()
                .clamp(0., self.count.saturating_sub(1) as f32) as usize;
        }
    }
    fn order(self) -> Vec<usize> {
        let mut order: Vec<_> = (0..self.count).collect();
        if self.moved {
            let item = order.remove(self.from);
            order.insert(self.to, item);
        }
        order
    }
}
pub(super) fn height(cfg: &store::Config) -> f32 {
    LIST_TOP + cfg.lyrics_sources.len().max(1) as f32 * ROW + 28.
}

impl Options {
    pub(super) fn draw_media(
        &self,
        view: Rect,
        y: f32,
        cfg: &store::Config,
        accent: Color,
        hits: &mut Vec<Hit>,
    ) {
        let g = &self.gfx;
        let f = &g.fonts;
        g.text(
            "顶部栏歌词",
            Rect::new(view.x, y, view.w, 22.),
            &f.tab,
            MUTED,
            Align::Left,
        );
        let toggle = Rect::new(view.x, y + 24., view.w, 46.);
        let language = Rect::new(view.x + view.w - 108., y, 108., 22.);
        g.fill_rrect(language, 9., PANEL_FIELD);
        self.draw_hit(
            Action::Pick(Choice::LyricsScript),
            language,
            hits,
            true,
            accent,
            false,
        );
        g.text(
            &Choice::LyricsScript.label(cfg.lyrics_script as u16),
            Rect::new(language.x + 8., language.y, language.w - 30., language.h),
            &f.small,
            TEXT,
            Align::Left,
        );
        g.icon(
            '\u{E70D}',
            Rect::new(language.x + language.w - 24., language.y, 20., language.h),
            &f.icon14,
            MUTED,
        );
        g.fill_rrect(toggle, 14., GROUP);
        if cfg.top_bar {
            self.draw_hit(
                Action::Toggle(Switch::Lyrics),
                toggle,
                hits,
                true,
                accent,
                false,
            );
        }
        let ink = if cfg.top_bar { TEXT } else { MUTED.fade(0.55) };
        g.text(
            "显示歌词",
            Rect::new(toggle.x + 12., toggle.y + 3., toggle.w - 65., 23.),
            &f.tab,
            ink,
            Align::Left,
        );
        g.text(
            if cfg.top_bar {
                "根据当前播放器的进度同步"
            } else {
                "请先开启顶部栏"
            },
            Rect::new(toggle.x + 12., toggle.y + 25., toggle.w - 65., 16.),
            &f.tiny,
            MUTED.fade(if cfg.top_bar { 1. } else { 0.6 }),
            Align::Left,
        );
        if cfg.top_bar {
            paint_switch(
                g,
                Rect::new(toggle.x + 12., toggle.y, toggle.w - 24., toggle.h),
                if cfg.top_bar {
                    accent
                } else {
                    accent.fade(0.4)
                },
                cfg.lyrics_enabled,
            );
        } else {
            let r = Rect::new(toggle.x + toggle.w - 46., toggle.cy() - 9., 34., 18.);
            g.fill_rrect(r, 9., MUTED.fade(0.18));
            g.fill_circle(r.x + 9., r.cy(), 5.5, MUTED.fade(0.4));
        }

        let header = Rect::new(view.x, y + 82., view.w, 26.);
        g.text(
            "歌词来源",
            Rect::new(header.x, header.y, header.w - 118., header.h),
            &f.menu,
            TEXT,
            Align::Left,
        );
        let reload = Rect::new(header.x + header.w - 109., header.y, 27., 25.);
        self.draw_hit(
            Action::Run(Command::LyricsReload),
            reload,
            hits,
            true,
            accent,
            false,
        );
        g.icon('\u{E72C}', reload, &f.icon14, MUTED);
        let add = Rect::new(header.x + header.w - 75., header.y, 75., 25.);
        g.fill_rrect(add, 9., PANEL_FIELD);
        if cfg.lyrics_sources.len() < MAX_SOURCES {
            self.draw_hit(Action::SourceAdd, add, hits, true, accent, false);
        }
        g.text(
            "＋ 添加",
            add,
            &f.tab,
            if cfg.lyrics_sources.len() < MAX_SOURCES {
                TEXT
            } else {
                MUTED.fade(0.5)
            },
            Align::Center,
        );
        let top = y + LIST_TOP;
        let card = Rect::new(
            view.x,
            top,
            view.w,
            cfg.lyrics_sources.len().max(1) as f32 * ROW,
        );
        g.fill_rrect(card, 14., GROUP);
        if cfg.lyrics_sources.is_empty() {
            g.text("暂无来源，点击添加", card, &f.tab, MUTED, Align::Center);
        }
        let order = self
            .source_drag
            .map(SourceDrag::order)
            .unwrap_or_else(|| (0..cfg.lyrics_sources.len()).collect());
        for (slot, index) in order.into_iter().enumerate() {
            let r = Rect::new(view.x, top + slot as f32 * ROW, view.w, ROW);
            if slot > 0 {
                g.fill_rrect(Rect::new(r.x + 10., r.y, r.w - 20., 1.), 0., LINE);
            }
            if self.source_drag.is_some_and(|d| d.moved && d.from == index) {
                g.fill_rrect(
                    Rect::new(r.x + 3., r.y + 3., r.w - 6., r.h - 6.),
                    8.,
                    accent.fade(0.07),
                );
                g.stroke_rrect(
                    Rect::new(r.x + 3., r.y + 3., r.w - 6., r.h - 6.),
                    8.,
                    accent.fade(0.75),
                    1.,
                );
            } else if let Some(source) = cfg.lyrics_sources.get(index) {
                self.source_row(source, index, r, hits, accent, false);
            }
        }
        g.text(
            "按列表顺序查找 · 拖动排序 · 本地可不添加",
            Rect::new(view.x, card.y + card.h + 4., view.w, 22.),
            &f.tiny,
            MUTED,
            Align::Left,
        );
        if let Some(drag) = self.source_drag.filter(|d| d.moved) {
            if let Some(source) = cfg.lyrics_sources.get(drag.from) {
                let y =
                    (drag.pointer - drag.grab).clamp(view.y, (view.y + view.h - ROW).max(view.y));
                self.source_row(
                    source,
                    drag.from,
                    Rect::new(view.x, y, view.w, ROW),
                    hits,
                    accent,
                    true,
                );
            }
        }
    }
    fn source_row(
        &self,
        source: &Source,
        index: usize,
        r: Rect,
        hits: &mut Vec<Hit>,
        accent: Color,
        ghost: bool,
    ) {
        let g = &self.gfx;
        let f = &g.fonts;
        if ghost {
            g.fill_rrect(r, 9., HOVER);
            g.stroke_rrect(r, 9., accent, 1.);
        } else {
            self.draw_hit(Action::SourceDrag(index), r, hits, true, accent, false);
        }
        g.text(
            "⠿",
            Rect::new(r.x + 5., r.y, 18., r.h),
            &f.small,
            MUTED,
            Align::Center,
        );
        let compact = r.w < 300.;
        let toggle = Rect::new(r.x + 25., r.y, 36., r.h);
        if !ghost {
            self.draw_hit(
                Action::SourceToggle(index),
                toggle,
                hits,
                true,
                accent,
                false,
            );
        }
        paint_switch(g, toggle, accent, source.enabled);
        let left = 70.;
        let text = Rect::new(
            r.x + left,
            r.y + 5.,
            (r.w - left - if compact { 102. } else { 168. }).max(0.),
            21.,
        );
        g.text(
            &source.name,
            text,
            &f.small,
            if source.enabled { TEXT } else { MUTED },
            Align::Left,
        );
        g.text(
            &source.location,
            Rect::new(text.x, r.y + 29., text.w, 17.),
            &f.tiny,
            MUTED,
            Align::Left,
        );
        if !compact {
            let badge = Rect::new(r.x + r.w - 162., r.cy() - 10., 39., 20.);
            g.fill_rrect(badge, 5., HOVER);
            g.text(
                if source.kind == Kind::Local {
                    "本地"
                } else {
                    source.label()
                },
                badge,
                &f.tiny,
                MUTED,
                Align::Center,
            );
        }
        let testing = self.source_test.as_ref().is_some_and(|t| t.testing(source));
        let button = Rect::new(
            r.x + r.w - if compact { 101. } else { 115. },
            r.cy() - 14.,
            if compact { 33. } else { 47. },
            28.,
        );
        g.fill_rrect(button, 6., HOVER);
        if !ghost {
            self.draw_hit(Action::SourceTest(index), button, hits, true, accent, false);
        }
        g.text(
            if testing {
                if compact {
                    "…"
                } else {
                    "测试中"
                }
            } else {
                "测试"
            },
            button,
            &f.tiny,
            if testing { accent } else { MUTED },
            Align::Center,
        );
        for (x, action, glyph) in [
            (r.x + r.w - 63., Action::SourceEdit(index), '\u{E70F}'),
            (r.x + r.w - 32., Action::SourceDelete(index), '\u{E74D}'),
        ] {
            let button = Rect::new(x, r.cy() - 14., 26., 28.);
            if !ghost {
                self.draw_hit(action, button, hits, true, accent, false);
            }
            g.icon(glyph, button, &f.icon14, MUTED);
        }
    }
    pub(super) fn begin_source_drag(&mut self, index: usize, rect: Rect, y: f32, count: usize) {
        if index >= count {
            return;
        }
        self.source_drag = Some(SourceDrag {
            from: index,
            to: index,
            count,
            start: y,
            pointer: y,
            grab: y - rect.y,
            top: rect.y + self.scroll - index as f32 * ROW,
            moved: false,
        });
        self.focus = Some(Action::SourceDrag(index));
        unsafe {
            SetCapture(self.hwnd);
        }
    }
    pub(super) fn move_source_drag(&mut self, y: f32) {
        if let Some(drag) = &mut self.source_drag {
            drag.update(y, self.scroll);
            if drag.moved {
                unsafe {
                    SetTimer(Some(self.hwnd), SCROLL_TIMER, 50, None);
                }
            }
        }
    }
    pub(super) fn source_autoscroll(&mut self) -> bool {
        let Some(drag) = self.source_drag.filter(|d| d.moved) else {
            return false;
        };
        let view = self.view();
        let old = self.scroll;
        let delta = if drag.pointer < view.y + 18. {
            -10.
        } else if drag.pointer > view.y + view.h - 18. {
            10.
        } else {
            0.
        };
        self.scroll = (self.scroll + delta).clamp(0., self.scroll_max);
        if let Some(drag) = &mut self.source_drag {
            drag.update(drag.pointer, self.scroll);
        }
        old != self.scroll
    }
    pub(super) fn end_source_drag(&mut self) -> Option<(usize, usize)> {
        let drag = self.source_drag.take()?;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SCROLL_TIMER);
            let _ = ReleaseCapture();
        }
        (drag.moved && drag.from != drag.to).then_some((drag.from, drag.to))
    }
    pub(super) fn cancel_source_drag(&mut self) {
        self.source_drag = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), SCROLL_TIMER);
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
    }
}

fn apply(app: &mut App) {
    if let Some(test) = app.options.as_mut().and_then(|o| o.source_test.as_mut()) {
        test.cancel();
    }
    store::save_config(&app.cfg);
    app.reload_lyrics();
}
pub(super) fn test(app: &mut App, index: usize) {
    let Some(source) = app.cfg.lyrics_sources.get(index).cloned() else {
        return;
    };
    let Some(options) = &mut app.options else {
        return;
    };
    if options.source_test.is_none() {
        options.source_test = crate::lyrics::probe::Tester::new(options.hwnd);
    }
    if let Some(test) = &mut options.source_test {
        test.start(source, &app.mstate);
    } else {
        options.key_error = Some("无法启动测试，请稍后重试".into());
    }
}
pub(super) fn toggle(app: &mut App, index: usize) {
    if let Some(source) = app.cfg.lyrics_sources.get_mut(index) {
        source.enabled = !source.enabled;
        apply(app);
    }
}
fn upsert(app: &mut App, index: Option<usize>, source: Source) -> bool {
    let Ok(mut source) = Source::new(source.kind, &source.name, &source.location)
        .and_then(|s| s.with_auth(&source.auth))
    else {
        return false;
    };
    if index.is_some_and(|i| i >= app.cfg.lyrics_sources.len())
        || (index.is_none() && app.cfg.lyrics_sources.len() >= MAX_SOURCES)
        || app.cfg.lyrics_sources.iter().enumerate().any(|(i, s)| {
            Some(i) != index && s.kind == source.kind && s.location == source.location
        })
    {
        return false;
    }
    if let Some(i) = index {
        source.enabled = app.cfg.lyrics_sources[i].enabled;
        app.cfg.lyrics_sources[i] = source;
    } else {
        app.cfg.lyrics_sources.push(source);
    }
    apply(app);
    true
}
pub(super) fn move_source(app: &mut App, from: usize, to: usize) {
    if crate::lyrics::move_source(&mut app.cfg.lyrics_sources, from, to) {
        if let Some(options) = &mut app.options {
            options.focus = Some(Action::SourceDrag(to));
            options.hot = None;
        }
        apply(app);
    }
}
pub(super) fn delete(app: &mut App, index: usize) {
    if index < app.cfg.lyrics_sources.len() {
        app.cfg.lyrics_sources.remove(index);
        if let Some(options) = &mut app.options {
            options.focus = None;
            options.hot = None;
        }
        apply(app);
    }
}
pub(super) fn edit(owner: HWND, index: Option<usize>, sources: Vec<Source>) {
    let result = source_dialog(owner, index, &sources);
    let Some(app) = crate::app() else {
        return;
    };
    let Some(options) = app.options.as_mut().filter(|o| o.hwnd == owner) else {
        return;
    };
    options.source_editing = false;
    // DialogBox may have consumed WM_READY. Drain the deferred result even
    // when the user cancelled; applying a change invalidates it via apply().
    if let Some(test) = &mut options.source_test {
        test.poll();
    }
    if let Some(source) = result {
        if app.cfg.lyrics_sources != sources {
            options.key_error = Some("来源列表已变化，请重新编辑".into());
        } else if index.and_then(|i| sources.get(i)) != Some(&source) {
            upsert(app, index, source);
        }
    }
    redraw(app);
}

fn source_dialog(owner: HWND, index: Option<usize>, sources: &[Source]) -> Option<Source> {
    let current = match index {
        Some(i) => Some(sources.get(i)?),
        None if sources.len() >= MAX_SOURCES => return None,
        None => None,
    };
    let kind = current.as_ref().map_or(Kind::Online, |s| s.kind);
    let type_label = |kind| match kind {
        Kind::Online => "LRCLIB",
        Kind::LrcApi => "LrcApi",
        Kind::Local => "本地目录",
    };
    let fields = vec![
        crate::forms::text("来源类型", type_label(kind)).choices(vec![
            "LRCLIB".into(),
            "LrcApi".into(),
            "本地目录".into(),
        ]),
        crate::forms::text("名称", current.as_ref().map_or("", |s| s.name.as_str())),
        crate::forms::text(
            "地址／目录",
            current.as_ref().map_or("", |s| s.location.as_str()),
        ),
        crate::forms::text(
            "访问密钥（可选）",
            current.as_ref().map_or("", |s| s.auth.as_str()),
        )
        .password()
        .enabled_for(0, 1),
    ];
    let hint="在线填写服务根地址（无需 /jsonapi），本地填写完整目录\nLrcApi 密钥对应 API_AUTH，不需加 Bearer；未设置可留空\n来源按列表顺序查找，LRCLIB 地址留空使用默认服务";
    let parse = |values: &[String]| {
        let [kind, name, location, auth] = values else {
            return Err("歌词来源字段不完整");
        };
        Source::new(
            if kind == "本地目录" {
                Kind::Local
            } else if kind == "LrcApi" {
                Kind::LrcApi
            } else {
                Kind::Online
            },
            name,
            location,
        )
        .and_then(|s| s.with_auth(auth))
    };
    let values = crate::forms::edit(
        owner,
        if index.is_some() {
            "编辑歌词来源"
        } else {
            "添加歌词来源"
        },
        '\u{E8D6}',
        fields,
        hint,
        |values| match parse(values) {
            Err(error) => Some(error),
            Ok(source)
                if sources.iter().enumerate().any(|(i, s)| {
                    Some(i) != index && s.kind == source.kind && s.location == source.location
                }) =>
            {
                Some("该歌词来源已存在")
            }
            _ => None,
        },
    )?;
    let mut source = parse(&values).ok()?;
    source.enabled = current.is_none_or(|s| s.enabled);
    Some(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Windows modal loop with isolated NOCK_TEST_APPDATA"]
    fn lyrics_edit_while_probe_completion_is_queued() {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        use windows::Win32::System::Com::*;
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = Box::new(App::new(HWND::default(), 1.).unwrap());
        app.cfg.lyrics_enabled = false;
        app.cfg.lyrics_sources = vec![
            Source::new(Kind::LrcApi, "Test API", "http://127.0.0.1:28883")
                .unwrap()
                .with_auth("fixture")
                .unwrap(),
            Source::lrclib(),
            Source::new(Kind::Local, "本地", &store::data_dir().to_string_lossy()).unwrap(),
        ];
        app.cfg.lyrics_sources[1].enabled = false;
        let expected = app.cfg.lyrics_sources.clone();
        store::save_config(&app.cfg);
        let mut options = Options::new(sys::pick_monitor(0)).unwrap();
        let hwnd = options.hwnd;
        use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
        // Count only replies that actually went through the modal message
        // pump and remained queued for the editor to consume on return.
        unsafe extern "system" fn observe(
            hwnd: HWND,
            msg: u32,
            w: WPARAM,
            l: LPARAM,
            _: usize,
            data: usize,
        ) -> LRESULT {
            let result = DefSubclassProc(hwnd, msg, w, l);
            if msg == crate::lyrics::probe::WM_READY
                && !IsWindowEnabled(hwnd).as_bool()
                && crate::app()
                    .and_then(|a| a.options.as_ref())
                    .and_then(|o| o.source_test.as_ref())
                    .is_some_and(|t| t.pending())
            {
                let count = &*(data as *const std::cell::Cell<usize>);
                count.set(count.get() + 1);
            }
            result
        }
        let deferred = std::cell::Cell::new(0usize);
        options.category = Category::Media;
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        let click = |options: &Options, action| {
            let r = options
                .hits
                .iter()
                .find(|h| h.action == action)
                .unwrap()
                .rect;
            LPARAM(
                ((r.cx() * options.scale) as isize) | (((r.cy() * options.scale) as isize) << 16),
            )
        };
        let probe = click(&options, Action::SourceTest(2));
        let edits = [0, 1, 2].map(|i| click(&options, Action::SourceEdit(i)));
        app.options = Some(options);
        assert!(crate::APP.swap(&mut *app, Ordering::SeqCst).is_null());
        struct Reset(HWND);
        impl Drop for Reset {
            fn drop(&mut self) {
                unsafe {
                    let _ = RemoveWindowSubclass(self.0, Some(observe), 1);
                }
                crate::APP.store(std::ptr::null_mut(), Ordering::SeqCst);
                crate::forms::AUTO_ACCEPT.set(false);
            }
        }
        let _reset = Reset(hwnd);
        assert!(unsafe {
            SetWindowSubclass(
                hwnd,
                Some(observe),
                1,
                std::ptr::from_ref(&deferred) as usize,
            )
            .as_bool()
        });
        crate::forms::AUTO_ACCEPT.set(true);
        for i in 0..24 {
            unsafe {
                SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(probe));
                let ready = crate::lyrics::probe::WM_READY;
                let mut msg = MSG::default();
                let deadline = Instant::now() + Duration::from_secs(3);
                while !PeekMessageW(&mut msg, Some(hwnd), ready, ready, PM_NOREMOVE).as_bool() {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                // A posted result may be dispatched inside DialogBox's modal loop.
                SendMessageW(hwnd, WM_LBUTTONDOWN, None, Some(edits[i % 3]));
            }
            assert_eq!(app.cfg.lyrics_sources, expected);
            assert_eq!(store::load_config().lyrics_sources, expected);
            let test = app.options.as_ref().unwrap().source_test.as_ref().unwrap();
            assert!(!test.pending());
            assert_eq!(test.ok, Some(true));
            assert!(!app.options.as_ref().unwrap().source_editing);
        }
        assert_eq!(deferred.get(), 24);
    }
    #[test]
    #[ignore = "Windows rendering with isolated NOCK_TEST_APPDATA"]
    fn lyrics_candidates_button_simplified_default_and_single_hidden() {
        candidate_protocol(Kind::Online);
    }
    #[test]
    #[ignore = "Windows rendering with isolated NOCK_TEST_APPDATA"]
    fn lyrics_lrcapi_authenticated_candidates_and_simplified_ui() {
        candidate_protocol(Kind::LrcApi);
    }
    fn candidate_protocol(kind: Kind) {
        use std::{
            io::{Read, Write},
            net::TcpListener,
            time::{Duration, Instant},
        };
        use windows::Win32::System::Com::*;
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/proxy", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = [0u8; 4096];
            let n = stream.read(&mut input).unwrap();
            let request = String::from_utf8_lossy(&input[..n]);
            assert!(request.starts_with(if kind == Kind::LrcApi {
                "GET /proxy/jsonapi?"
            } else {
                "GET /proxy/api/search?"
            }));
            assert_eq!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: nock-test-key\r\n"),
                kind == Kind::LrcApi
            );
            let body=br#"[{"trackName":"Candidates","artistName":"Tester","duration":100,"syncedLyrics":"[00:00]\u7e41\u9ad4\u7b2c\u4e00"},{"trackName":"Candidates","artistName":"Tester","duration":100,"syncedLyrics":"[00:00]\u7b80\u4f53\u7b2c\u4e8c"}]"#;
            let body = if kind == Kind::LrcApi {
                br#"[{"title":"Candidates","artist":"Tester","lyrics":"[00:00]\u7e41\u9ad4\u7b2c\u4e00"},{"title":"Candidates","artist":"Tester","lyrics":"[00:00]\u7b80\u4f53\u7b2c\u4e8c"}]"#.as_slice()
            } else {
                body.as_slice()
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });
        let mut app = App::new(HWND::default(), 1.).unwrap();
        assert_eq!(app.cfg.lyrics_script, 1);
        app.cfg.top_bar = true;
        app.cfg.lyrics_sources = vec![Source::new(kind, "Mock", &url)
            .unwrap()
            .with_auth(if kind == Kind::LrcApi {
                "nock-test-key"
            } else {
                ""
            })
            .unwrap()];
        app.mstate.has_session = true;
        app.mstate.title = "Candidates".into();
        app.mstate.artist = "Tester".into();
        app.mstate.dur_ticks = 1_000_000_000;
        app.mstate.track_gen = 1;
        app.page = Page::Media;
        app.expanded = true;
        app.sw.x = crate::app::EXP_W;
        app.sh.x = crate::app::EXP_H;
        app.toggle_lyrics();
        assert_eq!(store::load_config().lyrics_sources, app.cfg.lyrics_sources);
        let wait = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.lyrics.test_pending() {
                app.on_lyrics_ready();
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        };
        wait(&mut app);
        server.join().unwrap();
        app.render();
        assert_eq!(app.lyrics.text, "简体第二");
        assert_eq!(app.lyrics.choice_position(), Some((2, 2)));
        let toggle_rect = |a: &App| a.hits.iter()
            .find(|h| h.act == crate::app::Act::LyricsToggle).unwrap().r;
        let initial = toggle_rect(&app);
        assert_eq!((initial.x, initial.w, initial.h), (32., 60., 30.));
        let next = app
            .hits
            .iter()
            .find(|h| h.act == crate::app::Act::LyricsNext)
            .unwrap()
            .r;
        let prev = app
            .hits
            .iter()
            .find(|h| h.act == crate::app::Act::Prev)
            .unwrap()
            .r;
        assert!(next.x + next.w < prev.x);
        app.mstate.audiobook = Some(crate::media::AudiobookControls { previous: true, next: true });
        app.mstate.can_prev = true;
        app.mstate.can_next = true;
        app.hot = Some(crate::app::Act::LyricsNext);
        for scale in [1.25, 1.5, 2., 1.] {
            use crate::app::Act;
            app.rebuild_gfx(scale);
            app.render();
            let rect = |act| app.hits.iter().find(|h| h.act == act).unwrap().r;
            let toggle = rect(Act::LyricsToggle);
            let choice = rect(Act::LyricsNext);
            let prev = rect(Act::Prev);
            assert_eq!(toggle, initial);
            assert_eq!(choice, next);
            assert!(toggle.x >= 18. && toggle.x + toggle.w < choice.x);
            assert!(choice.x + choice.w + 10. <= prev.x);
            assert!(prev.x + prev.w <= rect(Act::JumpBackward).x);
            crate::app::panel_layout_tests::snapshot(&app, "lyrics-chapters");
        }
        app.mstate.audiobook = None;
        app.hot = None;
        app.render();
        app.on_lbutton_down(next.cx() as i32, next.cy() as i32);
        app.on_lbutton_up(next.cx() as i32, next.cy() as i32);
        assert!(app.cfg.lyrics_enabled);
        wait(&mut app);
        assert_eq!(app.lyrics.text, "繁体第一");
        assert_eq!(app.lyrics.choice_position(), Some((1, 2)));
        assert_eq!(app.mstate.pos_ticks, 0);
        Choice::LyricsScript.apply(&mut app, 0);
        wait(&mut app);
        assert_eq!(app.lyrics.text, "繁體第一");
        Choice::LyricsScript.apply(&mut app, 1);
        wait(&mut app);
        assert_eq!(app.lyrics.text, "繁体第一");
        assert_eq!(store::load_config().lyrics_script, 1);
        app.options = Some(Options::new(sys::pick_monitor(0)).unwrap());
        let options = app.options.as_mut().unwrap();
        options.category = Category::Media;
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert!(options
            .hits
            .iter()
            .any(|h| h.action == Action::Pick(Choice::LyricsScript)));
        let local = store::data_dir().join("single");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("Candidates.lrc"), "[00:00]單條歌詞").unwrap();
        app.cfg.lyrics_sources =
            vec![Source::new(Kind::Local, "Single", &local.to_string_lossy()).unwrap()];
        app.reload_lyrics();
        wait(&mut app);
        app.render();
        assert_eq!(app.lyrics.text, "单条歌词");
        assert_eq!(toggle_rect(&app), initial);
        assert_eq!(app.lyrics.choice_position(), None);
        assert!(!app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsNext));
    }
    #[test]
    fn lyrics_drag_preview_reorders_without_mutating_sources() {
        let mut drag = SourceDrag {
            from: 0,
            to: 0,
            count: 4,
            start: 25.,
            pointer: 25.,
            grab: 25.,
            top: 0.,
            moved: false,
        };
        drag.update(27., 0.);
        assert_eq!(drag.order(), [0, 1, 2, 3]);
        assert!(!drag.moved);
        drag.update(25. + ROW * 2., 0.);
        assert_eq!(drag.order(), [1, 2, 0, 3]);
        drag.update(25., ROW * 3.);
        assert_eq!(drag.order(), [1, 2, 3, 0]);
        drag.update(-100., 0.);
        assert_eq!(drag.order(), [0, 1, 2, 3]);
    }

    #[test]
    #[ignore = "Windows rendering with isolated NOCK_TEST_APPDATA"]
    fn lyrics_source_test_native_buttons_results_and_cancellation() {
        use windows::Win32::System::Com::*;
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        let dir = store::data_dir().join("test-source");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Synthetic.lrc"), "[00:01]synthetic fixture").unwrap();
        let mut source = Source::new(Kind::Local, "本地测试", &dir.to_string_lossy()).unwrap();
        app.cfg.lyrics_sources = vec![source.clone()];
        app.options = Some(Options::new(sys::pick_monitor(0)).unwrap());
        let options = app.options.as_mut().unwrap();
        options.category = Category::Media;
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        let hit = options
            .hits
            .iter()
            .find(|h| h.action == Action::SourceTest(0))
            .copied()
            .unwrap();
        assert!(
            options.hit_at(hit.rect.cx(), hit.rect.cy()).unwrap().action == Action::SourceTest(0)
        );
        let snapshot = (
            app.lyrics.text.clone(),
            app.lyrics.status,
            app.lyrics.choice_position(),
        );
        let toggle_hit = options
            .hits
            .iter()
            .find(|h| h.action == Action::SourceToggle(0))
            .copied()
            .unwrap();
        assert!(
            options
                .hit_at(toggle_hit.rect.cx(), toggle_hit.rect.cy())
                .unwrap()
                .action
                == Action::SourceToggle(0)
        );
        activate(&mut app, toggle_hit);
        source.enabled = false;
        assert_eq!(store::load_config().lyrics_sources, vec![source.clone()]);
        assert!(upsert(
            &mut app,
            Some(0),
            Source::new(Kind::Local, "本地测试", &dir.to_string_lossy()).unwrap()
        ));
        assert!(!app.cfg.lyrics_sources[0].enabled);
        // Manual tests remain available for disabled sources.
        activate(&mut app, hit);
        let wait = |app: &mut App| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let tester = app.options.as_mut().unwrap().source_test.as_mut().unwrap();
            while tester.pending() {
                tester.poll();
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
            }
        };
        wait(&mut app);
        assert!(app
            .options
            .as_ref()
            .unwrap()
            .source_test
            .as_ref()
            .unwrap()
            .message
            .contains("目录可读取"));
        assert!(app
            .options
            .as_ref()
            .unwrap()
            .source_test
            .as_ref()
            .unwrap()
            .message
            .contains("播放歌曲后"));
        // A paused session can validate the current song even with top bar off.
        app.mstate.has_session = true;
        app.mstate.title = "Synthetic".into();
        app.mstate.playing = false;
        activate(&mut app, hit);
        wait(&mut app);
        let options = app.options.as_mut().unwrap();
        assert_eq!(options.source_test.as_ref().unwrap().ok, Some(true));
        assert!(options
            .source_test
            .as_ref()
            .unwrap()
            .message
            .contains("1 条"));
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        if let Some(path) = std::env::var_os("NOCK_LYRICS_SHOTS") {
            let root = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&root).unwrap();
            save_bmp(root.join("source-test.bmp"), options.gfx.snapshot());
        }
        assert_eq!(
            snapshot,
            (
                app.lyrics.text.clone(),
                app.lyrics.status,
                app.lyrics.choice_position()
            )
        );
        assert_eq!(app.cfg.lyrics_sources, vec![source]);
        assert!(!store::data_dir().join("lyrics-cache").exists());
        // Deleting/editing/reordering invalidates the source snapshot and any late result.
        activate(&mut app, hit);
        delete(&mut app, 0);
        let tester = app.options.as_mut().unwrap().source_test.as_mut().unwrap();
        assert!(!tester.pending());
        assert!(!tester.poll());
        assert!(tester.message.is_empty());
        let missing = Source::new(
            Kind::Local,
            "目录错误",
            &dir.join("missing").to_string_lossy(),
        )
        .unwrap();
        assert!(upsert(&mut app, None, missing));
        activate(&mut app, hit);
        wait(&mut app);
        assert_eq!(
            app.options
                .as_ref()
                .unwrap()
                .source_test
                .as_ref()
                .unwrap()
                .ok,
            Some(false)
        );
        assert!(app
            .options
            .as_ref()
            .unwrap()
            .source_test
            .as_ref()
            .unwrap()
            .message
            .contains("目录不存在"));
        activate(&mut app, hit);
        activate(
            &mut app,
            Hit {
                action: Action::Close,
                ..hit
            },
        );
        let tester = app.options.as_mut().unwrap().source_test.as_mut().unwrap();
        assert!(!tester.pending());
        assert!(!tester.poll());
        assert!(tester.heading.is_empty());
        // Compact layouts retain separate hit targets for test/edit/delete.
        let options = app.options.as_mut().unwrap();
        let mut hits = Vec::new();
        options.source_row(
            &app.cfg.lyrics_sources[0],
            0,
            Rect::new(0., 0., 260., 52.),
            &mut hits,
            crate::app::DEFAULT_ACCENT,
            false,
        );
        let button = hits
            .iter()
            .find(|h| h.action == Action::SourceTest(0))
            .unwrap();
        for other in hits
            .iter()
            .filter(|h| matches!(h.action, Action::SourceEdit(_) | Action::SourceDelete(_)))
        {
            assert!(!other.rect.contains(button.rect.cx(), button.rect.cy()));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "Windows rendering with isolated NOCK_TEST_APPDATA"]
    fn lyrics_ui_sources_drag_persistence_toggle_visibility_and_topbar_gate() {
        use windows::Win32::System::Com::*;
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        assert_eq!(app.cfg.lyrics_sources, vec![Source::lrclib()]);
        app.cfg.top_bar = true;
        app.options = Some(Options::new(sys::pick_monitor(0)).unwrap());
        let options = app.options.as_mut().unwrap();
        options.category = Category::Media;
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert!(options.hits.iter().any(|h| h.action == Action::SourceAdd));
        assert!(options
            .hits
            .iter()
            .any(|h| h.action == Action::SourceEdit(0)));
        assert!(options
            .hits
            .iter()
            .any(|h| h.action == Action::SourceDelete(0)));
        let local = store::data_dir().join("lrc-fixture");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(
            local.join("Synthetic.lrc"),
            "[00:00]原文\n[00:00]译文\n[00:02]\n[00:03]下一行",
        )
        .unwrap();
        let local = Source::new(Kind::Local, "本地歌词", &local.to_string_lossy()).unwrap();
        assert!(upsert(&mut app, None, local.clone()));
        assert!(!upsert(&mut app, None, local.clone()));
        let proxy = Source::new(Kind::Online, "代理", "http://127.0.0.1:1/proxy").unwrap();
        assert!(upsert(&mut app, None, proxy));
        let options = app.options.as_mut().unwrap();
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        let hit = options
            .hits
            .iter()
            .find(|h| h.action == Action::SourceDrag(0))
            .copied()
            .unwrap();
        options.begin_source_drag(0, hit.rect, hit.rect.cy(), app.cfg.lyrics_sources.len());
        options.move_source_drag(hit.rect.cy() + ROW * 2.);
        assert_eq!(options.source_drag.unwrap().order(), [1, 2, 0]);
        assert_eq!(app.cfg.lyrics_sources[0], Source::lrclib());
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert!(!options
            .hits
            .iter()
            .any(|h| h.action == Action::SourceDrag(0)));
        let moved = options.end_source_drag().unwrap();
        move_source(&mut app, moved.0, moved.1);
        assert_eq!(app.cfg.lyrics_sources[0], local);
        assert_eq!(store::load_config().lyrics_sources, app.cfg.lyrics_sources);
        let options = app.options.as_mut().unwrap();
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        let edit = options
            .hits
            .iter()
            .find(|h| h.action == Action::SourceEdit(0))
            .copied()
            .unwrap();
        assert!(
            options
                .hit_at(edit.rect.cx(), edit.rect.cy())
                .unwrap()
                .action
                == Action::SourceEdit(0)
        );

        app.mstate.has_session = true;
        app.mstate.title = "Synthetic".into();
        app.mstate.playing = true;
        app.mstate.track_gen = 1;
        app.page = Page::Media;
        app.expanded = true;
        app.sw.x = crate::app::EXP_W;
        app.sh.x = crate::app::EXP_H;
        app.toggle_lyrics();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.lyrics.status == "正在查找歌词…" {
            app.on_lyrics_ready();
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(app.lyrics.status, "本地歌词");
        assert_eq!(app.lyrics.text, "原文 · 译文");
        app.render();
        assert!(app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsToggle));
        let toggle = app
            .hits
            .iter()
            .find(|h| h.act == crate::app::Act::LyricsToggle)
            .unwrap()
            .r;
        assert_eq!((toggle.x, toggle.w, toggle.h), (32., 60., 30.));
        app.mstate.playing = false;
        app.render();
        assert!(app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsToggle));
        let click_toggle = |a: &mut App| {
            a.on_lbutton_down(toggle.cx() as i32, toggle.cy() as i32);
            a.on_lbutton_up(toggle.cx() as i32, toggle.cy() as i32);
        };
        click_toggle(&mut app);
        assert!(!app.cfg.lyrics_enabled);
        assert!(app.hits.iter().any(|h| h.act == crate::app::Act::LyricsToggle && h.r == toggle));
        assert!(!app.hits.iter().any(|h| h.act == crate::app::Act::LyricsNext));
        click_toggle(&mut app);
        assert!(app.cfg.lyrics_enabled);
        app.mstate.title.clear();
        app.sync_lyrics();
        app.render();
        assert!(app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsToggle));
        app.mstate.has_session = false;
        app.render();
        assert!(!app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsToggle));
        app.mstate.has_session = true;
        app.mstate.title = "Synthetic".into();
        app.mstate.playing = true;
        app.toggle_top_bar();
        assert!(!app.cfg.top_bar && !app.cfg.lyrics_enabled);
        assert!(app.lyrics.text.is_empty());
        app.toggle_lyrics();
        assert!(!app.cfg.lyrics_enabled);
        app.render();
        assert!(!app
            .hits
            .iter()
            .any(|h| h.act == crate::app::Act::LyricsToggle));
        let options = app.options.as_mut().unwrap();
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert!(!options
            .hits
            .iter()
            .any(|h| h.action == Action::Toggle(Switch::Lyrics)));
        app.toggle_top_bar();
        assert!(app.cfg.top_bar && !app.cfg.lyrics_enabled);

        // Editing, deletion and explicit empty lists persist without injecting defaults.
        assert!(upsert(
            &mut app,
            Some(0),
            Source::new(Kind::Local, "改名目录", &local.location).unwrap()
        ));
        assert_eq!(store::load_config().lyrics_sources[0].name, "改名目录");
        let options = app.options.as_mut().unwrap();
        options.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        if let Some(path) = std::env::var_os("NOCK_LYRICS_SHOTS") {
            let root = std::path::PathBuf::from(path);
            std::fs::create_dir_all(&root).unwrap();
            save_bmp(root.join("media-settings.bmp"), options.gfx.snapshot());
        }
        while !app.cfg.lyrics_sources.is_empty() {
            delete(&mut app, 0);
        }
        assert!(store::load_config().lyrics_sources.is_empty());
        assert!(!store::load_config().lyrics_enabled);
    }
    fn save_bmp(path: std::path::PathBuf, (w, h, pixels): (i32, i32, Vec<u8>)) {
        let mut bytes = vec![0u8; 54];
        bytes[..2].copy_from_slice(b"BM");
        bytes[2..6].copy_from_slice(&(54u32 + pixels.len() as u32).to_le_bytes());
        bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
        bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
        bytes[18..22].copy_from_slice(&w.to_le_bytes());
        bytes[22..26].copy_from_slice(&(-h).to_le_bytes());
        bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(&pixels);
        std::fs::write(path, bytes).unwrap();
    }
}
