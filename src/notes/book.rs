//! In-memory note model and list ordering.
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Note {
    pub id: i64,
    pub title: String,
    pub body: Arc<str>,
    pub tags: Vec<String>,
    pub pinned: bool,
    // UTC milliseconds. Zero means the original file had no creation date.
    pub created: u64,
    pub modified: u64,
    // Native EDIT indices count UTF-16 code units, including CRLF pairs.
    pub caret: usize,
}

pub(super) fn clean_tag(s: &str) -> &str {
    s.trim().trim_start_matches(['#', '＃']).trim()
}

// Map a case-insensitive match back to original byte boundaries even when
// the lowercase representation of a character has a different length.
pub(super) fn find_text(s: &str, lower: &str) -> Option<std::ops::Range<usize>> {
    if lower.is_empty() {
        return None;
    }
    if s.is_ascii() {
        let i = s.to_ascii_lowercase().find(lower)?;
        return Some(i..i + lower.len());
    }
    let start = s.to_lowercase().find(lower)?;
    let mut offset = 0;
    let mut left = 0;
    for (i, c) in s.char_indices() {
        if offset <= start {
            left = i;
        }
        offset += c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if offset >= start + lower.len() {
            return Some(left..i + c.len_utf8());
        }
    }
    None
}

#[derive(Debug, PartialEq)]
pub(super) struct Group {
    pub name: String,
    pub count: usize,
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Note {
    fn new() -> Self {
        Self {
            id: 1,
            created: timestamp(),
            ..Default::default()
        }
    }

    pub fn character_count(&self) -> usize {
        self.body.chars().filter(|c| !c.is_whitespace()).count()
    }

    pub fn line_count(&self) -> usize {
        usize::from(!self.body.is_empty()) + self.body.matches('\n').count()
    }

    pub fn belongs(&self, name: &str) -> bool {
        if name.is_empty() {
            self.tags.is_empty()
        } else {
            self.tags.iter().any(|t| t == name)
        }
    }

    fn matches(&self, query: &str) -> bool {
        let key = clean_tag(query);
        query.is_empty()
            || self.tags.iter().any(|t| t.to_lowercase().contains(key))
            || (!query.starts_with(['#', '＃'])
                && (self.title.to_lowercase().contains(key) || self.body.to_lowercase().contains(key)))
    }

    pub fn label(&self) -> &str {
        if !self.title.trim().is_empty() {
            return self.title.trim();
        }
        self.body
            .lines()
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("无标题笔记")
    }

    pub fn update(&mut self, title: String, body: String) {
        if self.title != title || self.body.as_ref() != body {
            self.title = title;
            self.body = body.into();
            self.modified = timestamp();
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Book {
    pub notes: Vec<Note>,
    pub tree: bool,
    // None is collapsed. An empty name represents notes with no tags.
    pub opened: Option<String>,
    // Preferred width in DIPs. A temporarily smaller window only limits its display.
    pub list_width: Option<i32>,
    pub selected: usize,
    // Screen origin in physical pixels, size in DIPs.
    pub bounds: Option<[i32; 4]>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            notes: vec![Note::new()],
            selected: 0,
            tree: false,
            opened: None,
            list_width: None,
            bounds: None,
        }
    }
}

impl Book {
    pub fn current(&self) -> &Note {
        &self.notes[self.selected]
    }

    pub fn groups(&self) -> Vec<Group> {
        let mut counts = std::collections::BTreeMap::new();
        let mut untagged = 0;
        for note in &self.notes {
            if note.tags.is_empty() {
                untagged += 1;
            }
            for tag in &note.tags {
                *counts.entry(tag).or_insert(0) += 1;
            }
        }
        let mut groups: Vec<_> = counts
            .into_iter()
            .map(|(t, count)| Group {
                name: t.clone(),
                count,
            })
            .collect();
        if untagged > 0 {
            groups.push(Group {
                name: String::new(),
                count: untagged,
            });
        }
        groups
    }

    pub fn reveal(&mut self) {
        if self.tree && !self.opened.as_ref().is_some_and(|t| self.current().belongs(t)) {
            self.opened = Some(self.current().tags.first().cloned().unwrap_or_default());
        }
    }

    pub fn new_note(&mut self) {
        let tags: Vec<_> = self
            .opened
            .iter()
            .filter(|t| self.tree && !t.is_empty())
            .cloned()
            .collect();
        self.selected = self
            .notes
            .iter()
            .position(|n| n.title.is_empty() && n.body.is_empty() && n.tags == tags)
            .unwrap_or_else(|| {
                self.notes.push(Note {
                    id: self.notes.last().unwrap().id + 1,
                    tags,
                    ..Note::new()
                });
                self.notes.len() - 1
            });
    }

    pub fn delete_current(&mut self) {
        let removed = self.notes.remove(self.selected);
        if self.notes.is_empty() {
            self.notes.push(Note {
                id: removed.id + 1,
                ..Note::new()
            });
        }
        let order = self.order("");
        self.selected = order
            .iter()
            .copied()
            .find(|&i| !self.tree || self.opened.as_ref().is_none_or(|t| self.notes[i].belongs(t)))
            .unwrap_or(order[0]);
        self.reveal();
    }

    pub fn order(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        let mut indices: Vec<_> = self
            .notes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.matches(&q))
            .map(|(i, _)| i)
            .collect();
        indices.sort_unstable_by_key(|&i| self.sort_key(i));
        indices
    }

    pub fn sort_key(&self, i: usize) -> impl Ord {
        let n = &self.notes[i];
        std::cmp::Reverse((n.pinned, n.modified == 0, n.modified, i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn note_properties_follow_content() {
        let mut n = Note::new();
        assert_eq!((n.character_count(), n.line_count()), (0, 0));
        let created = n.created;
        n.update("标题".into(), "一 二\r\n📝\tA\r\n".into());
        assert_eq!((n.character_count(), n.line_count()), (4, 3));
        assert_eq!(n.created, created);
        assert!(n.modified > 0);
    }

    #[test]
    fn labels_search_pin_and_delete() {
        let mut b = Book::default();
        b.new_note();
        assert_eq!(b.notes.len(), 1);
        b.notes[0].update("".into(), "\r\n  第一行  \r\nOCR-文字".into());
        assert_eq!(b.current().label(), "第一行");
        b.notes[0].pinned = true;
        b.new_note();
        b.notes[1].update("样品".into(), "第二篇".into());
        assert_eq!(b.order("ocr"), [0]);
        assert_eq!(b.order("样"), [1]);
        assert_eq!(b.order(""), [0, 1]);
        b.delete_current();
        assert_eq!(b.current().label(), "第一行");
        b.delete_current();
        assert_eq!(b.current().label(), "无标题笔记");
    }

    #[test]
    fn tag_groups_and_search_are_derived_from_notes() {
        let mut book = Book::default();
        book.notes[0].tags = vec!["OCR".into(), "印刷".into()];
        book.notes[0].update("测试".into(), "一行\r\n第二行📝".into());
        book.new_note();
        book.notes[1].update("OCR".into(), "印刷".into());
        assert_eq!(book.order("＃ocr"), [0]);
        assert_eq!(book.order("#印刷"), [0]);
        assert_eq!(book.order("印刷").len(), 2);
        assert_eq!(book.order("第二行"), [0]);
        assert_eq!(book.groups().len(), 3);
        book.selected = 0;
        book.delete_current();
        assert_eq!(
            book.groups(),
            [Group {
                name: String::new(),
                count: 1
            }]
        );
        let body = "İ📝\r\nOCR测试";
        assert_eq!(&body[find_text(body, "ocr").unwrap()], "OCR");
    }
}
