//! Resource-only 16-bit NE libraries aren't always recognized by the Shell.
//! Read the small NE resource table, then only the requested group and bitmap.
use super::Icon;
use std::{collections::HashMap, fs::File, os::windows::fs::FileExt};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconFromResourceEx, LR_DEFAULTCOLOR};

#[derive(Clone, Copy)]
struct Resource {
    offset: u64,
    len: usize,
}
impl Resource {
    fn read(self, file: &File) -> Option<Vec<u8>> {
        if self.len == 0 || self.len > 16 * 1024 * 1024 {
            return None;
        }
        let mut data = vec![0; self.len];
        (file.seek_read(&mut data, self.offset).ok()? == self.len).then_some(data)
    }
}
fn word(bytes: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(i..i + 2)?.try_into().ok()?))
}
pub(super) struct Library {
    file: File,
    groups: Vec<Resource>,
    images: HashMap<u16, Resource>,
}
impl Library {
    pub fn count(&self) -> u32 {
        self.groups.len() as u32
    }
    pub fn open(path: &str) -> Option<Self> {
        let file = File::open(path).ok()?;
        let mut head = [0; 64];
        if file.seek_read(&mut head, 0).ok()? != 64 || &head[..2] != b"MZ" {
            return None;
        }
        let ne = u32::from_le_bytes(head[60..].try_into().ok()?) as u64;
        if file.seek_read(&mut head, ne).ok()? != 64 || &head[..2] != b"NE" {
            return None;
        }
        let start = word(&head, 0x24)?;
        let end = word(&head, 0x26)?;
        let table =
            Resource { offset: ne + u64::from(start), len: end.checked_sub(start)? as usize }.read(&file)?;
        let shift = word(&table, 0)?;
        if shift > 16 {
            return None;
        }
        let size = file.metadata().ok()?.len();
        let mut groups = vec![];
        let mut images = HashMap::new();
        let mut pos = 2;
        loop {
            let ty = word(&table, pos)?;
            if ty == 0 {
                break;
            }
            let count = word(&table, pos + 2)?;
            pos += 8;
            for _ in 0..count {
                let record = table.get(pos..pos + 12)?;
                pos += 12;
                if !matches!(ty, 0x8003 | 0x800e) {
                    continue;
                }
                let offset = (word(record, 0)? as u64) << shift;
                let len = (word(record, 2)? as usize) << shift;
                if offset + len as u64 > size {
                    return None;
                }
                let resource = Resource { offset, len };
                if ty == 0x800e {
                    groups.push(resource);
                } else {
                    images.insert(word(record, 6)? & 0x7fff, resource);
                }
            }
        }
        (!groups.is_empty() && !images.is_empty()).then_some(Self { file, groups, images })
    }
    pub fn extract(&self, index: u32) -> Option<Icon> {
        let group = self.groups.get(index as usize)?.read(&self.file)?;
        if word(&group, 0)? != 0 || word(&group, 2)? != 1 {
            return None;
        }
        let entries = group.get(6..6 + word(&group, 4)? as usize * 14)?;
        let mut best = None;
        for entry in entries.chunks_exact(14) {
            let Some(image) = self.images.get(&word(entry, 12)?) else { continue };
            let width = if entry[0] == 0 { 256 } else { entry[0] as u16 };
            let score = (width.min(64), word(entry, 6)?, std::cmp::Reverse(width));
            if best.is_none_or(|(old, _)| score > old) {
                best = Some((score, image));
            }
        }
        let image = best?.1.read(&self.file)?;
        unsafe { CreateIconFromResourceEx(&image, true, 0x30000, 48, 48, LR_DEFAULTCOLOR).ok().map(Icon) }
    }
}
