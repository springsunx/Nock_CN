//! Switching the notes directory keeps the previous database intact.
use super::*;
use std::{fs, io, path::Path};

pub(crate) fn directory(custom: &str) -> PathBuf {
    if custom.is_empty() {
        std::env::current_exe()
            .map(|exe| exe.with_file_name("Notes"))
            .unwrap_or_default()
    } else {
        PathBuf::from(custom)
    }
}

pub(super) fn load(custom: &str) -> io::Result<Database> {
    let dir = directory(custom);
    if !dir.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if custom.is_empty() {
        fs::create_dir_all(&dir)?;
    }
    let path = dir.join("notes.db");
    if !custom.is_empty() || path.try_exists()? {
        Database::open(&path)
    } else {
        Database::create(&path, Book::default())
    }
}

pub(crate) fn change_directory(
    cfg: &mut store::Config,
    dir: &Path,
    use_existing: bool,
) -> Result<&'static str, &'static str> {
    if dir == directory("") && dir.is_absolute() {
        fs::create_dir_all(dir).map_err(|_| "无法创建程序目录下的 Notes 文件夹")?;
    }
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("所选文件夹不可用");
    }
    let target = dir.canonicalize().map_err(|_| "无法访问所选文件夹")?;
    if directory(&cfg.notes_dir).canonicalize().ok().as_ref() == Some(&target) {
        return Ok("已在使用该文件夹");
    }
    let custom = if directory("").canonicalize().ok().as_ref() == Some(&target) {
        String::new()
    } else {
        dir.to_str().ok_or("所选路径无法保存")?.to_owned()
    };
    if !flush() {
        return Err("当前笔记保存失败，未切换目录");
    }
    let path = dir.join("notes.db");
    let db = if use_existing {
        Database::open(&path).map_err(|_| "无法读写所选 notes.db，未切换目录")?
    } else {
        let current = directory(&cfg.notes_dir).join("notes.db");
        if let Some(db) = with_window(|w| w.database.clone()) {
            db.copy_to(&path)
        } else if current.try_exists().map_err(|_| "无法检查原目录")? {
            Database::open(&current).and_then(|db| db.copy_to(&path))
        } else if !cfg.notes_dir.is_empty() {
            return Err("找不到原目录的 notes.db，未切换目录");
        } else {
            Database::create(&path, Book::default())
        }
        .map_err(|_| "无法复制笔记，请检查原库、文件夹权限或文件冲突")?
    };
    let old = std::mem::replace(&mut cfg.notes_dir, custom);
    if store::try_save_config(cfg).is_err() {
        cfg.notes_dir = old;
        return Err("无法写入 config.ini，仍使用原目录");
    }
    with_window(|w| {
        w.database = db;
        if use_existing {
            w.history = Default::default();
            w.book = w.database.snapshot();
            local::restore(&mut w.book);
            w.refresh_groups();
            set_text(w.search, "");
            w.update_query();
            w.load_selected();
            w.reveal_selected(true);
        }
    });
    Ok(if use_existing {
        "已切换到所选目录的笔记"
    } else {
        "已使用新目录，原文件已保留"
    })
}
