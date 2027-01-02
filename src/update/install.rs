//! Only a deliberate click launches a temporary copy; it never runs elevated.
use super::*;
use std::{io::Write, os::windows::fs::OpenOptionsExt, process::Command, thread, time::Duration};
use windows::{
    core::w,
    Win32::{
        Foundation::*,
        System::{Registry::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
};

pub(super) fn installed(exe: &Path) -> bool {
    let mut path = [0u16; 1024];
    let mut n = std::mem::size_of_val(&path) as u32;
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER,
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{A3F5D0C2-6B1E-4F7A-9C2D-5E8B7A1D3F40}_is1"),
        w!("InstallLocation"),RRF_RT_REG_SZ,None,Some(path.as_mut_ptr().cast()),Some(&mut n))
    };
    if result != ERROR_SUCCESS {
        return false;
    }
    let folder =
        String::from_utf16_lossy(&path[..path.iter().position(|c| *c == 0).unwrap_or(path.len())]);
    !folder.is_empty()
        && Path::new(&folder)
            .join("Nock.exe")
            .to_string_lossy()
            .eq_ignore_ascii_case(&exe.to_string_lossy())
}

// Read the fixed file version without starting rs.exe or loading its code.
pub(super) fn search_version(path: &Path) -> Option<[u16; 3]> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_RESOURCE_TYPE_NOT_FOUND},
        Storage::FileSystem::{
            GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, VS_FIXEDFILEINFO,
        },
    };
    let path = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(path.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            // Through 6.5.6, rs 0.1.0 shipped with an icon but no VERSIONINFO.
            return (GetLastError() == ERROR_RESOURCE_TYPE_NOT_FOUND).then_some([0, 1, 0]);
        }
        if size > 1024 * 1024 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        if GetFileVersionInfoW(path.as_ptr(), 0, size, data.as_mut_ptr().cast()) == 0
            || VerQueryValueW(data.as_ptr().cast(), w!("\\").as_ptr(), &mut ptr, &mut len) == 0
            || ptr.is_null()
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let info = ptr.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        (info.dwSignature == 0xFEEF04BD).then_some([
            (info.dwFileVersionMS >> 16) as u16,
            info.dwFileVersionMS as u16,
            (info.dwFileVersionLS >> 16) as u16,
        ])
    }
}

pub(super) fn service_update(exe: &Path) -> Option<String> {
    let installed = PathBuf::from(env::var_os("ProgramFiles")?).join("rs-search/rs.exe");
    let current = search_version(&installed)?;
    let bundled = search_version(&exe.with_file_name("rs.exe"))?;
    service_label(current, bundled)
}

fn service_label(current: [u16; 3], bundled: [u16; 3]) -> Option<String> {
    let [a, b, c] = current;
    let [x, y, z] = bundled;
    (bundled > current).then(|| format!("搜索服务 {a}.{b}.{c} → {x}.{y}.{z}"))
}

pub(super) fn launch(version: &str) -> Outcome<()> {
    let exe = env::current_exe().map_err(|_| WRITE)?;
    let dir = cache()?;
    let helper = dir.join("apply.exe");
    fs::copy(&exe, &helper).map_err(|_| WRITE)?;
    Command::new(helper)
        .arg("--apply-cn-update")
        .arg(std::process::id().to_string())
        .arg(exe)
        .arg(version)
        .current_dir(&dir)
        .spawn()
        .map_err(|_| "更新程序启动失败")?;
    Ok(())
}

fn await_exit(pid: u32) -> bool {
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => {
                let stopped = WaitForSingleObject(handle, 60000) == WAIT_OBJECT_0;
                let _ = CloseHandle(handle);
                stopped
            }
            Err(e) => e.code() == ERROR_INVALID_PARAMETER.to_hresult(),
        }
    }
}

// Exclusive, same-volume backups. Do not touch any configuration or user files.
struct Backup {
    target: PathBuf,
    copy: PathBuf,
}
impl Backup {
    fn new(target: &Path) -> Outcome<Self> {
        let copy = target.with_extension(format!("{}.bak", std::process::id()));
        let mut output = fs::File::create_new(&copy).map_err(|_| WRITE)?;
        let result = fs::File::open(target)
            .and_then(|mut input| std::io::copy(&mut input, &mut output))
            .and_then(|_| output.sync_all());
        drop(output);
        if result.is_err() {
            let _ = fs::remove_file(&copy);
            return Err(WRITE);
        }
        Ok(Self {
            target: target.into(),
            copy,
        })
    }
    fn finish(self, restore: bool) -> bool {
        if restore {
            fs::rename(self.copy, self.target).is_ok()
        } else {
            let _ = fs::remove_file(self.copy);
            true
        }
    }
}
fn replace(target: &Path, source: &Path, asset: &Asset) -> Outcome<()> {
    let data = fs::read(source).map_err(|_| VERIFY)?;
    if !asset.valid(&data) {
        return Err(VERIFY);
    }
    let tmp = target.with_extension(format!("{}.new", std::process::id()));
    let mut out = fs::File::create_new(&tmp).map_err(|_| WRITE)?;
    let result = out.write_all(&data).and_then(|_| out.sync_all());
    drop(out);
    if result.and_then(|_| fs::rename(&tmp, target)).is_err() {
        let _ = fs::remove_file(tmp);
        return Err(WRITE);
    }
    Ok(())
}

const START_PENDING: &str = "新版尚未确认启动，已保留程序目录中的 .bak 备份";

fn transaction(
    exe: &Path,
    search: Option<&Path>,
    apply: impl FnOnce() -> Outcome<()>,
) -> Outcome<()> {
    let main = Backup::new(exe)?;
    let other = match search.map(Backup::new).transpose() {
        Ok(other) => other,
        Err(e) => {
            main.finish(false);
            return Err(e);
        }
    };
    let result = apply();
    // Leave both backups intact if the new process is still starting.
    if result == Err(START_PENDING) {
        return result;
    }
    let restored = other.is_none_or(|b| b.finish(result.is_err()));
    if !main.finish(result.is_err()) || !restored {
        return Err("回滚未完成，请检查程序目录中的 .bak 备份");
    }
    result
}

fn install(exe: &Path, dir: &Path, r: &Release) -> Outcome<()> {
    let ready = dir.join("started");
    let _ = fs::remove_file(&ready);
    apply_files(exe, dir, r, || {
        let mut child = Command::new(exe)
            .arg("--cn-updated")
            .spawn()
            .map_err(|_| "无法启动新版本")?;
        let pid = child.id().to_string();
        for _ in 0..300 {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return Err("新版启动失败");
            }
            if fs::read_to_string(&ready).is_ok_and(|id| id == pid) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        // Do not forcibly terminate a slow but still running instance.
        Err(START_PENDING)
    })
}

pub(super) fn apply_files(
    exe: &Path,
    dir: &Path,
    r: &Release,
    restart: impl FnOnce() -> Outcome<()>,
) -> Outcome<()> {
    let search = exe.with_file_name("rs.exe");
    let setup = installed(exe);
    let has_search = search.is_file();
    let update_search = !setup && r.needs_search(&search);
    transaction(
        exe,
        (has_search && (setup || update_search)).then_some(search.as_path()),
        || {
            if setup {
                let file = dir.join("setup.exe");
                // Keep the exact verified installer read-only through launch.
                let _guard = fs::OpenOptions::new()
                    .read(true)
                    .share_mode(windows::Win32::Storage::FileSystem::FILE_SHARE_READ.0)
                    .open(&file)
                    .map_err(|_| VERIFY)?;
                if !r.setup.as_ref().is_some_and(|a| a.matches(&file)) {
                    return Err(VERIFY);
                }
                let status = Command::new(file)
                    .args([
                        "/VERYSILENT",
                        "/SUPPRESSMSGBOXES",
                        "/NORESTART",
                        "/NORESTARTAPPLICATIONS",
                        "/NOCLOSEAPPLICATIONS",
                    ])
                    .arg(format!("/DIR={}", exe.parent().ok_or(WRITE)?.display()))
                    .status()
                    .map_err(|_| WRITE)?;
                if !status.success() || !r.app.matches(exe) || !r.search.matches(&search) {
                    return Err("安装失败");
                }
            } else {
                if update_search {
                    replace(&search, &dir.join("rs.exe"), &r.search)?
                }
                replace(exe, &dir.join("nock.exe"), &r.app)?;
            }
            restart()
        },
    )
}

pub fn started() {
    if env::args_os().nth(1).is_some_and(|s| s == "--cn-updated") {
        if let Ok(dir) = cache() {
            let _ = save(&dir, "started", std::process::id().to_string().as_bytes());
        }
    }
}

pub fn helper_entry() -> bool {
    let mut args = env::args_os().skip(1);
    if !args.next().is_some_and(|s| s == "--apply-cn-update") {
        return false;
    }
    let Some(pid) = args.next().and_then(|s| s.to_str()?.parse::<u32>().ok()) else {
        return true;
    };
    let Some(exe) = args.next().map(PathBuf::from) else {
        return true;
    };
    let Ok(dir) = cache_for(&exe) else {
        return true;
    };
    let helper = dir.join("apply.exe");
    if !exe.is_absolute()
        || exe == helper
        || env::current_exe().ok().as_ref() != Some(&helper)
        || !await_exit(pid)
    {
        return true;
    }
    // The destination must be the very executable from which we were copied.
    let Ok(me) = fs::read(&helper) else {
        return true;
    };
    if !exe.metadata().is_ok_and(|m| m.len() == me.len() as u64)
        || !fs::read(&exe).is_ok_and(|old| old == me)
    {
        return true;
    }
    let result = read_manifest(&dir).and_then(|r| {
        if !args.next().is_some_and(|s| s == r.version.as_str()) {
            return Err(VERIFY);
        }
        install(&exe, &dir, &r)
    });
    if let Err(e) = result {
        // Restart only the verified previous binary, including after rollback errors.
        if e != START_PENDING && fs::read(&exe).is_ok_and(|old| old == me) {
            let _ = Command::new(&exe).spawn();
        }
        unsafe {
            let _ = MessageBoxW(
                None,
                &HSTRING::from(format!("{e}。请在「关于」中重试或手动下载。")),
                w!("Nock · 更新失败"),
                MB_OK | MB_ICONWARNING,
            );
        }
    } else {
        for name in [
            "setup.exe",
            "nock.exe",
            "rs.exe",
            "started",
            "Nock-cn.update",
        ] {
            let _ = fs::remove_file(dir.join(name));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_offer_newer_service() {
        assert!(service_label([0, 1, 0], [0, 1, 0]).is_none());
        assert!(service_label([1, 0, 0], [0, 9, 9]).is_none());
        assert_eq!(
            service_label([0, 9, 12], [0, 10, 0]).as_deref(),
            Some("搜索服务 0.9.12 → 0.10.0")
        );
        assert_eq!(search_version(Path::new("missing-rs-test-file.exe")), None);
    }

    #[test]
    fn failed_second_file_rolls_back_without_touching_notes() {
        let d = env::temp_dir().join(format!(
            "nock-update-test-{}",
            windows::core::GUID::new().unwrap().to_u128()
        ));
        fs::create_dir(&d).unwrap();
        let exe = d.join("Nock.exe");
        let search = d.join("rs.exe");
        let notes = d.join("Notes");
        let new = d.join("new.bin");
        for (f, data) in [
            (&exe, "original"),
            (&search, "old"),
            (&notes, "work"),
            (&new, "new"),
        ] {
            fs::write(f, data).unwrap()
        }
        let asset = Asset {
            hash: download::hash(b"new").unwrap(),
            size: 3,
        };
        assert!(transaction(&exe, Some(&search), || {
            replace(&search, &new, &asset)?;
            fs::write(&new, "bad").unwrap();
            replace(&exe, &new, &asset)
        })
        .is_err());
        assert_eq!(fs::read(&search).unwrap(), b"old");
        assert_eq!(fs::read(&exe).unwrap(), b"original");
        fs::write(&new, "new").unwrap();
        transaction(&exe, None, || replace(&exe, &new, &asset)).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new");
        assert_eq!(fs::read(&notes).unwrap(), b"work");
        assert_eq!(
            transaction(&exe, None, || Err(START_PENDING)),
            Err(START_PENDING)
        );
        let backup = exe.with_extension(format!("{}.bak", std::process::id()));
        assert_eq!(fs::read(backup).unwrap(), b"new");
        fs::remove_dir_all(d).unwrap();
    }
}
