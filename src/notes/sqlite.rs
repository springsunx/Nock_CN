//! Minimal bindings to the Windows system SQLite. Resolve lazily so that a
//! missing system component cannot prevent Nock itself from starting.
use std::{
    ffi::{c_char, c_void, CStr, CString},
    io::{self, Result},
    path::Path,
    ptr,
    sync::OnceLock,
};
use windows::{
    core::{w, PCSTR},
    Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
};

type Handle = *mut c_void;
macro_rules! bindings {
    ($($name:ident($($arg:ty),*) -> $ret:ty;)+) => {
        struct Api {$( $name: unsafe extern "C" fn($($arg),*) -> $ret, )+}
        impl Api {
            unsafe fn load()->Option<Self>{
                // Keep the module loaded for the lifetime of the process.
                let dll=LoadLibraryExW(w!("winsqlite3.dll"),None,LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
                Some(Self{$(
                    $name:std::mem::transmute::<unsafe extern "system" fn() -> isize,unsafe extern "C" fn($($arg),*)->$ret>(
                        GetProcAddress(dll,PCSTR(concat!("sqlite3_",stringify!($name),"\0").as_ptr()))?),
                )+})
            }
        }
    }
}
bindings! {
    open_v2(*const c_char,*mut Handle,i32,*const c_char)->i32;
    close(Handle)->i32;
    db_readonly(Handle,*const c_char)->i32;
    backup_init(Handle,*const c_char,Handle,*const c_char)->Handle;
    backup_step(Handle,i32)->i32;
    backup_finish(Handle)->i32;
    busy_timeout(Handle,i32)->i32;
    prepare_v2(Handle,*const c_char,i32,*mut Handle,*mut *const c_char)->i32;
    bind_int64(Handle,i32,i64)->i32;
    bind_text(Handle,i32,*const c_char,i32,Option<unsafe extern "C" fn(Handle)>)->i32;
    step(Handle)->i32;
    finalize(Handle)->i32;
    column_int64(Handle,i32)->i64;
    column_text(Handle,i32)->*const u8;
    column_bytes(Handle,i32)->i32;
}
pub(super) enum Value<'a> {
    Num(i64),
    Text(&'a str),
}
pub(super) struct Connection(&'static Api, Handle);
pub(super) struct Row<'a>(&'a Api, Handle);
impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            (self.0.close)(self.1);
        }
    }
}
impl Drop for Row<'_> {
    fn drop(&mut self) {
        unsafe {
            (self.0.finalize)(self.1);
        }
    }
}
fn check(rc: i32) -> Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::other(format!("SQLite {rc}")))
    }
}
impl Connection {
    pub fn open(path: &Path) -> Result<Self> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        let api = API
            .get_or_init(|| unsafe { Api::load() })
            .as_ref()
            .ok_or_else(|| io::Error::other("winsqlite3.dll"))?;
        let name = CString::new(path.to_str().ok_or(io::ErrorKind::InvalidInput)?)?;
        let mut db = ptr::null_mut();
        unsafe {
            // READWRITE without CREATE. New files are reserved exclusively by the caller.
            let rc = (api.open_v2)(name.as_ptr(), &mut db, 2, ptr::null());
            let conn = Self(api, db);
            check(rc)?;
            // READWRITE can silently fall back to read-only on Windows.
            if (api.db_readonly)(db, c"main".as_ptr()) != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            check((api.busy_timeout)(db, 750))?;
            Ok(conn)
        }
    }

    pub fn backup_to(&self, destination: &Self) -> Result<()> {
        let api = self.0;
        let main = c"main".as_ptr();
        unsafe {
            let backup = (api.backup_init)(destination.1, main, self.1, main);
            if backup.is_null() {
                return Err(io::Error::other("无法创建笔记库副本"));
            }
            let rc = (api.backup_step)(backup, -1);
            check((api.backup_finish)(backup))?;
            if rc != 101 {
                // SQLITE_DONE
                return Err(io::Error::other(format!("SQLite backup {rc}")));
            }
        }
        Ok(())
    }

    pub fn execute(&self, sql: &CStr, values: &[Value<'_>]) -> Result<()> {
        self.rows(sql, values, |_| Ok(()))
    }

    pub fn rows(
        &self,
        sql: &CStr,
        values: &[Value<'_>],
        mut visit: impl FnMut(&Row<'_>) -> Result<()>,
    ) -> Result<()> {
        let api = self.0;
        let mut stmt = ptr::null_mut();
        unsafe {
            check((api.prepare_v2)(
                self.1,
                sql.as_ptr(),
                -1,
                &mut stmt,
                ptr::null_mut(),
            ))?;
            let row = Row(api, stmt);
            for (n, value) in values.iter().enumerate() {
                let i = n as i32 + 1;
                check(match value {
                    Value::Num(v) => (api.bind_int64)(stmt, i, *v),
                    // SQLITE_STATIC is valid until row.finalize, before the
                    // borrowed parameter slice can go out of scope.
                    Value::Text(s) => (api.bind_text)(
                        stmt,
                        i,
                        s.as_ptr().cast(),
                        i32::try_from(s.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
                        None,
                    ),
                })?;
            }
            loop {
                match (api.step)(stmt) {
                    100 => visit(&row)?,
                    101 => return Ok(()),
                    rc => return check(rc),
                }
            }
        }
    }

    pub fn number(&self, sql: &CStr) -> Result<i64> {
        let mut n = None;
        self.rows(sql, &[], |row| {
            n = Some(row.int(0));
            Ok(())
        })?;
        n.ok_or(io::ErrorKind::InvalidData.into())
    }
}
impl Row<'_> {
    pub fn int(&self, col: i32) -> i64 {
        unsafe { (self.0.column_int64)(self.1, col) }
    }
    pub fn text(&self, col: i32) -> Result<String> {
        unsafe {
            let p = (self.0.column_text)(self.1, col);
            if p.is_null() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let len = (self.0.column_bytes)(self.1, col) as usize;
            std::str::from_utf8(std::slice::from_raw_parts(p, len))
                .map(str::to_owned)
                .map_err(|_| io::ErrorKind::InvalidData.into())
        }
    }
}
