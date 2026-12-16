//! Ordinary clipboard history only. Pinned items retain their own lifetime.
//! Commit each change while Nock is running; shutdown may terminate it without notice.
use super::*;
use std::{
    fs,
    io::{self, Read, Write},
};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const INDEX: &str = "history.dat";
const HEADER: &str = "Nock-Clips-1\n";
const MAX_INDEX: usize = 64 * 1024 * 1024;

fn directory() -> Option<PathBuf> {
    // Never let a test run with an unconfigured profile read or change real history.
    #[cfg(test)]
    if std::env::var_os("NOCK_TEST_APPDATA")? != std::env::var_os("APPDATA")? {
        return None;
    }
    Some(store::data_dir().join("clipboard-history"))
}

fn crypt(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| io::ErrorKind::InvalidData)?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        // DPAPI defaults to current-user scope. No dialogs, machine scope or plaintext fallback.
        let result = if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        };
        result.map_err(io::Error::other)?;
        if output.pbData.is_null() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(data)
    }
}

fn read(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    let cap = limit + 65536;
    fs::File::open(path)?.take((cap + 1) as u64).read_to_end(&mut data)?;
    if data.is_empty() || data.len() > cap {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let plain = crypt(&data, false)?;
    if plain.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(plain)
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let data = crypt(bytes, true)?;
    let tmp = path.with_extension("tmp");
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn image_name(key: &str) -> Option<String> {
    let id = key.strip_prefix(capture::PREFIX)?.parse::<u128>().ok()?;
    Some(format!("image-{id}.dat"))
}

// Only remove our own obsolete encrypted payloads, never the files a user copied.
fn prune(dir: &Path, live: &HashSet<String>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if live.contains(&name) {
            continue;
        }
        let image = name
            .strip_prefix("image-")
            .and_then(|s| s.strip_suffix(".dat").or_else(|| s.strip_suffix(".tmp")))
            .is_some_and(|s| s.parse::<u128>().is_ok());
        if image || name == "history.tmp" {
            remove(&entry.path())?;
        }
    }
    Ok(())
}

impl App {
    pub(super) fn restore_history(&mut self) {
        let Some(dir) = directory() else { return };
        self.history_error = self.read_history(&dir).is_err();
    }

    fn read_history(&mut self, dir: &Path) -> io::Result<()> {
        if !self.cfg.keep_history {
            return self.write_history(dir, None);
        }
        let bytes = match read(&dir.join(INDEX), MAX_INDEX) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return prune(dir, &HashSet::new()),
            Err(e) => return Err(e),
        };
        let body = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.strip_prefix(HEADER))
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut remaining = capture::LIMIT;
        let mut live = HashSet::new();
        let mut skipped = false;
        let mut seen = HashSet::new();
        for line in body.lines().take(500) {
            let key = store::pin_unescape(line);
            if self.clips.len() >= self.cfg.clip_limit
                || key.trim().is_empty()
                || self.pins.contains(&key)
                || !seen.insert(key.clone())
            {
                skipped = true;
                continue;
            }
            if let Some(name) = image_name(&key) {
                let loaded = read(&dir.join(&name), capture::LIMIT)
                    .ok()
                    .and_then(|png| self.restore_clip_image(&key, &png, remaining));
                let Some(size) = loaded else {
                    skipped = true;
                    continue;
                };
                remaining -= size;
                live.insert(name);
            } else if key.contains('\0') && file_paths(&key).is_none() {
                skipped = true;
                continue;
            }
            self.clips.push(key);
        }
        if skipped {
            self.write_history(dir, None)
        } else {
            prune(dir, &live)
        }
    }

    pub(super) fn persist_history(&mut self, new_png: Option<(&str, &[u8])>) {
        let Some(dir) = directory() else { return };
        self.history_error = self.write_history(&dir, new_png).is_err();
    }

    fn write_history(&self, dir: &Path, new_png: Option<(&str, &[u8])>) -> io::Result<()> {
        let mut live = HashSet::new();
        let index = dir.join(INDEX);
        if !self.cfg.keep_history || self.clips.is_empty() {
            remove(&index)?;
            return prune(dir, &live);
        }
        fs::create_dir_all(dir)?;
        let mut body = String::from(HEADER);
        for key in &self.clips {
            if let Some(name) = image_name(key) {
                let path = dir.join(&name);
                if !path.is_file() {
                    if let Some((_, png)) = new_png.filter(|(k, _)| *k == key) {
                        write(&path, png)?;
                    } else {
                        let png = self.picture_png(key).ok_or(io::ErrorKind::InvalidData)?;
                        write(&path, &png)?;
                    }
                }
                live.insert(name);
            }
            body.push_str(&store::pin_escape(key));
            body.push('\n');
            if body.len() > MAX_INDEX {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        // Publish the new order only after all referenced images exist.
        write(&index, body.as_bytes())?;
        prune(dir, &live)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    #[ignore = "run in separate processes sharing a new isolated NOCK_TEST_APPDATA"]
    fn history_process_restart() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        let dir = directory().unwrap();
        let index = dir.join(INDEX);
        let stage = std::env::var("NOCK_HISTORY_TEST_STAGE").unwrap();
        let text = "仅用于测试的多行文本 📎\r\n下一行\\n";
        let link = "https://example.org/private-test";
        let files = "\0文件:C:\\文件夹\\一.txt\nD:\\资料\\二.png";
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut app = App::new(HWND::default(), 1.).unwrap();
        assert!(!app.history_error, "failed to read archive");
        match stage.as_str() {
            "write" => {
                assert!(app.cfg.keep_history && app.clips.is_empty() && app.pins.is_empty());
                app.remember_clip("固定测试".into());
                app.do_act(Act::ClipPin(0), 0.);
                app.remember_clip(text.into());
                app.remember_clip(link.into());
                app.remember_clip(files.into());
                app.sample_picture();
                assert_eq!(app.clips.len(), 4);
                assert!(!app.history_error);
                let raw = fs::read(&index).unwrap();
                for marker in ["仅用于测试", "example.org", "文件夹"] {
                    assert!(!raw.windows(marker.len()).any(|b| b == marker.as_bytes()));
                }
                let name = image_name(&app.clips[0]).unwrap();
                let png = fs::read(dir.join(name)).unwrap();
                assert!(!png.starts_with(b"\x89PNG"));
                assert!(read(&index, MAX_INDEX).unwrap().starts_with(HEADER.as_bytes()));
            }
            "restore" => {
                assert_eq!(app.pins, ["固定测试"]);
                assert_eq!(app.clips.len(), 4);
                assert_eq!(app.clips[1..], [files, link, text]);
                assert!(app.pictures.items[&app.clips[0]].thumb.is_some());
                assert!(app.picture_png(&app.clips[0]).unwrap().starts_with(b"\x89PNG"));
                app.clip_category = ClipCategory::Link;
                app.clear_clip_view();
                app.clip_category = ClipCategory::File;
                app.do_act(Act::ClipDel(0), 0.);
                app.clip_category = ClipCategory::Image;
                app.do_act(Act::ClipPin(0), 0.);
                assert_eq!(app.clips, [text]);
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            }
            "unpin" => {
                assert_eq!(app.clips, [text]);
                assert_eq!(app.pins.len(), 2);
                app.clip_category = ClipCategory::Image;
                app.do_act(Act::ClipPin(0), 0.);
                assert_eq!(app.clips.len(), 2);
                assert_eq!(app.pins, ["固定测试"]);
            }
            "clear" => {
                assert_eq!(app.clips.len(), 2);
                assert!(app.pictures.items.contains_key(&app.clips[0]));
                app.clear_clip_view();
                assert!(app.clips.is_empty());
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
            }
            "disable" => {
                assert!(app.clips.is_empty());
                assert_eq!(app.pins, ["固定测试"]);
                app.sample_picture();
                app.remember_clip("本次会话".into());
                assert!(index.exists());
                app.cfg.keep_history = false;
                app.set_clip_limit(37);
                assert_eq!(app.clips.len(), 2);
                app.remember_clip("不落盘".into());
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
            }
            "private" => {
                assert!(!app.cfg.keep_history);
                assert_eq!(app.cfg.clip_limit, 37);
                assert_eq!(app.pins, ["固定测试"]);
                assert!(app.clips.is_empty() && app.pictures.items.is_empty());
            }
            _ => panic!("unknown stage"),
        }
        assert!(!app.history_error, "failed to write archive");
    }
}
