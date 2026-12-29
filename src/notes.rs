//! A single modeless notes window on the UI thread. The notch only posts
//! requests, so activating an edit control never happens inside a panel click.
mod book;
mod database;
mod sqlite;
use database::Database;
mod location;
pub(crate) use location::{change_directory, directory};
mod properties;
mod tags;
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
            Controls::{EM_GETSEL, EM_LIMITTEXT, EM_REPLACESEL, EM_SCROLLCARET, EM_SETSEL},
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
const SEARCH: i32 = 1;
const TITLE: i32 = 2;
const FIELD_LIMIT: usize = 512;
const BODY: i32 = 3;
const TAG: i32 = 4;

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
    let _ = ShowWindow(
        h,
        if IsIconic(h).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        },
    );
    let _ = SetForegroundWindow(h);
    if let Some(edit) = with_window(|w| if w.searching { w.search } else { w.body }) {
        let _ = SetFocus(Some(edit));
    }
}

pub(crate) fn flush() -> bool {
    with_window(|w| {
        w.remember();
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
    if flush() {
        let _ = ShowWindow(h, SW_HIDE);
        with_window(|w| w.surface = None);
    } else {
        MessageBoxW(
            Some(h),
            w!("无法保存笔记，请检查数据目录及磁盘空间。当前内容仍保留在窗口中。"),
            w!("Nock · 笔记"),
            MB_ICONWARNING,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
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
    Properties,
    Delete,
    Select(usize),
    Scroll,
    Splitter,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Row {
    Group(usize),
    Note(usize),
}

type Writer = crate::background::Latest<(Book, Database), bool>;

struct Window {
    h: HWND,
    search: HWND,
    title: HWND,
    body: HWND,
    tag: HWND,
    popup: HWND,
    info: HWND,
    characters: usize,
    choices: Vec<tags::Choice>,
    choice: usize,
    first_choice: usize,
    groups: Vec<book::Group>,
    query: String,
    prior_scroll: usize,
    fonts: Vec<HFONT>,
    scale: f32,
    surface: Option<(i32, i32, Gfx)>,
    book: Book,
    database: Database,
    writer: Option<Writer>,
    dirty: bool,
    edited: bool,
    failed: bool,
    feedback: Option<&'static str>,
    order: Vec<Row>,
    scroll: usize,
    wide: bool,
    searching: bool,
    hot: Option<Action>,
    pressed: Option<Action>,
    split_offset: f32,
    hits: Vec<(Rect, Action)>,
}

impl Drop for Window {
    fn drop(&mut self) {
        for font in self.fonts.drain(..) {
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

fn caret(h: HWND) -> usize {
    let mut end = 0u32;
    send(h, EM_GETSEL, 0, &mut end as *mut u32 as isize);
    end as usize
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
    unsafe fn create(notch: HWND, database: Database) -> windows::core::Result<Self> {
        let book = database.snapshot();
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
        let edit = |id: i32, cue: PCWSTR| -> windows::core::Result<HWND> {
            let flags = if id == BODY {
                ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN
            } else {
                ES_AUTOHSCROLL
            };
            let field = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                None,
                WS_CHILD | WS_CLIPSIBLINGS | WS_TABSTOP | WINDOW_STYLE(flags as u32),
                0,
                0,
                1,
                1,
                Some(h),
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
            windows::Win32::UI::Shell::SetWindowSubclass(
                field,
                Some(view::edit_proc),
                id as usize,
                cue.as_ptr() as usize,
            )
            .ok()?;
            Ok(field)
        };
        let child = |name: PCWSTR| {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                name,
                None,
                WS_CHILD | WS_CLIPSIBLINGS,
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
        let (search, title, body, tag, popup, info) = match (
            edit(SEARCH, w!("搜索标题、标签和正文")),
            edit(TITLE, w!("笔记标题")),
            edit(BODY, PCWSTR::null()),
            edit(TAG, w!("添加标签…")),
            child(popup_class),
            child(info_class),
        ) {
            (Ok(s), Ok(t), Ok(b), Ok(tag), Ok(popup), Ok(info)) => (s, t, b, tag, popup, info),
            _ => {
                let _ = DestroyWindow(h);
                return Err(windows::core::Error::from_thread());
            }
        };
        let mut win = Self {
            h,
            search,
            title,
            body,
            tag,
            popup,
            info,
            characters: 0,
            choices: vec![],
            choice: 0,
            first_choice: 0,
            groups: vec![],
            query: String::new(),
            prior_scroll: 0,
            fonts: Vec::new(),
            scale: 0.,
            surface: None,
            book,
            database,
            writer: Writer::new(h, WM_SAVED, |(book, db)| db.save(book).is_ok()),
            dirty: false,
            edited: false,
            failed: false,
            feedback: None,
            order: Vec::new(),
            scroll: 0,
            wide: false,
            searching: false,
            hot: None,
            pressed: None,
            split_offset: 0.,
            hits: Vec::new(),
        };

        win.refresh_groups();
        win.load_selected();
        Ok(win)
    }

    fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.h), None, false);
        }
    }

    fn refresh_groups(&mut self) {
        self.groups = self.book.groups();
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
        let notes = self.book.order(&self.query);
        self.order.clear();
        if self.tree() {
            for (i, g) in self.groups.iter().enumerate() {
                self.order.push(Row::Group(i));
                if self.book.opened.as_ref() == Some(&g.name) {
                    self.order.extend(
                        notes
                            .iter()
                            .copied()
                            .filter(|&idx| self.book.notes[idx].belongs(&g.name))
                            .map(Row::Note),
                    );
                }
            }
        } else {
            self.order.extend(notes.into_iter().map(Row::Note));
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
        self.dismiss_tags();
        self.resize();
        let n = self.book.current();
        self.characters = n.character_count();
        set_text(self.title, &n.title);
        send(self.title, EM_SETSEL, 0, 0);
        set_text(self.body, &n.body);
        let p = n.caret.min(unsafe { GetWindowTextLengthW(self.body) } as usize);
        send(self.body, EM_SETSEL, p, p as isize);
        send(self.body, EM_SCROLLCARET, 0, 0);
        self.feedback = None;
        self.filter(true);
    }

    fn writing(&self) -> bool {
        self.writer.as_ref().is_some_and(Writer::pending)
    }

    fn toggle_pin(&mut self, idx: usize) {
        let Some(note) = self.book.notes.get_mut(idx) else {
            return;
        };
        note.pinned = !note.pinned;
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
        self.commit();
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

    fn remember(&mut self) {
        let pos = caret(self.body);
        let n = &mut self.book.notes[self.book.selected];
        if n.caret != pos {
            n.caret = pos;
            self.dirty = true;
        }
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
                if self.book.bounds != bounds {
                    self.book.bounds = bounds;
                    self.dirty = true;
                }
            }
        }
    }

    fn capture_edits(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.h), SAVE);
        }
        if self.edited {
            let n = &mut self.book.notes[self.book.selected];
            n.update(text(self.title), text(self.body));
            self.characters = n.character_count();
            n.caret = caret(self.body);
            self.edited = false;
            self.filter(true);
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

    fn completed(&mut self, ok: bool) {
        self.failed = !ok;
        if !ok {
            self.dirty = true;
        }
        self.redraw();
    }

    fn saved(&mut self) {
        if let Some(ok) = self.writer.as_mut().and_then(Writer::poll) {
            let queued = self.dirty && !self.edited;
            self.completed(ok);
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
            self.completed(done.unwrap_or(false));
        }
        if self.dirty {
            self.failed = self.database.save(self.book.clone()).is_err();
            if !self.failed {
                self.dirty = false;
            }
            self.redraw();
        }
        !self.failed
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
            let _ = SetFocus(Some(if on { self.search } else { self.body }));
        }
    }

    fn action(&mut self, a: Action) {
        self.hot = None;
        if a != Action::AddTag {
            self.dismiss_tags();
        }
        match a {
            Action::Select(_) | Action::New | Action::Delete => {
                self.remember();
                self.capture_edits();
                if (a == Action::Delete || self.failed) && !self.save() {
                    return;
                }
                let old = self.book.selected;
                let query = self.query.clone();
                match a {
                    Action::Select(i) if i < self.book.notes.len() => self.book.selected = i,
                    Action::New => self.book.new_note(),
                    Action::Delete => self.book.delete_current(),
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
                    self.commit();
                } else {
                    self.filter(true);
                    self.autosave();
                }
                unsafe {
                    let _ = SetFocus(Some(if a == Action::New { self.title } else { self.body }));
                }
                if matches!(a, Action::Select(_)) && !query.is_empty() && !query.starts_with(['#', '＃']) {
                    let n = self.book.current();
                    if n.title.to_lowercase().contains(&query)
                        || n.tags.iter().any(|t| t.to_lowercase().contains(&query))
                    {
                        return;
                    }
                    let body = &n.body;
                    if let Some(range) = book::find_text(body, &query) {
                        let start = body[..range.start].encode_utf16().count();
                        let end = start + body[range].encode_utf16().count();
                        send(self.body, EM_SETSEL, start, end as isize);
                        send(self.body, EM_SCROLLCARET, 0, 0);
                    }
                }
            }
            Action::All | Action::Tags => {
                self.book.tree = a == Action::Tags;
                self.scroll = 0;
                self.filter(true);
                self.schedule();
            }
            Action::Group(i) => {
                if let Some(g) = self.groups.get(i) {
                    self.book.opened = (self.book.opened.as_ref() != Some(&g.name)).then(|| g.name.clone());
                    self.filter(false);
                    if let Some(pos) = self.order.iter().position(|r| *r == Row::Group(i)) {
                        self.scroll = self.scroll.min(pos);
                    }
                    self.schedule();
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
                self.schedule();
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
        Action::More => tags::overflow(h),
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
        Action::Delete
            if MessageBoxW(
                Some(h),
                w!("确定要删除当前笔记吗？"),
                w!("Nock · 笔记"),
                MB_ICONQUESTION | MB_YESNO | MB_DEFBUTTON2,
            ) != IDYES => {}
        _ => {
            with_window(|w| w.action(a));
        }
    }
}

pub(crate) fn key(msg: &MSG) -> bool {
    let Some((h, title, body, search, tag, info, searching)) =
        with_window(|w| (w.h, w.title, w.body, w.search, w.tag, w.info, w.searching))
    else {
        return false;
    };
    if ![title, body, search, tag, info, h].contains(&msg.hwnd) {
        return false;
    }
    unsafe {
        let down = |k: VIRTUAL_KEY| GetKeyState(k.0 as i32) < 0;
        let key = VIRTUAL_KEY(msg.wParam.0 as u16);
        if (msg.hwnd == body || msg.hwnd == title) && crate::text_input::paste_shortcut(key) {
            send(msg.hwnd, WM_PASTE, 0, 0);
            return true;
        }
        if down(VK_CONTROL) && !down(VK_MENU) && !down(VK_SHIFT) {
            match key {
                VK_N => perform(h, Action::New),
                VK_F => {
                    with_window(|w| w.search(true));
                }
                VK_S => {
                    flush();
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
            let dc = HDC(wp.0 as _);
            let bg = if GetDlgCtrlID(HWND(lp.0 as _)) == SEARCH {
                COLORREF(0x002d2622)
            } else {
                COLORREF(0x00251f1c)
            };
            SetTextColor(dc, COLORREF(0x00f6f3f1));
            SetBkColor(dc, bg);
            SetDCBrushColor(dc, bg);
            return LRESULT(GetStockObject(DC_BRUSH).0 as isize);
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
                (TAG, EN_SETFOCUS | EN_CHANGE) => w.suggest(),
                (TAG, EN_KILLFOCUS) => w.dismiss_tags(),
                (BODY | TITLE, EN_CHANGE) => {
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
                w.remember();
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
            if let Some(field) = with_window(|w| if w.searching { w.search } else { w.body }) {
                let _ = SetFocus(Some(field));
            }
        }
        WM_KILLFOCUS => {
            with_window(Window::autosave);
        }
        WM_SETCURSOR if wp.0 == h.0 as usize && lp.0 as u16 as u32 == HTCLIENT => {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok()
                && ScreenToClient(h, &mut pt).as_bool()
                && with_window(|w| w.hit(pt)) == Some(Some(Action::Splitter))
            {
                if let Ok(cursor) = LoadCursorW(None, IDC_SIZEWE) {
                    SetCursor(Some(cursor));
                    return LRESULT(1);
                }
            }
            return DefWindowProcW(h, m, wp, lp);
        }
        WM_CAPTURECHANGED => {
            with_window(|w| {
                if w.pressed.take() == Some(Action::Splitter) {
                    w.hot = None;
                    w.redraw();
                }
            });
        }
        WM_RBUTTONUP => tags::context_menu(
            h,
            POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            },
        ),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let pt = POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            };
            let action = with_window(|w| {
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
                with_window(|w| {
                    if w.hot != action {
                        w.hot = action;
                        w.redraw();
                    }
                });
            } else if m == WM_LBUTTONDOWN {
                if let Some((tag, info, body)) = with_window(|w| (w.tag, w.info, w.body)) {
                    if (GetFocus() == tag && action != Some(Action::AddTag))
                        || (GetFocus() == info && action != Some(Action::Properties))
                    {
                        let _ = SetFocus(Some(body));
                    }
                }
                if action.is_some() {
                    SetCapture(h);
                    with_window(|w| {
                        w.pressed = action;
                        if action == Some(Action::Splitter) {
                            w.split_offset = pt.x as f32 / w.scale - (w.editor_x() - 30.);
                            w.redraw();
                        }
                    });
                }
            } else {
                let pressed = with_window(|w| w.pressed.take()).flatten();
                if GetCapture() == h {
                    let _ = ReleaseCapture();
                }
                if pressed == Some(Action::Splitter) {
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
            with_window(|w| {
                w.hot = None;
                w.redraw();
            });
        }
        WM_MOUSEWHEEL => {
            let mut pt = POINT {
                x: lp.0 as i16 as i32,
                y: (lp.0 >> 16) as i16 as i32,
            };
            let _ = ScreenToClient(h, &mut pt);
            with_window(|w| {
                if !w.wide && (pt.x as f32) < w.editor_x() * w.scale {
                    let delta = (wp.0 >> 16) as i16;
                    w.scroll = w
                        .scroll
                        .saturating_add_signed(-3 * delta.signum() as isize)
                        .min(w.order.len().saturating_sub(w.rows()));
                    w.redraw();
                }
            });
        }
        WM_SAVED => {
            with_window(Window::saved);
        }
        WM_TIMER if wp.0 == SAVE => {
            with_window(Window::autosave);
        }
        WM_TIMER if wp.0 == FEEDBACK => {
            let _ = KillTimer(Some(h), FEEDBACK);
            with_window(|w| {
                w.feedback = None;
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
