//! Incremental, transactional storage. Each connection stays on its calling
//! thread. Only the last committed snapshot is shared with the background writer.
use super::{
    book::{Book, Note},
    sqlite::{
        Connection,
        Value::{Num, Text},
    },
};
use std::{
    fs,
    io::{self, Result},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use windows::{core::HSTRING, Win32::Storage::FileSystem::MoveFileW};

#[derive(Clone)]
pub(super) struct Database {
    pub path: PathBuf,
    saved: Arc<Mutex<(Book, i64)>>,
}
const SCHEMA: &[&std::ffi::CStr] = &[
    c"CREATE TABLE notes(id INTEGER PRIMARY KEY,title TEXT NOT NULL,body TEXT NOT NULL,created INTEGER NOT NULL,modified INTEGER NOT NULL)",
    c"CREATE TABLE flags(id INTEGER PRIMARY KEY,pinned INTEGER NOT NULL)",
    c"CREATE TABLE tags(id INTEGER NOT NULL,pos INTEGER NOT NULL,name TEXT NOT NULL,PRIMARY KEY(id,pos)) WITHOUT ROWID",
    c"CREATE TABLE previous AS SELECT * FROM notes JOIN flags USING(id) WHERE 0",
    c"CREATE TABLE previous_tags AS SELECT * FROM tags WHERE 0",
    c"CREATE TABLE nock_version(schema_version INTEGER,revision INTEGER)",
    c"INSERT INTO nock_version VALUES(2,random())",
];
const VERSION: &std::ffi::CStr = c"SELECT revision FROM nock_version WHERE schema_version IN (1,2)";

// Upgrade only inside the first real edit. Merely viewing an older library
// must not modify it or cause the sync client to upload it again.
fn upgrade(db: &Connection) -> Result<()> {
    if db.number(c"SELECT schema_version FROM nock_version")? == 1 {
        for sql in [
            c"CREATE TABLE flags_new(id INTEGER PRIMARY KEY,pinned INTEGER NOT NULL)",
            c"INSERT INTO flags_new SELECT id,pinned FROM flags",
            c"DROP TABLE flags",
            c"ALTER TABLE flags_new RENAME TO flags",
            c"CREATE TABLE previous_new AS SELECT id,title,body,created,modified,pinned FROM previous",
            c"DROP TABLE previous",
            c"ALTER TABLE previous_new RENAME TO previous",
            c"DROP TABLE layout",
            c"UPDATE nock_version SET schema_version=2",
        ] {
            db.execute(sql, &[])?;
        }
    }
    Ok(())
}

fn update(db: &Connection, old: Option<&Note>, new: &Note) -> Result<()> {
    let id = new.id;
    if old.is_none_or(|n| {
        n.title != new.title
            || !Arc::ptr_eq(&n.body, &new.body)
            || n.modified != new.modified
            || n.created != new.created
    }) {
        db.execute(
            c"INSERT OR REPLACE INTO notes VALUES(?,?,?,?,?)",
            &[
                Num(id),
                Text(&new.title),
                Text(&new.body),
                Num(new.created as i64),
                Num(new.modified as i64),
            ],
        )?;
    }
    if old.is_none_or(|n| n.pinned != new.pinned) {
        db.execute(
            c"INSERT OR REPLACE INTO flags VALUES(?,?)",
            &[Num(id), Num(new.pinned as i64)],
        )?;
    }
    if old.is_none_or(|n| n.tags != new.tags) {
        if old.is_some() {
            db.execute(c"DELETE FROM tags WHERE id=?", &[Num(id)])?;
        }
        for (i, t) in new.tags.iter().enumerate() {
            db.execute(
                c"INSERT INTO tags VALUES(?,?,?)",
                &[Num(id), Num(i as i64), Text(t)],
            )?;
        }
    }
    Ok(())
}

// The optional table keeps v2 libraries readable without a schema rewrite.
fn save_colors(db: &Connection, old: Option<&Book>, book: &Book) -> Result<()> {
    if old.map_or(book.colors.is_empty(), |b| b.colors == book.colors) {
        return Ok(());
    }
    db.execute(
        c"CREATE TABLE IF NOT EXISTS tag_colors(name TEXT PRIMARY KEY,color INTEGER NOT NULL) WITHOUT ROWID",
        &[],
    )?;
    if let Some(prior) = old {
        for (name, _) in prior.colors.iter().filter(|(n, _)| book.color(n).is_none()) {
            db.execute(c"DELETE FROM tag_colors WHERE name=?", &[Text(name)])?;
        }
    }
    for (name, color) in book.colors.iter() {
        if old.and_then(|b| b.color(name)) != Some(*color) {
            db.execute(
                c"INSERT OR REPLACE INTO tag_colors VALUES(?,?)",
                &[Text(name), Num((*color).into())],
            )?;
        }
    }
    Ok(())
}

fn read(db: &Connection) -> Result<(Book, i64)> {
    let version = db.number(VERSION)?;
    let mut notes = Vec::new();
    let sql =
        c"SELECT n.id,title,body,created,modified,pinned FROM notes n JOIN flags USING(id) ORDER BY n.id";
    db.rows(sql, &[], |r| {
        let id = r.int(0);
        if !(1..i64::MAX).contains(&id) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        notes.push(Note {
            id,
            title: r.text(1)?,
            body: r.text(2)?.into(),
            created: r.int(3) as u64,
            modified: r.int(4) as u64,
            pinned: r.int(5) != 0,
            caret: 0,
            tags: Vec::new(),
        });
        Ok(())
    })?;
    if notes.len() as i64 != db.number(c"SELECT count(*) FROM notes")? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    db.rows(c"SELECT id,name FROM tags ORDER BY id,pos", &[], |r| {
        let i = notes
            .binary_search_by_key(&r.int(0), |n| n.id)
            .map_err(|_| io::ErrorKind::InvalidData)?;
        notes[i].tags.push(r.text(1)?);
        Ok(())
    })?;
    if notes.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut colors = Vec::new();
    if db.number(c"SELECT count(*) FROM sqlite_master WHERE type='table' AND name='tag_colors'")? != 0 {
        db.rows(
            c"SELECT name,color FROM tag_colors ORDER BY name COLLATE BINARY",
            &[],
            |r| {
                if let Ok(color) = u8::try_from(r.int(1)) {
                    colors.push((r.text(0)?, color));
                }
                Ok(())
            },
        )?;
    }
    Ok((
        Book {
            notes,
            colors: Arc::new(colors),
            selected: 0,
            tree: false,
            wrap: true,
            zoom: 100,
            opened: None,
            list_width: None,
            bounds: None,
        },
        version,
    ))
}

fn same_notes(a: &Book, b: &Book) -> bool {
    a.colors == b.colors
        && a.notes.len() == b.notes.len()
        && a.notes.iter().zip(&b.notes).all(|(a, b)| {
            a.id == b.id
                && a.created == b.created
                && a.modified == b.modified
                && a.pinned == b.pinned
                && a.tags == b.tags
                && a.title == b.title
                && (Arc::ptr_eq(&a.body, &b.body) || a.body == b.body)
        })
}

// Syncthing can replace the file while Nock is running. Verify any new
// revision inside the same transaction as the write.
fn check_revision(db: &Connection, saved: &(Book, i64)) -> Result<Option<(Book, i64)>> {
    if db.number(VERSION)? == saved.1 {
        return Ok(None);
    }
    let (disk, revision) = read(db)?;
    if !same_notes(&disk, &saved.0) {
        return Err(io::Error::other("其他设备或进程已修改笔记，未覆盖磁盘上的内容。"));
    }
    Ok(Some((disk, revision)))
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute(c"BEGIN", &[])?;
        let state = read(&db)?;
        db.execute(c"COMMIT", &[])?;
        Ok(Self {
            path: path.into(),
            saved: Arc::new(Mutex::new(state)),
        })
    }

    pub fn create(path: &Path, book: Book) -> Result<Self> {
        Self::publish(path, |db| {
            db.execute(c"BEGIN IMMEDIATE", &[])?;
            for sql in SCHEMA {
                db.execute(sql, &[])?;
            }
            for note in &book.notes {
                update(db, None, note)?;
            }
            save_colors(db, None, &book)?;
            db.execute(c"COMMIT", &[])?;
            Ok((book, db.number(VERSION)?))
        })
    }

    fn publish(path: &Path, prepare: impl FnOnce(&Connection) -> Result<(Book, i64)>) -> Result<Self> {
        // Publish only a closed, complete database, never overwrite a library
        // created meanwhile by a second instance.
        let temp = path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::File::create_new(&temp)?;
        let result = (|| {
            let db = Connection::open(&temp)?;
            let state = prepare(&db)?;
            drop(db);
            unsafe {
                MoveFileW(&HSTRING::from(temp.as_os_str()), &HSTRING::from(path.as_os_str()))
                    .map_err(io::Error::other)?;
            }
            Ok(Self {
                path: path.into(),
                saved: Arc::new(Mutex::new(state)),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    pub fn snapshot(&self) -> Book {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    pub fn copy_to(&self, path: &Path) -> Result<Self> {
        let source = Connection::open(&self.path)?;
        // Keep the revision check and SQLite backup on the same snapshot,
        // including committed pages that are still in the WAL.
        source.execute(c"BEGIN", &[])?;
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let synced = check_revision(&source, &saved)?;
        Self::publish(path, |dest| {
            source.backup_to(dest)?;
            Ok(synced.unwrap_or_else(|| saved.clone()))
        })
    }

    pub fn save(&self, book: Book) -> Result<()> {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let old = &saved.0;
        if same_notes(old, &book) {
            return Ok(());
        }
        let db = Connection::open(&self.path)?;
        // On errors the connection closes with an uncommitted transaction,
        // rolling back all changes, including any backup rows.
        db.execute(c"BEGIN IMMEDIATE", &[])?;
        check_revision(&db, &saved)?;
        upgrade(&db)?;
        save_colors(&db, Some(old), &book)?;
        // Both sequences are ordered by stable id. Deleting one note never
        // renumbers the rest. Unchanged bodies share their Arc allocation.
        let mut prior = old.notes.iter().peekable();
        let mut fresh = book.notes.iter().peekable();
        let mut backed_up = false;
        while prior.peek().is_some() || fresh.peek().is_some() {
            let a = prior.peek().map(|n| n.id).unwrap_or(i64::MAX);
            let b = fresh.peek().map(|n| n.id).unwrap_or(i64::MAX);
            let before = if a <= b { prior.next() } else { None };
            let after = if b <= a { fresh.next() } else { None };
            if let Some(n) = before {
                if after
                    .is_none_or(|m| !Arc::ptr_eq(&n.body, &m.body) || n.title != m.title || n.tags != m.tags)
                {
                    if !backed_up {
                        db.execute(c"DELETE FROM previous", &[])?;
                        db.execute(c"DELETE FROM previous_tags", &[])?;
                        backed_up = true;
                    }
                    db.execute(
                        c"INSERT INTO previous SELECT * FROM notes JOIN flags USING(id) WHERE id=?",
                        &[Num(a)],
                    )?;
                    db.execute(
                        c"INSERT INTO previous_tags SELECT * FROM tags WHERE id=?",
                        &[Num(a)],
                    )?;
                }
            }
            if let Some(n) = after {
                update(&db, before, n)?;
            } else {
                db.execute(c"DELETE FROM notes WHERE id=?", &[Num(a)])?;
                db.execute(c"DELETE FROM flags WHERE id=?", &[Num(a)])?;
                db.execute(c"DELETE FROM tags WHERE id=?", &[Num(a)])?;
            }
        }
        db.execute(c"UPDATE nock_version SET revision=random()", &[])?;
        let revision = db.number(VERSION)?;
        db.execute(c"COMMIT", &[])?;
        *saved = (book, revision);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "uses the Windows system SQLite in isolated NOCK_TEST_APPDATA"]
    fn legacy_layout_is_removed_only_on_a_real_edit() {
        let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
        assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
        let path = root.join("synced.db");
        let local = Database::create(&path, Book::default()).unwrap();
        let inspect = Connection::open(&path).unwrap();
        for sql in [
            c"ALTER TABLE flags ADD COLUMN caret INTEGER NOT NULL DEFAULT 17",
            c"ALTER TABLE previous ADD COLUMN caret INTEGER",
            c"CREATE TABLE layout(id INTEGER PRIMARY KEY,width INTEGER)",
            c"INSERT INTO layout VALUES(1,239)",
            c"UPDATE nock_version SET schema_version=1,revision=random()",
        ] {
            inspect.execute(sql, &[]).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let remote = Database::open(&path).unwrap();
        let mut state = remote.snapshot();
        state.bounds = Some([100, 60, 770, 480]);
        state.notes[0].caret = 4;
        remote.save(state.clone()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), before);
        let copy = local.copy_to(&root.join("synced-copy.db")).unwrap();
        assert_eq!(copy.snapshot().bounds, None);
        let mut edited = local.snapshot();
        edited.notes[0].update("本机".into(), "本机正文".into());
        // A failed first write must also roll back the schema upgrade.
        inspect
            .execute(
                c"CREATE TRIGGER reject BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT,'rollback'); END",
                &[],
            )
            .unwrap();
        assert!(local.save(edited.clone()).is_err());
        assert_eq!(inspect.number(c"SELECT width FROM layout").unwrap(), 239);
        assert_eq!(inspect.number(c"SELECT caret FROM flags").unwrap(), 17);
        inspect.execute(c"DROP TRIGGER reject", &[]).unwrap();
        local.save(edited.clone()).unwrap();
        let stored = Database::open(&path).unwrap().snapshot();
        assert_eq!(
            inspect
                .number(c"SELECT schema_version FROM nock_version")
                .unwrap(),
            2
        );
        for sql in [
            c"SELECT caret FROM flags",
            c"SELECT caret FROM previous",
            c"SELECT * FROM layout",
        ] {
            assert!(inspect.execute(sql, &[]).is_err());
        }
        assert_eq!(stored.notes, edited.notes);
        assert_eq!(stored.bounds, None);
        state.notes[0].update("其他设备".into(), "其他正文".into());
        assert!(remote.save(state).is_err());
        assert_eq!(Database::open(&path).unwrap().snapshot(), stored);
    }

    #[test]
    #[ignore = "uses the Windows system SQLite in isolated NOCK_TEST_APPDATA"]
    fn incremental_writes_and_rollback() {
        let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
        assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
        let path = root.join("增量 保存.db");
        let mut b = Book::default();
        b.notes[0].update("A'中文".into(), "第一行\r\n第二行📝\0".repeat(200));
        b.notes[0].tags = vec!["包装".into(), "a'B".into()];
        b.new_note();
        b.notes[1].update("第二篇".into(), "内容".into());
        b.selected = 0;
        let db = Database::create(&path, b.clone()).unwrap();
        let stale = Database::open(&path).unwrap();
        assert_eq!(b, stale.snapshot());
        let inspect = Connection::open(&path).unwrap();
        for sql in [
            c"CREATE TRIGGER no_insert BEFORE INSERT ON notes BEGIN SELECT RAISE(ABORT,'insert'); END",
            c"CREATE TRIGGER no_update BEFORE UPDATE ON notes BEGIN SELECT RAISE(ABORT,'update'); END",
            c"CREATE TRIGGER no_delete BEFORE DELETE ON notes BEGIN SELECT RAISE(ABORT,'delete'); END",
        ] {
            inspect.execute(sql, &[]).unwrap();
        }
        b.notes[0].pinned = true;
        db.save(b.clone()).unwrap();
        b.notes[0].tags.remove(1);
        db.save(b.clone()).unwrap();
        assert_eq!(Database::open(&path).unwrap().snapshot(), b);
        let mut external = stale.snapshot();
        external.notes[1].pinned = true;
        assert!(stale.save(external).is_err());

        // The rejected edit must roll back even metadata written before it.
        let mut changed = b.clone();
        changed.notes[0].pinned = false;
        changed.edit_tag("包装", "包装", Some(3));
        changed.notes[1].update("改名".into(), "新正文".into());
        assert!(db.save(changed.clone()).is_err());
        assert_eq!(Database::open(&path).unwrap().snapshot(), b);
        for sql in [
            c"DROP TRIGGER no_insert",
            c"DROP TRIGGER no_update",
            c"DROP TRIGGER no_delete",
        ] {
            inspect.execute(sql, &[]).unwrap();
        }
        inspect.execute(c"PRAGMA journal_mode=WAL", &[]).unwrap();
        db.save(changed.clone()).unwrap();
        let copy = root.join("copy.db");
        assert!(stale.copy_to(&copy).is_err());
        db.copy_to(&copy).unwrap();
        assert_eq!(Database::open(&copy).unwrap().snapshot(), changed);
        changed.selected = 0;
        changed.delete_current();
        changed.edit_tag("包装", "包装", None);
        db.save(changed.clone()).unwrap();
        assert_eq!(Database::open(&path).unwrap().snapshot(), changed);
        assert_eq!(
            inspect
                .number(c"SELECT count(*) FROM previous WHERE id=1")
                .unwrap(),
            1
        );
        assert_eq!(inspect.number(c"SELECT count(*) FROM tags").unwrap(), 0);
    }
}
