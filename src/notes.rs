//! A single modeless notes window on the UI thread. The notch only posts
//! requests, so activating an edit control never happens inside a panel click.
mod book;
mod database;
mod edit_menu;
mod history;
mod sqlite;
use database::Database;
mod local;
mod location;
mod markdown;
pub(crate) use location::{change_directory, directory};
mod properties;
mod status;
mod tags;
pub(crate) mod theme;
mod view;
pub(crate) use view::draw_icon;

use crate::{
    gfx::{Align, Color, Gfx, Rect},
    store, sys,
};
use book::Book;
use std::{cell::RefCell, path::PathBuf};
use windows::{
    core::{w, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{
                EM_GETSEL, EM_LIMITTEXT, EM_LINESCROLL, EM_REPLACESEL, EM_SCROLL, EM_SCROLLCARET, EM_SETSEL,
            },
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
};

pub(crate) const WM_OPEN: u32 = WM_APP + 70;
const WM_SAVED: u32 = WM_APP + 71;
const SAVE: usize = 1;
const FEEDBACK: usize = 2;
const STATS: usize = 3;
const SEARCH: i32 = 1;
const TITLE: i32 = 2;
const FIELD_LIMIT: usize = 512;
const BODY: i32 = 3;
const TAG: i32 = 4;
const RENAME: i32 = 5;

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

// Native EDIT notifications sent synchronously by SetWindowText must not be
// mistaken for user input. Never borrow the window across a modal message loop.
fn with_window<R>(f: impl FnOnce(&mut Window) -> R) -> Option<R> {
    WINDOW.with(|slot| slot.try_borrow_mut().ok()?.as_mut().map(f))
}

pub(crate) fn request(notch: HWND, toggle: bool) {
    unsafe {
        let _ = PostMessageW(Some(notch), WM_OPEN, WPARAM(toggle as usize), LPARAM(0));
    }
}

pub(crate) fn open(notch: HWND, toggle: bool) {
    unsafe {
        let h = if let Some(h) = with_window(|w| w.h) {
            h
        } else {
            let custom = crate::app().map(|a| a.cfg.notes_dir.clone()).unwrap_or_default();
            let path = directory(&custom).join("notes.db");
            let Ok(db) = location::load(&custom) else {
                let msg = format!("无法打开笔记库，原文件已保留。\n{}\n\n请检查系统 SQLite 和目录写入权限，或在「选项 → 顶部栏与时钟 → 笔记保存位置」切换文件夹。", path.display());
                MessageBoxW(None, &HSTRING::from(msg), w!("Nock · 笔记"), MB_ICONERROR);
                return;
            };
            let Ok(window) = Window::create(notch, db) else {
                MessageBoxW(None, w!("无法创建笔记窗口。"), w!("Nock · 笔记"), MB_ICONERROR);
                return;
            };
            let h = window.h;
            WINDOW.with(|slot| *slot.borrow_mut() = Some(window));
            h
        };
        if toggle && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetForegroundWindow() == h {
            hide(h);
        } else {
            show(h);
        }
    }
}

unsafe fn show(h: HWND) {
    if !IsWindowVisible(h).as_bool() {
        with_window(|w| {
            if !w.edited && w.save_error.is_none() {
                w.browse();
            }
        });
    }
    let _ = ShowWindow(
        h,
        if IsIconic(h).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    let _ = SetForegroundWindow(h);
    if let Some(edit) = with_window(|w| if w.searching { w.search } else { w.editor_target() }) {
        let _ = SetFocus(Some(edit));
    }
}

pub(crate) fn flush() -> bool {
    with_window(|w| {
        w.remember_caret();
        local::save(&w.book, w.mode);
        w.save()
    })
    .unwrap_or(true)
}

pub(crate) fn prepare_exit() -> bool {
    if flush() {
        return true;
    }
    if let Some(h) = with_window(|w| w.h) {
        unsafe {
            show(h);
            return MessageBoxW(
                Some(h),
                w!("笔记尚未保存。仍要退出并放弃未保存的改动吗？"),
                w!("Nock · 笔记"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
            ) == IDYES;
        }
    }
    true
}

unsafe fn hide(h: HWND) {
    if !flush() {
        let reason = with_window(|w| w.save_error.as_ref().map(ToString::to_string))
            .flatten()
            .unwrap_or_default();
        let question = format!("笔记未保存。{reason}\n\n是否暂时隐藏笔记窗口？\n改动会保留在当前窗口中。退出 Nock 前请重新打开，按 Ctrl+S 重试或复制内容另存。");
        if MessageBoxW(
            Some(h),
            &HSTRING::from(question),
            w!("Nock · 笔记"),
            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) != IDYES
        {
            return;
        }
    }
    let _ = ShowWindow(h, SW_HIDE);
    with_window(|w| {
        if let Some(p) = &mut w.preview {
            p.reset_layout();
        }
        w.surface = None;
    });
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Theme,
    Top,
    Min,
    Max,
    Close,
    New,
    Search,
    Clear,
    All,
    Tags,
    Group(usize),
    Chip(usize),
    Remove(usize),
    More,
    AddTag,
    Pin,
    Copy,
    Wide,
    Preview,
    PreviewText,
    Link(usize, usize),
    CodeWrap(usize),
    BlockCopy(usize),
    BlockScroll(usize),
    Wrap,
    Properties,
    Delete,
    Select(usize),
    Scroll,
    BodyScroll,
    Splitter,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Group(usize),
    Note(usize),
}

type Writer = crate::background::Latest<(Book, Database), std::io::Result<()>>;

struct Window {
    h: HWND,
    mode: theme::Mode,
    search: HWND,
    title: HWND,
    body: HWND,
    tag: HWND,
    rename: HWND,
    popup: HWND,
    info: HWND,
    history: history::History,
    preview: Option<markdown::Preview>,
    stats: status::TextIndex,
    stats_pending: bool,
    choices: Vec<tags::Choice>,
    tag_edit: Option<tags::Edit>,
    choice: usize,
    first_choice: usize,
    groups: Vec<book::Group>,
    tag_layout: view::TagsLayout,
    query: String,
    body_matches: Vec<Option<std::ops::Range<usize>>>,
    prior_scroll: usize,
    fonts: [HFONT; 5],
    scale: f32,
    surface: Option<(i32, i32, Gfx)>,
    book: Book,
    database: Database,
    writer: Option<Writer>,
    dirty: bool,
    edited: bool,
    body_edited: bool,
    save_error: Option<std::io::Error>,
    feedback: Option<&'static str>,
    order: Vec<Row>,
    scroll: usize,
    wheel_remainder: [i32; 4],
    body_track: Rect,
    line_height: i32,
    wide: bool,
    searching: bool,
    hot: Option<Action>,
    pressed: Option<Action>,
    drag_offset: f32,
    hits: Vec<(Rect, Action)>,
}

impl Drop for Window {
    fn drop(&mut self) {
        for font in self.fonts {
            unsafe {
                let _ = DeleteObject(font.into());
            }
        }
    }
}

fn text(h: HWND) -> String {
    unsafe {
        let mut buf = vec![0; GetWindowTextLengthW(h) as usize + 1];
        let n = GetWindowTextW(h, &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn set_text(h: HWND, s: &str) {
    unsafe {
        let _ = SetWindowTextW(h, &HSTRING::from(s));
    }
}

fn send(h: HWND, msg: u32, w: usize, l: isize) {
    unsafe {
        SendMessageW(h, msg, Some(WPARAM(w)), Some(LPARAM(l)));
    }
}

// Classic multiline EDIT requires CRLF even when the source uses bare LF,
// CR or Unicode line separators. Keep blank lines and trailing line breaks.
fn edit_units(input: &str) -> Vec<u16> {
    let mut units = Vec::with_capacity(input.len() + 1);
    let mut cr = false;
    for c in input.encode_utf16() {
        match c {
            10 if cr => {}
            10 | 13 | 0x85 | 0x2028 | 0x2029 => units.extend([13, 10]),
            _ => units.push(c),
        }
        cr = c == 13;
    }
    units
}

fn paste_text(field: HWND, body: HWND, input: &str) {
    if input.is_empty() {
        return;
    }
    let mut units = edit_units(input);
    let mut target = field;
    // New notes initially focus the single-line title. A multiline paste
    // there belongs in the body and must not replace a dormant selection.
    if field != body && (units.len() > FIELD_LIMIT || units.contains(&10)) {
        target = body;
        let end = unsafe { GetWindowTextLengthW(body) } as usize;
        if end > 0 && !text(body).ends_with('\n') {
            units.splice(..0, [13, 10]);
        }
        unsafe {
            let _ = SetFocus(Some(body));
        }
        send(body, EM_SETSEL, end, end as isize);
    }
    units.push(0);
    send(target, EM_REPLACESEL, 1, units.as_ptr() as isize);
    send(target, EM_SCROLLCARET, 0, 0);
}

fn selection(h: HWND) -> (usize, usize) {
    let (mut start, mut end) = (0u32, 0u32);
    send(
        h,
        EM_GETSEL,
        std::ptr::from_mut(&mut start) as usize,
        std::ptr::from_mut(&mut end) as isize,
    );
    (start as usize, end as usize)
}

fn caret(h: HWND) -> usize {
    selection(h).1
}

fn initial_rect(book: &Book, notch: HWND) -> windows::core::Result<RECT> {
    let m = book
        .bounds
        .and_then(|[x, y, _, _]| sys::monitor_at_point(x, y))
        .or_else(|| sys::monitor_of_window(notch))
        .ok_or_else(windows::core::Error::from_thread)?;
    let r = m.work_or_rect();
    let (mw, mh) = (r.right - r.left, r.bottom - r.top);
    let [_, _, width, height] = book.bounds.unwrap_or([0, 0, 780, 492]);
    let width = ((width.max(540) as f32 * m.scale).round() as i32).min(mw);
    let height = ((height.max(320) as f32 * m.scale).round() as i32).min(mh);
    let (left, top) = book.bounds.map_or(
        (r.left + (mw - width) / 2, r.top + (mh - height) / 2),
        |[x, y, _, _]| {
            (
                x.clamp(r.left, r.right - width),
                y.clamp(r.top, r.bottom - height),
            )
        },
    );
    Ok(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

impl Window {
    unsafe fn edit(parent: HWND, id: i32, cue: PCWSTR, wrap: bool) -> windows::core::Result<HWND> {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let flags = if id == BODY {
            WINDOW_STYLE(
                (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN | if wrap { 0 } else { ES_AUTOHSCROLL })
                    as u32,
            )
        } else {
            WINDOW_STYLE(ES_AUTOHSCROLL as u32)
        };
        let field = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            None,
            WS_CHILD | WS_CLIPSIBLINGS | WS_TABSTOP | flags,
            0,
            0,
            1,
            1,
            Some(parent),
            Some(HMENU(id as usize as _)),
            Some(instance),
            None,
        )?;
        send(
            field,
            EM_LIMITTEXT,
            if id == BODY { 0x7fff_fffe } else { FIELD_LIMIT },
            0,
        );
        if let Err(error) = windows::Win32::UI::Shell::SetWindowSubclass(
            field,
            Some(view::edit_proc),
            id as usize,
            cue.as_ptr() as usize,
        )
        .ok()
        {
            let _ = DestroyWindow(field);
            return Err(error);
        }
        Ok(field)
    }

    unsafe fn create(notch: HWND, database: Database) -> windows::core::Result<Self> {
        let mut book = database.snapshot();
        let mode = local::restore(&mut book);
        mode.apply();
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let class = w!("NockNotesWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let popup_class = w!("NockNotesTagChoices");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(tags::popup_proc),
            lpszClassName: popup_class,
            ..wc
        });
        let info_class = w!("NockNoteProperties");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(properties::proc),
            lpszClassName: info_class,
            ..wc
        });
        let r = initial_rect(&book, notch)?;
        let h = CreateWindowExW(
            // Present the painted frame and the native EDIT children together.
            WS_EX_APPWINDOW | WS_EX_COMPOSITED,
            class,
            w!("笔记 · Nock"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            None,
            None,
            Some(instance),
            None,
        )?;
        let edit = |parent, id, cue| Self::edit(parent, id, cue, book.wrap);
        let child = |name: PCWSTR| {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                name,
                None,
                WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                Some(h),
                None,
                Some(instance),
                None,
            )
        };
        let create_fields = || -> windows::core::Result<_> {
            let search = edit(h, SEARCH, w!("搜索标题、标签和正文"))?;
            let title = edit(h, TITLE, w!("笔记标题"))?;
            let body = edit(h, BODY, PCWSTR::null())?;
            let tag = edit(h, TAG, w!("添加标签…"))?;
            let popup = child(popup_class)?;
            let rename = edit(popup, RENAME, PCWSTR::null())?;
            let info = child(info_class)?;
            Ok((search, title, body, tag, popup, rename, info))
        };
        let (search, title, body, tag, popup, rename, info) = create_fields().inspect_err(|_| {
            let _ = DestroyWindow(h);
        })?;
        let mut win = Self {
            h,
            mode,
            search,
            title,
            body,
            tag,
            rename,
            popup,
            info,
            history: Default::default(),
            preview: None,
            stats: Default::default(),
            stats_pending: false,
            choices: vec![],
            tag_edit: None,
            choice: 0,
            first_choice: 0,
            groups: vec![],
            tag_layout: Default::default(),
            query: String::new(),
            body_matches: Vec::new(),
            prior_scroll: 0,
            fonts: Default::default(),
            scale: 0.,
            surface: None,
            book,
            database,
            writer: Writer::new(h, WM_SAVED, |(book, db)| db.save(book)),
            dirty: false,
            edited: false,
            body_edited: false,
            save_error: None,
            feedback: None,
            order: Vec::new(),
            scroll: 0,
            wheel_remainder: [0; 4],
            body_track: Rect::new(0., 0., 0., 0.),
            line_height: 1,
            wide: false,
            searching: false,
            hot: None,
            pressed: None,
            drag_offset: 0.,
            hits: Vec::new(),
        };

        win.refresh_groups();
        win.load_selected();
        win.filter(true);
        Ok(win)
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.h), None, false);
        }
    }

    fn refresh_groups(&mut self) {
        self.groups = self.book.refresh_groups();
        if self
            .book
            .opened
            .as_ref()
            .is_some_and(|t| !self.groups.iter().any(|g| &g.name == t))
        {
            self.book.opened = None;
        }
    }

    fn filter(&mut self, reveal: bool) {
        self.order.clear();
        if self.tree() {
            for (i, g) in self.groups.iter().enumerate() {
                self.order.push(Row::Group(i));
                if self.book.opened.as_ref() == Some(&g.name) {
                    let indices = self.book.filtered("", Some(&g.name), &mut self.body_matches);
                    self.order.extend(indices.into_iter().map(Row::Note));
                }
            }
        } else {
            let indices = self.book.filtered(&self.query, None, &mut self.body_matches);
            self.order.extend(indices.into_iter().map(Row::Note));
        }
        self.reveal_selected(reveal);
    }

    fn reveal_selected(&mut self, reveal: bool) {
        let count = self.rows();
        if reveal {
            if let Some(pos) = self
                .order
                .iter()
                .position(|&i| i == Row::Note(self.book.selected))
            {
                self.scroll = self.scroll.clamp((pos + 1).saturating_sub(count), pos);
            }
        }
        self.scroll = self.scroll.min(self.order.len().saturating_sub(count));
        self.redraw();
    }

    fn tree(&self) -> bool {
        self.book.tree && !self.searching
    }

    fn load_selected(&mut self) {
        if self.book.current().body.is_empty() {
            self.end_preview();
        } else {
            self.start_preview();
        }
        self.dismiss_tags();
        self.resize();
        let n = self.book.current();
        self.stats.update(&n.body);
        self.stats_pending = false;
        set_text(self.title, &n.title);
        send(self.title, EM_SETSEL, 0, 0);
        set_text(self.body, &n.body);
        let p = n.caret.min(unsafe { GetWindowTextLengthW(self.body) } as usize);
        send(self.body, EM_SETSEL, p, p as isize);
        send(self.body, EM_SCROLLCARET, 0, 0);
        self.feedback = None;
    }

    fn writing(&self) -> bool {
        self.writer.as_ref().is_some_and(Writer::pending)
    }

    fn toggle_pin(&mut self, idx: usize) {
        let Some(note) = self.book.notes.get_mut(idx) else {
            return;
        };
        note.pinned = !note.pinned;
        self.reorder(idx);
        self.commit();
    }

    fn reorder(&mut self, idx: usize) {
        // Only one row can change position. Keep the existing search results
        // and never move it across a tag header.
        if let Some(mut pos) = self.order.iter().position(|&r| r == Row::Note(idx)) {
            let key = self.book.sort_key(idx);
            while pos > 0 && matches!(self.order[pos-1],Row::Note(i) if self.book.sort_key(i)>key) {
                self.order.swap(pos, pos - 1);
                pos -= 1;
            }
            while matches!(self.order.get(pos+1),Some(&Row::Note(i)) if self.book.sort_key(i)<key) {
                self.order.swap(pos, pos + 1);
                pos += 1;
            }
        }
        self.reveal_selected(idx == self.book.selected);
    }

    fn commit(&mut self) {
        self.dirty = true;
        self.feedback = None;
        self.autosave();
    }

    fn schedule(&mut self) {
        self.dirty = true;
        self.feedback = None;
        unsafe {
            SetTimer(Some(self.h), SAVE, 500, None);
        }
        self.redraw();
    }

    fn remember_caret(&mut self) {
        self.book.notes[self.book.selected].caret = caret(self.body);
    }

    // Only record bounds after a move or resize. Opening a synced window on a
    // different monitor can clamp its position without any user interaction.
    fn remember_bounds(&mut self) {
        unsafe {
            if IsZoomed(self.h).as_bool() || IsIconic(self.h).as_bool() {
                return;
            }
            let mut r = RECT::default();
            if GetWindowRect(self.h, &mut r).is_ok() {
                let bounds = Some([
                    r.left,
                    r.top,
                    ((r.right - r.left) as f32 / self.scale).round() as i32,
                    ((r.bottom - r.top) as f32 / self.scale).round() as i32,
                ]);
                self.book.bounds = bounds;
            }
        }
    }

    fn capture_edits(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.h), SAVE);
        }
        self.sync_edits(true);
    }

    fn sync_edits(&mut self, record: bool) {
        if self.edited {
            let n = &mut self.book.notes[self.book.selected];
            let title = text(self.title);
            // A title-only edit should never read and reallocate a large body.
            let body = self.body_edited.then(|| text(self.body));
            if record {
                self.history.record(n, &title, body.as_deref().unwrap_or(&n.body));
            }
            if let Some(body) = body {
                n.update(title, body);
            } else {
                n.rename(title);
            }
            if self.stats_pending {
                self.stats.update(&n.body);
                self.stats_pending = false;
            }
            n.caret = caret(self.body);
            self.edited = false;
            self.body_edited = false;
            if self.searching {
                self.filter(true);
            } else {
                self.reorder(self.book.selected);
            }
        }
    }

    // Never supersede a file write. Edits made while the worker is busy
    // stay in the live book and form one new snapshot after completion.
    fn autosave(&mut self) {
        self.capture_edits();
        if !self.dirty || self.writing() {
            return;
        }
        if let Some(writer) = &mut self.writer {
            writer.submit((self.book.clone(), self.database.clone()));
            self.dirty = false;
            self.redraw();
        } else {
            self.save();
        }
    }

    fn completed(&mut self, result: std::io::Result<()>) {
        self.save_error = result.err();
        if self.save_error.is_some() {
            self.dirty = true;
        }
        self.redraw();
    }

    fn saved(&mut self) {
        if let Some(result) = self.writer.as_mut().and_then(Writer::poll) {
            let queued = self.dirty && !self.edited;
            self.completed(result);
            if queued {
                self.autosave();
            }
        }
    }

    // Ctrl+S, close, delete and location changes are durability boundaries.
    fn save(&mut self) -> bool {
        self.capture_edits();
        if self.writing() {
            let done = self.writer.as_mut().and_then(Writer::wait);
            if done.is_none() {
                self.writer = None;
            }
            self.completed(done.unwrap_or_else(|| Err(std::io::Error::other("保存线程已停止。"))));
        }
        if self.dirty {
            self.dirty = false;
            self.completed(self.database.save(self.book.clone()));
        }
        self.save_error.is_none()
    }

    fn feedback(&mut self, s: &'static str) {
        self.feedback = Some(s);
        unsafe {
            SetTimer(Some(self.h), FEEDBACK, 1800, None);
        }
        self.redraw();
    }

    fn update_query(&mut self) {
        let query = text(self.search).trim().to_lowercase();
        let active = !query.is_empty();
        if active && !self.searching {
            self.prior_scroll = self.scroll;
        }
        self.scroll = if active {
            0
        } else if self.searching {
            self.prior_scroll
        } else {
            self.scroll
        };
        self.searching = active;
        self.query = query;
        if active {
            self.wide = false;
        }
        self.resize();
        self.filter(false);
    }

    fn search(&mut self, on: bool) {
        self.dismiss_tags();
        if on {
            self.autosave();
            send(self.search, EM_SETSEL, 0, -1);
        } else {
            set_text(self.search, "");
            self.update_query();
        }
        unsafe {
            let _ = SetFocus(Some(if on { self.search } else { self.editor_target() }));
        }
    }

    fn action(&mut self, a: Action) {
        self.hot = None;
        if a != Action::AddTag {
            self.dismiss_tags();
        }
        match a {
            Action::Select(_) | Action::New | Action::Delete => {
                self.remember_caret();
                if a == Action::Delete || self.save_error.is_some() {
                    if !self.save() {
                        return;
                    }
                } else {
                    self.capture_edits();
                }
                let old = self.book.selected;
                let count = self.book.notes.len();
                match a {
                    Action::Select(i) if i < self.book.notes.len() => self.book.selected = i,
                    Action::New => self.book.new_note(),
                    Action::Delete => {
                        self.history.forget(self.book.current().id);
                        self.book.delete_current();
                    }
                    _ => return,
                }
                if !matches!(a, Action::Select(_)) {
                    self.refresh_groups();
                    if self.searching {
                        self.search(false);
                    }
                }
                if !self.searching {
                    self.book.reveal();
                }
                if old != self.book.selected || a == Action::Delete {
                    self.load_selected();
                    self.dirty |= a == Action::Delete || self.book.notes.len() != count;
                } else if a == Action::New {
                    self.end_preview();
                } else {
                    self.browse();
                }
                if matches!(a, Action::Select(_)) && !self.tree() {
                    self.reveal_selected(true);
                } else {
                    self.filter(true);
                }
                self.autosave();
                unsafe {
                    let _ = SetFocus(Some(if a == Action::New {
                        self.title
                    } else {
                        self.editor_target()
                    }));
                }
                if matches!(a, Action::Select(_)) && self.searching {
                    let n = self.book.current();
                    if let Some(range) = self.body_matches[self.book.selected]
                        .clone()
                        .filter(|_| book::find_text(&n.title, &self.query).is_none())
                    {
                        let body = &n.body;
                        let start = body[..range.start].encode_utf16().count();
                        let end = start + body[range].encode_utf16().count();
                        send(self.body, EM_SETSEL, start, end as isize);
                        send(self.body, EM_SCROLLCARET, 0, 0);
                        if let Some(p) = &mut self.preview {
                            p.search(&self.query);
                        }
                    }
                }
            }
            Action::All | Action::Tags => {
                self.book.tree = a == Action::Tags;
                self.scroll = 0;
                self.filter(true);
            }
            Action::Group(i) => {
                if let Some(g) = self.groups.get(i) {
                    self.book.opened = (self.book.opened.as_ref() != Some(&g.name)).then(|| g.name.clone());
                    self.filter(false);
                    if let Some(pos) = self.order.iter().position(|r| *r == Row::Group(i)) {
                        self.scroll = self.scroll.min(pos);
                    }
                }
            }
            Action::Chip(i) => {
                if self.searching {
                    self.search(false);
                }
                self.wide = false;
                self.book.tree = true;
                self.book.opened = self.book.current().tags.get(i).cloned();
                self.resize();
                self.filter(true);
            }
            Action::Remove(i) => {
                let idx = self.book.selected;
                if i < self.book.notes[idx].tags.len() {
                    self.book.notes[idx].tags.remove(i);
                    self.tags_changed(idx);
                }
            }
            Action::AddTag => self.focus_tag(),
            Action::Properties => self.properties(self.book.selected),
            Action::Copy => {
                let (title, body) = (text(self.title), text(self.body));
                let content = if title.is_empty() {
                    body
                } else if body.is_empty() {
                    title
                } else {
                    format!("{title}\r\n{body}")
                };
                if !content.is_empty() {
                    let ok = sys::set_clipboard_text(self.h, &content);
                    self.feedback(if ok { "已复制" } else { "复制失败" });
                }
            }
            Action::Pin => self.toggle_pin(self.book.selected),
            Action::Search => self.search(true),
            Action::Clear => self.search(false),
            Action::Preview => self.toggle_preview(),
            Action::CodeWrap(i) => {
                if let Some(p) = &mut self.preview {
                    p.toggle_wrap(i);
                    self.redraw();
                }
            }
            Action::BlockCopy(i) => {
                if let Some(p) = &mut self.preview {
                    if let Some(text) = p.copy_text(i) {
                        let ok = sys::set_clipboard_text(self.h, &text);
                        p.copied = ok.then_some(i);
                        let msg = if p.is_table(i) {
                            "已复制表格"
                        } else {
                            "已复制代码"
                        };
                        self.feedback(if ok { msg } else { "复制失败" });
                    }
                }
            }
            Action::Wrap if self.preview.is_none() => self.toggle_wrap(),
            Action::Wide => {
                if self.searching {
                    self.search(false);
                }
                self.wide = !self.wide;
                self.resize();
            }
            _ => {}
        }
    }
}

unsafe fn perform(h: HWND, a: Action) {
    match a {
        Action::Link(i, j) => {
            if let Some(Some(url)) = with_window(|w| Some(w.preview.as_ref()?.link(i, j)?.to_owned())) {
                sys::open(&url, "");
            }
        }
        Action::More => tags::overflow(h),
        Action::Theme => theme::menu(h),
        Action::Close => hide(h),
        Action::Min => {
            let _ = ShowWindow(h, SW_MINIMIZE);
        }
        Action::Max => {
            let _ = ShowWindow(
                h,
                if IsZoomed(h).as_bool() {
                    SW_RESTORE
                } else {
                    SW_MAXIMIZE
                },
            );
        }
        Action::Top => {
            let on = GetWindowLongPtrW(h, GWL_EXSTYLE) & WS_EX_TOPMOST.0 as isize != 0;
            let _ = SetWindowPos(
                h,
                Some(if on { HWND_NOTOPMOST } else { HWND_TOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(h), None, false);
        }
        Action::Delete => {
            let Some((path, id, created, label)) = with_window(|w| {
                w.sync_edits(true);
                let note = w.book.current();
                (
                    w.database.path.clone(),
                    note.id,
                    note.created,
                    crate::app::ellipsize(note.label(), 80),
                )
            }) else {
                return;
            };
            if crate::forms::confirm_delete_note(h, &label) {
                // A modal dialog pumps messages. Never delete a different note.
                with_window(|w| {
                    let target = w.book.current();
                    if w.h == h && w.database.path == path && (target.id, target.created) == (id, created) {
                        w.action(Action::Delete);
                    }
                });
            }
        }
        _ => {
            with_window(|w| w.action(a));
        }
    }
}

// Windows may send wheel input to the focused field instead of the pane
// under the pointer. Scroll that pane directly, without moving the caret.
fn wheel(wp: WPARAM, lp: LPARAM) {
    let mut pt = POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    };
    let delta = (wp.0 >> 16) as i16 as i32;
    with_window(|w| unsafe {
        if w.tag_edit.is_some() || !ScreenToClient(w.h, &mut pt).as_bool() {
            return;
        }
        let mut client = RECT::default();
        if GetClientRect(w.h, &mut client).is_err() || !PtInRect(&client, pt).as_bool() {
            return;
        }
        let list = !w.wide && (pt.x as f32) < w.editor_x() * w.scale;
        // MK_CONTROL / MK_SHIFT are carried in the low word of WM_MOUSEWHEEL.
        if !list && wp.0 & 0x0008 != 0 {
            w.wheel_remainder[2] += delta;
            let steps = w.wheel_remainder[2] / WHEEL_DELTA as i32;
            w.wheel_remainder[2] %= WHEEL_DELTA as i32;
            if steps != 0 {
                w.set_zoom(w.book.zoom + steps * 10);
            }
            return;
        }
        let horizontal = !list && (w.preview.is_some() || !w.book.wrap) && wp.0 & 0x0004 != 0;
        let mut lines = 3u32;
        let _ = SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some(std::ptr::from_mut(&mut lines).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let page = lines == u32::MAX;
        let units = if page { 1 } else { lines.min(1000) as i32 };
        // Keep high-resolution wheel and touchpad fractions separate per pane.
        let rem = &mut w.wheel_remainder[if horizontal { 3 } else { list as usize }];
        *rem -= delta * units;
        let steps = *rem / WHEEL_DELTA as i32;
        *rem %= WHEEL_DELTA as i32;
        if steps == 0 {
            return;
        }
        if list {
            let rows = w.rows();
            let distance = steps as isize * if page { rows as isize } else { 1 };
            w.scroll = w
                .scroll
                .saturating_add_signed(distance)
                .min(w.order.len().saturating_sub(rows));
            w.redraw();
        } else if horizontal
            && w.preview
                .as_mut()
                .is_some_and(|p| p.pan(pt.x as f32 / w.scale, pt.y as f32 / w.scale, steps as f32 * 24.))
        {
            w.redraw();
        } else if let Some(p) = &w.preview {
            let unit = if page {
                w.body_track.h as i32
            } else {
                (22 * w.book.zoom) / 100
            };
            w.scroll_preview(p.scroll.saturating_add(steps.saturating_mul(unit)));
        } else if horizontal {
            send(w.body, EM_LINESCROLL, (steps * 3) as usize, 0);
        } else if page {
            let code = if steps > 0 { SB_PAGEDOWN } else { SB_PAGEUP };
            for _ in 0..steps.unsigned_abs() {
                send(w.body, EM_SCROLL, code.0 as usize, 0);
            }
        } else {
            send(w.body, EM_LINESCROLL, 0, steps as isize);
        }
        if !list {
            w.invalidate(w.body_track);
        }
    });
}

pub(crate) fn key(msg: &MSG) -> bool {
    let Some((h, title, body, search, tag, info, searching, preview)) = with_window(|w| {
        (
            w.h,
            w.title,
            w.editor_target(),
            w.search,
            if w.tag_edit.is_some() { w.rename } else { w.tag },
            w.info,
            w.searching,
            w.preview.is_some(),
        )
    }) else {
        return false;
    };
    if ![title, body, search, tag, info, h].contains(&msg.hwnd) {
        return false;
    }
    unsafe {
        let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
        let key = VIRTUAL_KEY(msg.wParam.0 as u16);
        if preview && msg.hwnd == h && !down(VK_MENU) {
            match key {
                VK_ESCAPE => {
                    perform(h, Action::Preview);
                    return true;
                }
                VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT | VK_HOME | VK_END => {
                    with_window(|w| {
                        let Some(p) = &w.preview else { return };
                        let line = 22 * w.book.zoom / 100;
                        let page = (w.body_track.h as i32 - line).max(line);
                        let to = match key {
                            VK_HOME => 0,
                            VK_END => p.height,
                            VK_UP => p.scroll - line,
                            VK_DOWN => p.scroll + line,
                            VK_PRIOR => p.scroll - page,
                            _ => p.scroll + page,
                        };
                        w.scroll_preview(to);
                    });
                    return true;
                }
                _ => {}
            }
        }
        if (msg.hwnd == body || msg.hwnd == title)
            && !preview
            && down(VK_CONTROL)
            && !down(VK_MENU)
            && matches!(key, VK_Z | VK_Y)
        {
            with_window(|w| w.replay(key == VK_Y || down(VK_SHIFT)));
            return true;
        }
        if !preview && (msg.hwnd == body || msg.hwnd == title) && crate::text_input::paste_shortcut(key) {
            send(msg.hwnd, WM_PASTE, 0, 0);
            return true;
        }
        if down(VK_CONTROL)
            && !down(VK_MENU)
            && msg.hwnd == body
            && matches!(
                key,
                VK_OEM_PLUS | VK_ADD | VK_OEM_MINUS | VK_SUBTRACT | VK_0 | VK_NUMPAD0
            )
        {
            with_window(|w| {
                w.set_zoom(match key {
                    VK_OEM_PLUS | VK_ADD => w.book.zoom + 10,
                    VK_OEM_MINUS | VK_SUBTRACT => w.book.zoom - 10,
                    _ => 100,
                })
            });
            return true;
        }
        if down(VK_CONTROL) && !down(VK_MENU) && !down(VK_SHIFT) {
            match key {
                VK_N => perform(h, Action::New),
                VK_F => {
                    with_window(|w| w.search(true));
                }
                VK_S => {
                    if msg.hwnd == tag {
                        with_window(|w| {
                            if w.tag_edit.is_some() {
                                w.tag_key(VK_RETURN);
                            }
                        });
                    }
                    flush();
                }
                VK_A | VK_C | VK_INSERT if preview && msg.hwnd == h => {
                    with_window(|w| w.preview_command(if key == VK_A { EM_SETSEL } else { WM_COPY }));
                }
                VK_A => send(msg.hwnd, EM_SETSEL, 0, -1),
                _ => return false,
            }
        } else {
            match key {
                _ if msg.hwnd == tag && with_window(|w| w.tag_key(key)).unwrap_or(false) => {}
                VK_ESCAPE | VK_RETURN if msg.hwnd == info => {
                    let _ = SetFocus(Some(body));
                }
                VK_ESCAPE if searching || msg.hwnd == search => perform(h, Action::Clear),
                VK_ESCAPE => hide(h),
                VK_RETURN if msg.hwnd == search => {
                    if let Some(Some(Row::Note(i))) = with_window(|w| w.order.first().copied()) {
                        perform(h, Action::Select(i));
                    }
                }
                VK_RETURN if msg.hwnd == title => {
                    let _ = SetFocus(Some(body));
                }
                VK_TAB => {
                    let _ = SetFocus(Some(if msg.hwnd == body { title } else { body }));
                }
                _ => return false,
            }
        }
    }
    true
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_NCCALCSIZE => {
            // Keep the system sizing and snap behavior, but paint our own caption.
            if wp.0 != 0 && IsZoomed(h).as_bool() {
                let rect = &mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                if let Some(mon) = sys::monitor_of_rect(rect) {
                    *rect = mon.work_or_rect();
                }
            }
            return LRESULT(0);
        }
        WM_GETMINMAXINFO => {
            let s = GetDpiForWindow(h) as f32 / 96.;
            (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                x: (540. * s) as i32,
                y: (320. * s) as i32,
            };
            return LRESULT(0);
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            };
            let _ = ScreenToClient(h, &mut pt);
            if let Some(code) = with_window(|w| w.non_client(pt)) {
                return LRESULT(code as isize);
            }
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            return theme::edit_colors(HDC(wp.0 as _), GetDlgCtrlID(HWND(lp.0 as _)) == SEARCH);
        }
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            with_window(|w| {
                if w.mode == theme::Mode::System {
                    w.set_theme(w.mode);
                }
            });
            return DefWindowProcW(h, m, wp, lp);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PRINTCLIENT => {
            with_window(|w| w.paint(HDC(wp.0 as _)));
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            with_window(|w| w.paint(dc));
            let _ = EndPaint(h, &ps);
        }
        WM_COMMAND => {
            with_window(|w| match (wp.0 as u16 as i32, (wp.0 >> 16) as u32) {
                (SEARCH, EN_CHANGE) => w.update_query(),
                (SEARCH, EN_SETFOCUS) => {
                    w.autosave();
                    w.redraw();
                }
                (SEARCH, EN_KILLFOCUS) => w.redraw(),
                (TITLE, EN_SETFOCUS) => w.end_preview(),
                (TAG, EN_SETFOCUS | EN_CHANGE) => w.suggest(),
                (TAG, EN_KILLFOCUS) => w.dismiss_tags(),
                (BODY, EN_VSCROLL) => w.invalidate(w.body_track),
                (field @ (BODY | TITLE), EN_CHANGE) => {
                    w.body_edited |= field == BODY;
                    if field == BODY && !w.stats_pending {
                        w.stats_pending = true;
                        SetTimer(Some(h), STATS, 80, None);
                    }
                    w.edited = true;
                    w.schedule();
                }
                _ => {}
            });
        }
        WM_SIZE if wp.0 != SIZE_MINIMIZED as usize => {
            with_window(Window::resize);
        }
        WM_EXITSIZEMOVE => {
            with_window(|w| {
                w.remember_bounds();
                w.autosave();
            });
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                h,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            with_window(Window::resize);
        }
        WM_CLOSE => hide(h),
        WM_ENDSESSION if wp.0 != 0 => {
            flush();
        }
        WM_QUERYENDSESSION => {
            return LRESULT(flush() as isize);
        }
        WM_SETFOCUS => {
            if let Some(field) = with_window(|w| if w.searching { w.search } else { w.editor_target() })
                .filter(|&field| field != h)
            {
                let _ = SetFocus(Some(field));
            }
        }
        WM_KILLFOCUS => {
            with_window(Window::autosave);
        }
        WM_SETCURSOR if wp.0 == h.0 as usize && lp.0 as u16 as u32 == HTCLIENT => {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() && ScreenToClient(h, &mut pt).as_bool() {
                let icon = match with_window(|w| w.hit(pt)).flatten() {
                    Some(Action::Splitter) => IDC_SIZEWE,
                    Some(Action::PreviewText) => IDC_IBEAM,
                    Some(Action::Link(..) | Action::BlockCopy(_) | Action::CodeWrap(_)) => IDC_HAND,
                    _ => return DefWindowProcW(h, m, wp, lp),
                };
                if let Ok(cursor) = LoadCursorW(None, icon) {
                    SetCursor(Some(cursor));
                    return LRESULT(1);
                }
            }
            return DefWindowProcW(h, m, wp, lp);
        }
        WM_CAPTURECHANGED => {
            with_window(|w| match w.pressed.take() {
                Some(Action::Splitter) => {
                    w.hot = None;
                    w.redraw();
                }
                Some(Action::BodyScroll) => {
                    w.hot = None;
                    w.invalidate(w.body_track);
                }
                Some(Action::BlockScroll(_)) => {
                    w.hot = None;
                    w.redraw();
                }
                _ => {}
            });
        }
        WM_COPY | EM_SETSEL => {
            with_window(|w| w.preview_command(m));
        }
        WM_RBUTTONUP => {
            let mut pt = POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            };
            if matches!(
                with_window(|w| w.hit(pt)).flatten(),
                Some(Action::PreviewText | Action::Link(..))
            ) {
                let _ = ClientToScreen(h, &mut pt);
                edit_menu::show(
                    h,
                    LPARAM(((pt.x as u16 as usize) | ((pt.y as u16 as usize) << 16)) as isize),
                );
            } else {
                tags::context_menu(h, pt);
            }
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let pt = POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            };
            let action = with_window(|w| {
                if m != WM_LBUTTONDOWN && matches!(w.pressed, Some(Action::PreviewText | Action::Link(..))) {
                    w.select_preview(pt, false);
                    if w.preview.as_ref().is_some_and(markdown::Preview::has_selection) {
                        return Some(Action::PreviewText);
                    }
                }
                if let Some(Action::BlockScroll(i)) = w.pressed {
                    if m != WM_LBUTTONDOWN {
                        if let Some(p) = &mut w.preview {
                            p.drag_block(i, pt.x as f32 / w.scale, &mut w.drag_offset, false);
                            w.redraw();
                        }
                        if m == WM_MOUSEMOVE {
                            return w.pressed;
                        }
                    }
                }
                if w.pressed == Some(Action::BodyScroll) && m != WM_LBUTTONDOWN {
                    w.drag_body(pt.y, false);
                    if m == WM_MOUSEMOVE {
                        return Some(Action::BodyScroll);
                    }
                }
                if w.pressed == Some(Action::Splitter) && m != WM_LBUTTONDOWN {
                    w.drag_splitter(pt.x);
                    if m == WM_MOUSEMOVE {
                        return Some(Action::Splitter);
                    }
                }
                w.hit(pt)
            })
            .flatten();
            if m == WM_MOUSEMOVE {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut track);
                with_window(|w| w.hover(action));
            } else if m == WM_LBUTTONDOWN {
                if let Some((tag, rename, info, body)) =
                    with_window(|w| (w.tag, w.rename, w.info, w.editor_target()))
                {
                    if GetFocus() == rename
                        || (GetFocus() == tag && action != Some(Action::AddTag))
                        || (GetFocus() == info && action != Some(Action::Properties))
                    {
                        let _ = SetFocus(Some(body));
                    }
                }
                if action.is_some() {
                    SetCapture(h);
                    with_window(|w| {
                        w.pressed = action;
                        if matches!(action, Some(Action::PreviewText | Action::Link(..))) {
                            let _ = SetFocus(Some(h));
                            w.select_preview(pt, true);
                        }
                        if let (Some(Action::BlockScroll(i)), Some(p)) = (action, &mut w.preview) {
                            p.drag_block(i, pt.x as f32 / w.scale, &mut w.drag_offset, true);
                            w.redraw();
                        }
                        if action == Some(Action::BodyScroll) {
                            w.drag_body(pt.y, true);
                        }
                        if action == Some(Action::Splitter) {
                            w.drag_offset = pt.x as f32 / w.scale - (w.editor_x() - 30.);
                            w.redraw();
                        }
                    });
                }
            } else {
                let pressed = with_window(|w| w.pressed.take()).flatten();
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
                if pressed == Some(Action::BodyScroll) {
                    with_window(|w| {
                        w.hot = action;
                        w.invalidate(w.body_track);
                    });
                } else if matches!(pressed, Some(Action::Splitter | Action::BlockScroll(_))) {
                    with_window(|w| {
                        w.hot = action;
                        w.redraw();
                    });
                } else if let (Some(Action::Select(idx)), Some(Action::Group(group))) = (pressed, action) {
                    with_window(|w| w.transfer(idx, group, GetKeyState(VK_CONTROL.0 as i32) < 0));
                } else if let Some(a) = action.filter(|_| pressed == action) {
                    if a == Action::Scroll {
                        with_window(|w| w.scroll_to(pt.y));
                    } else {
                        perform(h, a);
                    }
                }
            }
        }
        crate::WM_MOUSELEAVE => {
            with_window(|w| w.hover(None));
        }
        WM_MOUSEWHEEL => {
            wheel(wp, lp);
        }
        WM_SAVED => {
            with_window(Window::saved);
        }
        WM_TIMER if wp.0 == STATS => {
            let _ = KillTimer(Some(h), STATS);
            with_window(|w| {
                if w.stats_pending {
                    w.stats.update(&text(w.body));
                    w.stats_pending = false;
                    w.redraw_status();
                }
            });
        }
        WM_TIMER if wp.0 == SAVE => {
            with_window(Window::autosave);
        }
        WM_TIMER if wp.0 == FEEDBACK => {
            let _ = KillTimer(Some(h), FEEDBACK);
            with_window(|w| {
                w.feedback = None;
                if let Some(p) = &mut w.preview {
                    p.copied = None;
                }
                w.redraw();
            });
        }
        WM_NCDESTROY => {
            WINDOW.with(|slot| {
                if let Ok(mut s) = slot.try_borrow_mut() {
                    s.take();
                }
            });
            return DefWindowProcW(h, m, wp, lp);
        }
        _ => return DefWindowProcW(h, m, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests;
