//! Replace complete data files without truncating the last saved version.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);

pub(super) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_with(path, |file| file.write_all(bytes))
}

fn replace_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let id = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
    // Same directory keeps the final rename on the same filesystem. create_new
    // refuses to follow or overwrite a leftover temporary file.
    let pending = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)?;
    let result = write(&mut file).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&pending, path));
    if result.is_err() {
        let _ = fs::remove_file(&pending);
    }
    result
}

pub(super) fn save(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Err(error) = replace(path, bytes.as_ref()) {
        let message = format!(
            "{:?} 保存失败 {}: {error}\n",
            std::time::SystemTime::now(),
            path.display()
        );
        eprint!("{message}");
        if let Some(parent) = path.parent() {
            let _ = OpenOptions::new()
                .create(true)
                .append(true)
                .open(parent.join("persistence.log"))
                .and_then(|mut file| file.write_all(message.as_bytes()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_write_keeps_the_previous_file_and_cleans_temporary_data() {
        let dir = std::env::temp_dir().join(format!("nock-save-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("todos.txt");
        replace(&path, b"original tasks").unwrap();
        let result = replace_with(&path, |file| {
            file.write_all(b"incomplete")?;
            Err(io::Error::other("simulated disk failure"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"original tasks");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        replace(&path, "0|新的待办\n".as_bytes()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "0|新的待办\n");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replace_is_logged_without_removing_the_destination() {
        let dir = std::env::temp_dir().join(format!("nock-save-log-{}", std::process::id()));
        let path = dir.join("config.ini");
        fs::create_dir_all(&path).unwrap();
        save(&path, "cannot replace a directory");
        assert!(path.is_dir());
        let log = fs::read_to_string(dir.join("persistence.log")).unwrap();
        assert!(log.contains("config.ini") && log.contains("保存失败"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_file(dir.join("persistence.log")).unwrap();
        fs::remove_dir(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
