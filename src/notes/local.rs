//! Per-user editor preferences. Never sync window geometry or caret positions
//! with the note library. A reused id must not inherit a deleted note's caret.
use super::{store, theme::Mode, Book};
use std::fmt::Write;

pub(super) fn save(book: &Book, mode: Mode) {
    let n = book.current();
    let mut text = format!("selected={}.{}\ntree={}\n", n.id, n.created, book.tree);
    let _ = writeln!(text, "wrap={}\nzoom={}", book.wrap, book.zoom);
    let _ = writeln!(text, "theme={}", mode.key());
    if let Some(tag) = &book.opened {
        let _ = writeln!(text, "expanded={tag}");
    }
    if let Some(width) = book.list_width {
        let _ = writeln!(text, "width={width}");
    }
    if let Some([x, y, w, h]) = book.bounds {
        let _ = writeln!(text, "bounds={x},{y},{w},{h}");
    }
    for n in book.notes.iter().filter(|n| n.caret != 0) {
        let _ = writeln!(text, "caret.{}.{}={}", n.id, n.created, n.caret);
    }
    store::save_notes_window(&text);
}

pub(super) fn restore(book: &mut Book) -> Mode {
    let Some(text) = store::notes_window_path().and_then(|path| std::fs::read_to_string(path).ok()) else {
        return Mode::System;
    };
    apply(book, &text)
}

fn apply(book: &mut Book, text: &str) -> Mode {
    let mut mode = Mode::System;
    let index = |book: &Book, key: &str| {
        let (id, created) = key.split_once('.')?;
        let i = book
            .notes
            .binary_search_by_key(&id.parse::<i64>().ok()?, |n| n.id)
            .ok()?;
        (book.notes[i].created == created.parse::<u64>().ok()?).then_some(i)
    };
    for (key, value) in text.lines().filter_map(|s| s.split_once('=')) {
        match key {
            "theme" => {
                mode = match value {
                    "light" => Mode::Light,
                    "dark" => Mode::Dark,
                    _ => Mode::System,
                }
            }
            "selected" => {
                if let Some(i) = index(book, value) {
                    book.selected = i;
                }
            }
            "tree" => book.tree = value == "true",
            "wrap" => book.wrap = value != "false",
            "zoom" => book.zoom = value.parse::<i32>().unwrap_or(100).clamp(50, 300),
            "expanded" => book.opened = Some(value.to_owned()),
            "width" => book.list_width = value.parse().ok().filter(|&v| v > 0),
            "bounds" => {
                let mut parts = value.split(',').map(str::parse::<i32>);
                if let (Some(Ok(x)), Some(Ok(y)), Some(Ok(w)), Some(Ok(h)), None) = (
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                    parts.next(),
                ) {
                    if w > 0 && h > 0 {
                        book.bounds = Some([x, y, w, h]);
                    }
                }
            }
            _ => {
                if let Some(i) = key.strip_prefix("caret.").and_then(|k| index(book, k)) {
                    book.notes[i].caret = value.parse().unwrap_or(0);
                }
            }
        }
    }
    mode
}
