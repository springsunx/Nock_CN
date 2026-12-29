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
    // Chinese text, numbers and punctuation need no case conversion.
    if !lower.chars().any(char::is_lowercase) {
        let start = s.find(lower)?;
        return Some(start..start + lower.len());
    }
    let start = s.to_lowercase().find(lower)?;
    if s.is_ascii() {
        return Some(start..start + lower.len());
    }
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

    pub fn rename(&mut self, title: String) {
        if self.title != title {
            self.title = title;
            self.modified = timestamp();
        }
    }

    pub fn update(&mut self, title: String, body: String) {
        if self.body.as_ref() != body {
            self.title = title;
            self.body = body.into();
            self.modified = timestamp();
        } else {
            self.rename(title);
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub(super) struct Book {
    pub notes: Vec<Note>,
    // Sorted by tag name. Autosave snapshots share this list until a color changes.
    pub colors: Arc<Vec<(String, u8)>>,
    pub wrap: bool,
    pub zoom: i32,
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
            colors: Default::default(),
            selected: 0,
            tree: false,
            wrap: true,
            zoom: 100,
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

    fn color_index(&self, name: &str) -> Result<usize, usize> {
        self.colors.binary_search_by(|(key, _)| key.as_str().cmp(name))
    }

    pub fn color(&self, name: &str) -> Option<u8> {
        self.color_index(name).ok().map(|i| self.colors[i].1)
    }

    pub fn tag_color(&self, name: &str) -> crate::gfx::Color {
        self.color(name)
            .and_then(|i| crate::gfx::NAME_COLORS.get(i as usize))
            .copied()
            .unwrap_or_else(|| crate::gfx::name_color(name))
    }

    pub fn edit_tag(&mut self, old: &str, name: &str, color: Option<u8>) {
        if old != name {
            for note in &mut self.notes {
                if let Some(pos) = note.tags.iter().position(|t| t == old) {
                    if note.belongs(name) {
                        note.tags.remove(pos);
                    } else {
                        note.tags[pos] = name.to_owned();
                    }
                }
            }
            if self.opened.as_deref() == Some(old) {
                self.opened = Some(name.to_owned());
            }
        }
        if old != name || color.is_none() {
            if let Ok(i) = self.color_index(old) {
                Arc::make_mut(&mut self.colors).remove(i);
            }
        }
        if let Some(color) = color {
            match self.color_index(name) {
                Ok(i) => Arc::make_mut(&mut self.colors)[i].1 = color,
                Err(i) => Arc::make_mut(&mut self.colors).insert(i, (name.to_owned(), color)),
            }
        }
    }

    pub fn refresh_groups(&mut self) -> Vec<Group> {
        let mut tags = Vec::new();
        let mut untagged = 0;
        for n in &self.notes {
            untagged += usize::from(n.tags.is_empty());
            tags.extend(n.tags.iter().map(String::as_str));
        }
        tags.sort_unstable();
        let used = |(name, _): &(String, u8)| tags.binary_search(&name.as_str()).is_ok();
        if !self.colors.iter().all(used) {
            Arc::make_mut(&mut self.colors).retain(used);
        }
        let mut groups = Vec::new();
        for group in tags.chunk_by(|a, b| a == b) {
            groups.push(Group {
                name: group[0].to_owned(),
                count: group.len(),
            });
        }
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
        self.selected = (0..self.notes.len())
            .min_by_key(|&i| {
                let outside = self.tree && self.opened.as_ref().is_some_and(|t| !self.notes[i].belongs(t));
                (outside, self.sort_key(i))
            })
            .unwrap();
        self.reveal();
    }

    #[cfg(test)]
    pub fn order(&self, query: &str) -> Vec<usize> {
        self.filtered(&query.trim().to_lowercase(), None, &mut Vec::new())
    }

    // Cache byte offsets by note index. Sorting, scrolling and pinning change
    // row positions, but never the note's index or the matched text.
    pub fn filtered(
        &self,
        query: &str,
        group: Option<&str>,
        matches: &mut Vec<Option<std::ops::Range<usize>>>,
    ) -> Vec<usize> {
        matches.clear();
        let mut indices = Vec::new();
        let key = clean_tag(query);
        let tag_only = query.starts_with(['#', '＃']);
        for (i, n) in self.notes.iter().enumerate() {
            if !query.is_empty() {
                let tag = n
                    .tags
                    .iter()
                    .any(|t| key.is_empty() || find_text(t, key).is_some());
                let body = if tag || tag_only {
                    None
                } else {
                    find_text(&n.body, key)
                };
                let hit = tag || body.is_some() || (!tag_only && find_text(&n.title, key).is_some());
                matches.push(body);
                if !hit {
                    continue;
                }
            } else if group.is_some_and(|t| !n.belongs(t)) {
                continue;
            }
            indices.push(i);
        }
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
        let original = n.body.clone();
        n.rename("新标题".into());
        assert!(Arc::ptr_eq(&original, &n.body));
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
    fn cached_hits_follow_note_indices_and_tag_filters() {
        let mut b = Book::default();
        b.notes[0].update("".into(), "📝 İ OCR 测试".into());
        b.new_note();
        b.notes[1].update("".into(), "OCR 测试".into());
        b.notes[1].tags.push("OCR".into());
        b.notes[1].pinned = true;
        let mut hits = Vec::new();
        assert_eq!(b.filtered("ocr", None, &mut hits), [1, 0]);
        assert_eq!(&b.notes[0].body[hits[0].clone().unwrap()], "OCR");
        assert!(hits[1].is_none());
        assert_eq!(b.filtered("测试", None, &mut hits), [1, 0]);
        assert_eq!(&b.notes[1].body[hits[1].clone().unwrap()], "测试");
        assert_eq!(b.filtered("#ocr", None, &mut hits), [1]);
        assert!(hits.iter().all(Option::is_none));
        assert_eq!(b.filtered("", Some(""), &mut hits), [0]);
        assert!(hits.is_empty());
    }

    #[test]
    fn changing_a_color_preserves_the_writer_snapshot() {
        let mut b = Book::default();
        b.notes[0].tags = vec!["设计".into(), "A".into()];
        b.edit_tag("设计", "设计", Some(1));
        b.edit_tag("A", "A", Some(2));
        let prior = b.clone();
        b.refresh_groups();
        assert!(Arc::ptr_eq(&b.colors, &prior.colors));
        b.edit_tag("设计", "A", Some(3));
        assert_eq!(b.color("A"), Some(3));
        assert_eq!(b.color("设计"), None);
        assert_eq!(prior.color("设计"), Some(1));
        assert_eq!(prior.color("A"), Some(2));
    }

    #[test]
    fn merge_shared_tags_preserves_order_and_selection() {
        let mut b = Book::default();
        b.notes[0].tags = vec!["旧".into(), "其他".into(), "目标".into()];
        b.new_note();
        b.notes[1].tags = vec!["旧".into(), "其他".into()];
        b.opened = Some("旧".into());
        b.edit_tag("旧", "旧", Some(2));
        b.edit_tag("目标", "目标", Some(4));
        b.edit_tag("旧", "目标", Some(4));
        assert_eq!(b.notes[0].tags, ["其他", "目标"]);
        assert_eq!(b.notes[1].tags, ["目标", "其他"]);
        assert_eq!(b.opened.as_deref(), Some("目标"));
        assert_eq!(b.selected, 1);
        assert_eq!(b.color("目标"), Some(4));
        assert!(b.color("旧").is_none());
    }

    #[test]
    fn tag_groups_and_search_are_derived_from_notes() {
        let mut book = Book::default();
        book.notes[0].tags = vec!["OCR".into(), "印刷".into()];
        book.edit_tag("OCR", "OCR", Some(1));
        book.notes[0].update("测试".into(), "一行\r\n第二行📝".into());
        book.new_note();
        book.notes[1].update("OCR".into(), "印刷".into());
        assert_eq!(book.order("＃ocr"), [0]);
        assert_eq!(book.order("#印刷"), [0]);
        assert_eq!(book.order("印刷").len(), 2);
        assert_eq!(book.order("第二行"), [0]);
        assert_eq!(book.refresh_groups().len(), 3);
        assert_eq!(book.color("OCR"), Some(1));
        book.selected = 0;
        book.delete_current();
        assert_eq!(
            book.refresh_groups(),
            [Group {
                name: String::new(),
                count: 1
            }]
        );
        assert!(book.colors.is_empty());
        let body = "İ📝\r\nOCR测试";
        assert_eq!(&body[find_text(body, "ocr").unwrap()], "OCR");
    }
}
