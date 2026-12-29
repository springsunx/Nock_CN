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
    c"CREATE TABLE flags(id INTEGER PRIMARY KEY,pinned INTEGER NOT NULL,caret INTEGER NOT NULL)",
    c"CREATE TABLE tags(id INTEGER NOT NULL,pos INTEGER NOT NULL,name TEXT NOT NULL,PRIMARY KEY(id,pos)) WITHOUT ROWID",
    c"CREATE TABLE layout(id INTEGER PRIMARY KEY,selected INTEGER,tree INTEGER,expanded INTEGER,tag TEXT,width INTEGER,x INTEGER,y INTEGER,w INTEGER,h INTEGER)",
    c"CREATE TABLE previous AS SELECT * FROM notes JOIN flags USING(id) WHERE 0",
    c"CREATE TABLE previous_tags AS SELECT * FROM tags WHERE 0",
    c"CREATE TABLE nock_version(schema_version INTEGER,revision INTEGER)",
    c"INSERT INTO nock_version VALUES(1,random())",
];
const VERSION: &std::ffi::CStr = c"SELECT revision FROM nock_version WHERE schema_version=1";

fn layout(db: &Connection, b: &Book) -> Result<()> {
    let [x, y, w, h] = b.bounds.unwrap_or_default();
    db.execute(
        c"INSERT OR REPLACE INTO layout VALUES(1,?,?,?,?,?,?,?,?,?)",
        &[
            Num(b.current().id),
            Num(b.tree as i64),
            Num(b.opened.is_some() as i64),
            Text(b.opened.as_deref().unwrap_or("")),
            Num(b.list_width.unwrap_or(0) as i64),
            Num(x.into()),
            Num(y.into()),
            Num(w.into()),
            Num(h.into()),
        ],
    )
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
    if old.is_none() {
        db.execute(
            c"INSERT INTO flags VALUES(?,?,?)",
            &[Num(id), Num(new.pinned as i64), Num(new.caret as i64)],
        )?;
    } else {
        if old.is_some_and(|n| n.pinned != new.pinned) {
            db.execute(
                c"UPDATE flags SET pinned=? WHERE id=?",
                &[Num(new.pinned as i64), Num(id)],
            )?;
        }
        if old.is_some_and(|n| n.caret != new.caret) {
            db.execute(
                c"UPDATE flags SET caret=? WHERE id=?",
                &[Num(new.caret as i64), Num(id)],
            )?;
        }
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

fn read(db: &Connection) -> Result<(Book, i64)> {
    let version = db.number(VERSION)?;
    let mut notes = Vec::new();
    let sql = c"SELECT n.id,title,body,created,modified,pinned,caret FROM notes n JOIN flags USING(id) ORDER BY n.id";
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
            caret: r.int(6) as usize,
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
    let mut state = None;
    db.rows(
        c"SELECT selected,tree,expanded,tag,width,x,y,w,h FROM layout WHERE id=1",
        &[],
        |r| {
            let selected = notes
                .binary_search_by_key(&r.int(0), |n| n.id)
                .map_err(|_| io::ErrorKind::InvalidData)?;
            let bounds = [5, 6, 7, 8].map(|i| r.int(i) as i32);
            state = Some(Book {
                notes: std::mem::take(&mut notes),
                selected,
                tree: r.int(1) != 0,
                opened: if r.int(2) != 0 { Some(r.text(3)?) } else { None },
                list_width: (r.int(4) > 0).then_some(r.int(4) as i32),
                bounds: (bounds[2] > 0 && bounds[3] > 0).then_some(bounds),
            });
            Ok(())
        },
    )?;
    Ok((state.ok_or(io::ErrorKind::InvalidData)?, version))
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
            layout(db, &book)?;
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
        if source.number(VERSION)? != saved.1 {
            return Err(io::Error::other("笔记库已被其他进程修改"));
        }
        Self::publish(path, |dest| {
            source.backup_to(dest)?;
            Ok(saved.clone())
        })
    }

    pub fn save(&self, book: Book) -> Result<()> {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let (old, revision) = &*saved;
        let db = Connection::open(&self.path)?;
        // On errors the connection closes with an uncommitted transaction,
        // rolling back all changes, including any backup rows.
        db.execute(c"BEGIN IMMEDIATE", &[])?;
        if db.number(VERSION)? != *revision {
            return Err(io::Error::other("笔记库已被其他进程修改"));
        }
        if old.current().id != book.current().id
            || old.bounds != book.bounds
            || old.list_width != book.list_width
            || old.tree != book.tree
            || old.opened != book.opened
        {
            layout(&db, &book)?;
        }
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
    fn incremental_writes_and_rollback() {
        let root = PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
        assert_eq!(std::env::var_os("APPDATA").as_deref(), Some(root.as_os_str()));
        let path = root.join("增量 保存.db");
        let mut b = Book::default();
        b.notes[0].update("A'中文".into(), "第一行\r\n第二行📝\0".repeat(200));
        b.notes[0].tags = vec!["包装".into(), "a'B".into()];
        b.new_note();
        b.notes[1].update("第二篇".into(), "内容".into());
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
        b.list_width = Some(287);
        b.bounds = Some([-175, 20, 800, 500]);
        b.tree = true;
        b.opened = Some("包装".into());
        b.notes[0].caret = 11;
        db.save(b.clone()).unwrap();
        b.notes[0].tags.remove(1);
        db.save(b.clone()).unwrap();
        assert_eq!(Database::open(&path).unwrap().snapshot(), b);
        assert!(stale.save(stale.snapshot()).is_err());

        // The rejected edit must roll back even metadata written before it.
        let mut changed = b.clone();
        changed.list_width = Some(301);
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
