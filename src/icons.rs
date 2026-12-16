//! Custom launcher icons. ICL selection uses a zero-based group index, never
//! a resource ID. Library files are only read as icon resources.
use crate::{
    extras,
    gfx::{Bitmap, Gfx},
};
use std::io::Read;
use std::path::{Component, Path};
use windows::{
    core::HSTRING,
    Win32::UI::{
        Shell::ExtractIconExW,
        WindowsAndMessaging::{DestroyIcon, HICON},
    },
};

pub struct Location {
    pub raw: String,
    pub path: String,
    pub index: u32,
}

impl Location {
    pub fn parse(value: &str) -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        Self::parse_at(value, exe.parent()?)
    }

    // The working directory may belong to the launcher or the startup shortcut.
    fn parse_at(value: &str, base: &Path) -> Option<Self> {
        let value = value.trim();
        if value.is_empty() || value.contains(['\0', '\n', '\r']) {
            return None;
        }
        let (raw, index) = match value.rsplit_once(',') {
            Some((p, n))
                if extras::extension(p.trim().trim_matches('"')) == "icl" && !n.contains(['\\', '/', '.']) =>
            {
                let n = n.trim().parse::<u32>().ok()?;
                if n > i32::MAX as u32 {
                    return None;
                }
                (p.trim(), n)
            }
            _ => (value, 0),
        };
        let input = Path::new(raw.trim_matches('"'));
        if input.as_os_str().is_empty() {
            return None;
        }
        let (raw, path) = if input.is_absolute() {
            // Save files in the portable tree relative to the executable. Compare
            // whole components so e.g. Nock-Data never matches the Nock directory.
            let mut rest = input.components();
            let inside = base
                .components()
                .all(|part| rest.next().is_some_and(|v| v.as_os_str().eq_ignore_ascii_case(part.as_os_str())));
            let tail = rest.as_path();
            let stored =
                if inside && !tail.as_os_str().is_empty() && !tail.components().any(|c| c == Component::ParentDir)
                {
                    tail
                } else {
                    input
                };
            (stored, input.to_owned())
        } else {
            // A drive-relative or root-only path depends on the process's current drive.
            if input.has_root() || matches!(input.components().next(), Some(Component::Prefix(_))) {
                return None;
            }
            (input, base.join(input))
        };
        Some(Self { raw: raw.to_str()?.to_owned(), path: path.to_str()?.to_owned(), index })
    }
    pub fn stored(&self) -> String {
        if self.library() {
            format!("{},{}", self.raw, self.index)
        } else {
            self.raw.clone()
        }
    }
    pub fn library(&self) -> bool {
        extras::extension(&self.path) == "icl"
    }
    pub fn library_bitmap(&self, gfx: &Gfx) -> Option<Bitmap> {
        Library::open(&self.path).ok()?.extract(self.index)?.bitmap(gfx)
    }
    pub fn validate(value: &str) -> Result<(), &'static str> {
        if value.is_empty() {
            return Ok(());
        }
        let loc = Self::parse(value).ok_or("请检查图标路径和编号，例如 Icons\\CustomIcon.icl,25")?;
        if !Path::new(&loc.path).is_file() {
            return Err("找不到图标文件，请检查路径或用文件夹按钮重新选择");
        }
        match extras::extension(&loc.path).as_str() {
            "ico" | "exe" | "png" => Ok(()),
            "icl" => Library::open(&loc.path)?
                .extract(loc.index)
                .map(|_| ())
                .ok_or("该图标编号不存在或无法读取，请重新选择"),
            _ => Err("请选择 ICO、PNG、EXE 或 ICL 文件"),
        }
    }
}

/// Decode a pinned app's custom icon (ICL / ICO / EXE / PNG) into a bitmap.
pub fn custom_bitmap(gfx: &Gfx, spec: &str) -> Option<Bitmap> {
    let loc = Location::parse(spec)?;
    if loc.library() {
        return loc.library_bitmap(gfx);
    }
    if extras::extension(&loc.path) == "exe" {
        let icon = crate::sys::file_icon(Path::new(&loc.path))?;
        let bmp = gfx.bitmap_from_hicon(icon).ok();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon);
        }
        return bmp;
    }
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(&loc.path).ok()?.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > LIMIT as usize {
        return None;
    }
    gfx.thumbnail(&bytes, 64).ok()
}

pub struct Icon(HICON);
impl Drop for Icon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}
impl Icon {
    pub fn bitmap(&self, g: &Gfx) -> Option<Bitmap> {
        g.bitmap_from_hicon(self.0).ok()
    }
}

pub struct Library {
    source: Source,
    pub count: u32,
}
impl Library {
    pub fn open(path: &str) -> Result<Self, &'static str> {
        if let Some(lib) = legacy::Library::open(path) {
            return Ok(Self { count: lib.count(), source: Source::Legacy(lib) });
        }
        let path = HSTRING::from(path);
        let count = unsafe { ExtractIconExW(&path, -1, None, None, 0) };
        if count == 0 || count > 65535 {
            return Err("无法读取此 ICL 图标库，请检查文件和路径");
        }
        Ok(Self { source: Source::Native(path), count })
    }
    pub fn extract(&self, index: u32) -> Option<Icon> {
        if index >= self.count {
            return None;
        }
        let path = match &self.source {
            Source::Native(p) => p,
            Source::Legacy(legacy) => return legacy.extract(index),
        };
        let mut icon = HICON::default();
        unsafe {
            ExtractIconExW(path, index as i32, Some(&mut icon), None, 1);
        }
        (!icon.is_invalid()).then(|| Icon(icon))
    }
}

enum Source {
    Native(HSTRING),
    Legacy(legacy::Library),
}
mod legacy;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn icon_path_and_index() {
        for path in [r#"C:\path,with space\sample.ICL,25"#, r#""C:\path,with space\sample.ICL", 25"#] {
            let loc = Location::parse(path).unwrap();
            assert_eq!(loc.index, 25);
            assert_eq!(loc.path, r"C:\path,with space\sample.ICL");
        }
        assert_eq!(Location::parse("file.icl").unwrap().index, 0);
        assert_eq!(Location::parse("a.icl,2.png").unwrap().raw, "a.icl,2.png");
        for path in ["file.icl,-1", "file.icl,abc", "file.icl,9999999999999"] {
            assert!(Location::parse(path).is_none());
        }
    }

    #[test]
    fn icons_follow_the_executable() {
        let base = Path::new(r"C:\Apps\Nock");
        let moved = Path::new(r"D:\便携软件\Nock");
        for name in [r"Icons\CustomIcon.icl,25", r"头像.png", r"Icons\我的图标.ico", r"Icons\tool.exe"] {
            let absolute = format!(r"c:\apps\NOCK\{name}");
            let stored = Location::parse_at(&absolute, base).unwrap().stored();
            assert_eq!(stored, name);
            let next = Location::parse_at(&stored, moved).unwrap();
            assert_eq!(Path::new(&next.path), moved.join(name.split(',').next().unwrap()));
            assert_eq!(next.stored(), name);
        }
        for name in [r"CustomIcon.icl,25", r".\Icons\CustomIcon.icl,25", r"..\共用\图标.icl,25"] {
            let loc = Location::parse_at(name, base).unwrap();
            assert_eq!(Path::new(&loc.path), base.join(name.split(',').next().unwrap()));
            assert_eq!(loc.index, 25);
        }
        for name in [r"C:\Apps\Nock-Data\example.ico", r"D:\Icons\other.icl,12", r"\\share\icons\a.png"] {
            assert_eq!(Location::parse_at(name, base).unwrap().stored(), name);
        }
        assert!(Location::parse_at(r"C:icon.ico", base).is_none());
        assert!(Location::parse_at(r"\icon.ico", base).is_none());
    }

    // A resource-only NE icon library containing one icon from the project.
    fn legacy_fixture() -> Vec<u8> {
        let ico = include_bytes!("../assets/notch.ico");
        let entry = &ico[38..54];
        let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        let mut bytes = vec![0; 288 + len];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x18] = 64;
        bytes[0x3c] = 64;
        bytes[64..66].copy_from_slice(b"NE");
        bytes[64 + 0x24] = 64;
        bytes[64 + 0x25] = 0;
        bytes[64 + 0x26] = 108;
        bytes[64 + 0x36] = 2;
        for (i, w) in [
            0u16, 0x8003, 1, 0, 0, 288, len as u16, 0x30, 0x8001, 0, 0, 0x800e, 1, 0, 0, 256, 20, 0x30, 0x8001, 0,
            0, 0,
        ]
        .iter()
        .enumerate()
        {
            bytes[128 + i * 2..130 + i * 2].copy_from_slice(&w.to_le_bytes());
        }
        bytes[256..262].copy_from_slice(&[0, 0, 1, 0, 1, 0]);
        bytes[262..274].copy_from_slice(&entry[..12]);
        bytes[274] = 1;
        bytes[288..].copy_from_slice(&ico[start..start + len]);
        bytes
    }
    #[test]
    #[ignore = "Uses isolated NOCK_TEST_APPDATA"]
    fn icl_legacy_resource() {
        let file = std::path::PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap()).join("legacy.icl");
        std::fs::write(&file, legacy_fixture()).unwrap();
        let lib = Library::open(file.to_str().unwrap()).unwrap();
        assert_eq!(lib.count, 1);
        assert!(lib.extract(0).is_some());
        assert!(lib.extract(1).is_none());
        drop(lib);
        let mut broken = legacy_fixture();
        broken.truncate(290);
        std::fs::write(&file, &broken).unwrap();
        assert!(legacy::Library::open(file.to_str().unwrap()).is_none());
    }
}
