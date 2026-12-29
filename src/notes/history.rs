//! Session-only text history. The live Book is the baseline until a batch
//! ends. Only the changed spans survive, never a full snapshot per keystroke.
use super::*;
use std::collections::VecDeque;
use windows::Win32::UI::Controls::{EM_CANUNDO, EM_UNDO};

const STEPS: usize = 100;
const BUDGET: usize = 8 * 1024 * 1024;
type Selection = (usize, usize);

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Typing,
    Backspace,
    Delete,
    Single,
    Reset,
}

struct Batch {
    field: i32,
    kind: Kind,
    before: Selection,
    after: Selection,
}

struct Step {
    note: i64,
    field: i32,
    offset: usize,
    removed: Box<[u16]>,
    inserted: Box<[u16]>,
    before: Selection,
    after: Selection,
    undone: bool,
}

impl Step {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + 2 * (self.removed.len() + self.inserted.len())
    }
}

#[derive(Default)]
pub(super) struct History {
    steps: VecDeque<Step>,
    batch: Option<Batch>,
    bytes: usize,
}

impl History {
    fn discard(&mut self, mut remove: impl FnMut(&Step) -> bool) {
        self.steps.retain(|s| {
            if remove(s) {
                self.bytes -= s.bytes();
                false
            } else {
                true
            }
        });
    }

    pub(super) fn forget(&mut self, note: i64) {
        self.discard(|s| s.note == note);
    }

    pub(super) fn next(&self, note: i64, redo: bool) -> Option<usize> {
        let matches = |s: &Step| s.note == note && s.undone == redo;
        if redo {
            self.steps.iter().position(matches)
        } else {
            self.steps.iter().rposition(matches)
        }
    }

    fn push(&mut self, step: Step) {
        let id = step.note;
        self.discard(|s| s.note == id && s.undone);
        debug_assert!(step.bytes() <= BUDGET);
        if self.steps.iter().filter(|s| s.note == id).count() >= STEPS {
            let i = self.steps.iter().position(|s| s.note == id).unwrap();
            self.bytes -= self.steps.remove(i).unwrap().bytes();
        }
        while self.bytes + step.bytes() > BUDGET || self.steps.len() >= 512 {
            let old = self.steps.pop_front().unwrap();
            self.bytes -= old.bytes();
            // A remaining redo chain would depend on the evicted edit.
            if old.undone {
                self.forget(old.note);
            }
        }
        self.bytes += step.bytes();
        self.steps.push_back(step);
    }

    pub(super) fn record(&mut self, n: &book::Note, title: &str, body: &str) {
        let batch = self.batch.take();
        for (field, old, new) in [(TITLE, n.title.as_str(), title), (BODY, n.body.as_ref(), body)] {
            if std::ptr::eq(old, new) || old == new {
                continue;
            }
            let edit = batch.as_ref().filter(|b| b.field == field);
            if edit.is_some_and(|b| b.kind == Kind::Reset) {
                self.discard(|s| s.note == n.id && s.field == field);
                continue;
            }
            // Scan the UTF-8 strings in place, but respect the original EDIT
            // selection (UTF-16 offsets) even in a run of identical characters.
            let (a, b) = edit.map_or((usize::MAX, 0), |e| e.before);
            let (mut head, mut start) = (0, 0);
            for (x, y) in old.chars().zip(new.chars()) {
                if x != y || start + x.len_utf16() > a {
                    break;
                }
                head += x.len_utf8();
                start += x.len_utf16();
            }
            let splits_crlf = |s: &str, i: usize| {
                i > 0 && s.as_bytes()[i - 1] == b'\r' && s.as_bytes().get(i) == Some(&b'\n')
            };
            if splits_crlf(old, head) || splits_crlf(new, head) {
                head -= 1;
                start -= 1;
            }
            let mut left = old[head..].encode_utf16().count();
            let mut tail = 0;
            for (x, y) in old[head..].chars().rev().zip(new[head..].chars().rev()) {
                if x != y || start + left - x.len_utf16() < b {
                    break;
                }
                tail += x.len_utf8();
                left -= x.len_utf16();
            }
            if tail > 0 && (splits_crlf(old, old.len() - tail) || splits_crlf(new, new.len() - tail)) {
                tail -= 1;
                left += 1;
            }
            let removed = &old[head..old.len() - tail];
            let inserted = &new[head..new.len() - tail];
            let added = inserted.encode_utf16().count();
            // An oversized paste is not undoable. Do not allocate a second
            // copy of it just to evict it from the history immediately.
            if left + added > (BUDGET - std::mem::size_of::<Step>()) / 2 {
                self.forget(n.id);
                continue;
            }
            let end = start + left;
            let next = start + added;
            self.push(Step {
                note: n.id,
                field,
                offset: start,
                removed: removed.encode_utf16().collect(),
                inserted: inserted.encode_utf16().collect(),
                before: edit.map_or((start, end), |e| e.before),
                after: edit.map_or((next, next), |e| e.after),
                undone: false,
            });
        }
    }
}

impl Window {
    fn before_input(&mut self, field: i32, kind: Kind, pos: Selection) {
        if self.edited {
            if self.history.batch.as_ref().is_some_and(|b| {
                b.field == field
                    && b.kind == kind
                    && matches!(kind, Kind::Typing | Kind::Backspace | Kind::Delete)
                    && b.after == pos
                    && pos.0 == pos.1
            }) {
                return;
            }
            self.sync_edits(true);
        }
        self.history.batch = Some(Batch {
            field,
            kind,
            before: pos,
            after: pos,
        });
    }

    pub(super) fn replay(&mut self, redo: bool) -> bool {
        self.sync_edits(true);
        let id = self.book.current().id;
        let Some(index) = self.history.next(id, redo) else {
            return false;
        };
        let step = &self.history.steps[index];
        let field = if step.field == BODY { self.body } else { self.title };
        let (from, to, sel) = if redo {
            (&step.removed, &step.inserted, step.after)
        } else {
            (&step.inserted, &step.removed, step.before)
        };
        let mut replacement = to.to_vec();
        replacement.push(0);
        unsafe {
            let _ = SetFocus(Some(field));
        }
        send(field, EM_SETSEL, step.offset, (step.offset + from.len()) as isize);
        // Native notifications re-enter while the window is borrowed, so this
        // change is persisted explicitly and never recorded as a fresh edit.
        send(field, EM_REPLACESEL, 0, replacement.as_ptr() as isize);
        send(field, EM_SETSEL, sel.0, sel.1 as isize);
        send(field, EM_SCROLLCARET, 0, 0);
        self.history.steps[index].undone = !redo;
        self.stats_pending |= field == self.body;
        self.body_edited = field == self.body;
        self.edited = true;
        self.sync_edits(false);
        self.schedule();
        true
    }
}

// Only subclass user input. Internal WM_SETTEXT calls for loading a note or
// replacing the wrapping control already hold the Window borrow.
pub(super) unsafe fn input(h: HWND, field: i32, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if msg == EM_CANUNDO {
        return with_window(|w| {
            LRESULT((w.edited || w.history.next(w.book.current().id, false).is_some()) as isize)
        });
    }
    if matches!(msg, WM_UNDO | EM_UNDO) || (msg == WM_CHAR && matches!(wp.0, 25 | 26)) {
        return with_window(|w| LRESULT(w.replay(msg == WM_CHAR && wp.0 == 25) as isize));
    }
    let kind = match msg {
        WM_SETTEXT => Kind::Reset,
        WM_CHAR if wp.0 == 8 => Kind::Backspace,
        WM_KEYDOWN if wp.0 == VK_DELETE.0 as usize => Kind::Delete,
        WM_CHAR if wp.0 >= 32 => Kind::Typing,
        WM_CHAR if wp.0 == 13 => Kind::Single,
        WM_CUT | WM_CLEAR | EM_REPLACESEL => Kind::Single,
        _ => return None,
    };
    with_window(|w| w.before_input(field, kind, selection(h)))?;
    let result = windows::Win32::UI::Shell::DefSubclassProc(h, msg, wp, lp);
    with_window(|w| {
        // Multiline EDIT does not reliably send EN_CHANGE for WM_SETTEXT.
        if kind == Kind::Reset && result.0 != 0 && !w.edited {
            w.edited = true;
            w.body_edited = field == BODY;
            w.stats_pending |= field == BODY;
            w.schedule();
        }
        if let Some(b) = &mut w.history.batch {
            b.after = selection(h);
        }
    });
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_cover_utf16_pairs_and_crlf_without_copying_unchanged_text() {
        for (old, new, offset, removed, inserted) in [
            ("甲📝文\r\n乙", "甲📁文\r\n乙", 1, "📝", "📁"),
            ("📝文\r\nabc", "📝文\r\nabc!", 8, "", "!"),
            ("甲\r\n乙", "甲\n乙", 1, "\r\n", "\n"),
            ("甲\n乙", "甲\r\n乙", 1, "\n", "\r\n"),
            ("a📝b", "ab", 1, "📝", ""),
        ] {
            let mut history = History::default();
            let n = book::Note {
                body: old.into(),
                ..Default::default()
            };
            history.record(&n, "", new);
            let step = history.steps.back().unwrap();
            assert_eq!(step.offset, offset);
            assert_eq!(String::from_utf16(&step.removed).unwrap(), removed);
            assert_eq!(String::from_utf16(&step.inserted).unwrap(), inserted);
        }
    }

    #[test]
    fn history_is_bounded_and_eviction_never_leaves_a_broken_redo_chain() {
        let mut history = History::default();
        let note = Book::default();
        for _ in 0..STEPS + 1 {
            history.record(note.current(), "", "字");
        }
        assert_eq!(history.steps.len(), STEPS);
        for step in &mut history.steps {
            step.undone = true;
        }
        let mut large = history.steps.pop_back().unwrap();
        history.bytes -= large.bytes();
        large.note = 2;
        large.undone = false;
        large.inserted = vec![65; BUDGET / 2 - 256].into_boxed_slice();
        history.push(large);
        assert!(history.bytes <= BUDGET);
        assert_eq!(history.next(1, true), None);
        assert_eq!(history.next(2, false), Some(0));
        history.forget(2);
        assert_eq!(history.bytes, 0);
    }
}
