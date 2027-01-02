//! Chinese stable releases only. GitHub locates a release, but only the
//! embedded key can authorize its version, file sizes and hashes.
use crate::{
    background::{Cancellation, Latest},
    download,
    store::Config,
    sys,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicUsize,
    time::{SystemTime, UNIX_EPOCH},
};
use windows::{
    core::HSTRING,
    Win32::{Foundation::HWND, Security::Cryptography::*, UI::WindowsAndMessaging::PostMessageW},
};
mod install;
pub use install::{helper_entry, started};

include!("version.rs");
pub const HOME: &str = "https://github.com/springsunx/Nock_CN";
pub const RELEASES: &str = "https://github.com/springsunx/Nock_CN/releases/latest";
const VERIFY: &str = "更新校验失败，请手动下载";
const WRITE: &str = "无法写入更新目录";
const INVALID: &str = "无法获取正式版本信息";
const DAY: u64 = 86400;
type Outcome<T> = Result<T, &'static str>;

fn version(v: &str) -> Option<[u16; 3]> {
    let mut parts = v.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let p = parts.next()?;
        if !p.bytes().all(|c| c.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
            return None;
        }
        *n = p.parse().ok()?;
    }
    parts.next().is_none().then_some(result)
}
fn release_version(tag: &str) -> Outcome<&str> {
    let v = if let Some(pair) = tag.strip_prefix("nock-cn-v") {
        let (base, cn) = pair.split_once('-').ok_or(INVALID)?;
        version(base).ok_or(INVALID)?;
        cn
    } else {
        tag.strip_prefix('v').ok_or(INVALID)?
    };
    version(v).ok_or(INVALID)?;
    Ok(v)
}

#[derive(Clone)]
struct Asset {
    size: usize,
    hash: String,
}
impl Asset {
    fn parse(line: &str) -> Outcome<Self> {
        let (size, hash) = line.split_once(' ').ok_or(VERIFY)?;
        let size = size.parse().map_err(|_| VERIFY)?;
        if !(1..=64 * 1024 * 1024).contains(&size)
            || hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(VERIFY);
        }
        Ok(Self {
            size,
            hash: hash.into(),
        })
    }
    fn valid(&self, data: &[u8]) -> bool {
        data.len() == self.size && download::hash(data).is_ok_and(|h| h == self.hash)
    }
    fn matches(&self, path: &Path) -> bool {
        path.metadata().is_ok_and(|m| m.len() == self.size as u64)
            && fs::read(path).is_ok_and(|d| self.valid(&d))
    }
}

#[derive(Clone)]
struct Release {
    tag: String,
    version: String,
    app: Asset,
    search: Asset,
    search_version: Option<[u16; 3]>,
    setup: Option<Asset>,
    notes: Vec<String>,
}
impl Release {
    fn needs_search(&self, local: &Path) -> bool {
        if !local.is_file() {
            return false;
        }
        if let Some(target) = self.search_version {
            if let Some(current) = install::search_version(local) {
                return target > current;
            }
        }
        // Older manifests have no service version. Also repair unreadable resources.
        !self.search.matches(local)
    }
}

fn search_trailer(lines: &mut std::str::Lines<'_>) -> Outcome<Option<[u16; 3]>> {
    // Keep the signed v1 layout readable by 6.5.6, which treats the trailer as a note.
    let Some(v) = lines
        .clone()
        .next_back()
        .and_then(|s| s.strip_prefix("搜索服务版本 "))
    else {
        return Ok(None);
    };
    lines.next_back();
    version(v).map(Some).ok_or(VERIFY)
}

fn signed(data: &[u8], current: &str) -> Outcome<Release> {
    let (signature, body) = data.split_at_checked(64).ok_or(VERIFY)?;
    let digest = download::sha256(body)?;
    unsafe {
        let mut key = BCRYPT_KEY_HANDLE::default();
        BCryptImportKeyPair(
            BCRYPT_ECDSA_P256_ALG_HANDLE,
            None,
            BCRYPT_ECCPUBLIC_BLOB,
            &mut key,
            include_bytes!("../packaging/windows/update-public.bin"),
            0,
        )
        .ok()
        .map_err(|_| VERIFY)?;
        let ok = BCryptVerifySignature(key, None, &digest, signature, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(key);
        if !ok {
            return Err(VERIFY);
        }
    }
    let mut lines = std::str::from_utf8(body).map_err(|_| VERIFY)?.lines();
    if lines.next() != Some("Nock_CN/1") {
        return Err(VERIFY);
    }
    let tag = lines.next().ok_or(VERIFY)?;
    let v = release_version(tag)?;
    if version(v) <= version(current) {
        return Err(VERIFY);
    }
    let app = Asset::parse(lines.next().ok_or(VERIFY)?)?;
    let search = Asset::parse(lines.next().ok_or(VERIFY)?)?;
    let setup = match lines.next().ok_or(VERIFY)? {
        "-" => None,
        line => Some(Asset::parse(line)?),
    };
    Ok(Release {
        tag: tag.into(),
        version: v.into(),
        app,
        search,
        search_version: search_trailer(&mut lines)?,
        setup,
        notes: lines
            .filter(|s| !s.trim().is_empty())
            .take(5)
            .map(str::to_owned)
            .collect(),
    })
}

fn cache() -> Outcome<PathBuf> {
    let path = env::current_exe().map_err(|_| WRITE)?;
    cache_for(&path)
}
fn cache_for(path: &Path) -> Outcome<PathBuf> {
    let id = download::hash(path.to_string_lossy().as_bytes())?;
    Ok(PathBuf::from(env::var_os("LOCALAPPDATA").ok_or(WRITE)?)
        .join("Nock")
        .join("Updates")
        .join(&id[..16]))
}
fn save(dir: &Path, name: &str, data: &[u8]) -> Outcome<()> {
    let tmp = dir.join(format!("{name}.part"));
    fs::write(&tmp, data)
        .and_then(|_| fs::rename(tmp, dir.join(name)))
        .map_err(|_| WRITE)
}
fn read_manifest(dir: &Path) -> Outcome<Release> {
    let file = dir.join("Nock-cn.update");
    if !file.metadata().is_ok_and(|m| m.len() <= 32768) {
        return Err(VERIFY);
    }
    signed(&fs::read(file).map_err(|_| VERIFY)?, VERSION)
}
fn asset(tag: &str, file: &str, max: usize, cancel: &Cancellation) -> Outcome<Vec<u8>> {
    let path = format!("/springsunx/Nock_CN/releases/download/{tag}/{file}");
    let data = download::get(&path, max + 1, false, cancel, &AtomicUsize::new(0))?;
    if data.len() > max {
        return Err(VERIFY);
    }
    Ok(data)
}
fn latest(cancel: &Cancellation, dir: &Path, view: &mut View) -> Outcome<Option<Release>> {
    // GitHub's public stable redirect does not consume the REST API quota.
    let url = download::redirected_url("/springsunx/Nock_CN/releases/latest")?;
    let tag = url
        .strip_prefix("https://github.com/springsunx/Nock_CN/releases/tag/")
        .ok_or(INVALID)?;
    let v = release_version(tag)?;
    if version(v) <= version(VERSION) {
        let _ = fs::remove_file(dir.join("Nock-cn.update"));
        return Ok(None);
    }
    view.version = v.to_owned();
    let data =
        asset(tag, "Nock-cn.update", 32768, cancel).map_err(|_| "无法获取签名清单，请手动下载")?;
    let release = signed(&data, VERSION)?;
    if release.tag != tag {
        return Err(VERIFY);
    }
    save(dir, "Nock-cn.update", &data)?;
    Ok(Some(release))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Latest,
    Available,
    Downloading,
    Ready,
    Ignored,
    Error,
}
#[derive(Default, Clone, PartialEq)]
pub struct View {
    pub phase: Phase,
    pub last: String,
    pub version: String,
    pub notes: Vec<String>,
    pub size: usize,
    pub error: &'static str,
    pub installed: bool,
    pub service: Option<String>,
    pub checked: u64,
}
impl View {
    pub fn badge(&self) -> bool {
        matches!(
            self.phase,
            Phase::Available | Phase::Ready | Phase::Downloading | Phase::Error
        ) && !self.version.is_empty()
            || self.service.is_some()
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Check,
    Download,
    Ignore,
    Restart,
    Manual,
    Packages,
    Project,
    Issues,
    Log,
    Upstream,
    License,
}
#[derive(Clone, Copy, PartialEq)]
enum Work {
    Restore(bool),
    Check,
    Download,
}
struct Job {
    work: Work,
    ignore: String,
}
fn staged(dir: &Path, exe: &Path, installed: bool, r: &Release) -> bool {
    if installed {
        return r
            .setup
            .as_ref()
            .is_some_and(|a| a.matches(&dir.join("setup.exe")));
    }
    let search = exe.with_file_name("rs.exe");
    r.app.matches(&dir.join("nock.exe"))
        && (!r.needs_search(&search) || r.search.matches(&dir.join("rs.exe")))
}
fn run(job: Job, cancel: &Cancellation) -> Outcome<View> {
    let dir = cache()?;
    fs::create_dir_all(&dir).map_err(|_| WRITE)?;
    let exe = env::current_exe().map_err(|_| WRITE)?;
    let installed = install::installed(&exe);
    let mut view = View {
        installed,
        service: install::service_update(&exe),
        ..View::default()
    };
    if matches!(job.work, Work::Restore(_)) {
        let _ = fs::remove_file(dir.join("apply.exe"));
    }
    let record = dir.join("checked");
    let today = fs::read_to_string(&record).unwrap_or_default();
    let (date, stamp) = today.split_once(' ').unwrap_or_default();
    view.checked = date.parse().unwrap_or(0);
    let fresh = now().checked_sub(view.checked).is_some_and(|v| v < DAY);
    let release = match job.work {
        Work::Download => Some(read_manifest(&dir)?),
        Work::Restore(auto) if fresh || !auto => read_manifest(&dir).ok(),
        _ => {
            let result = match latest(cancel, &dir, &mut view) {
                Ok(result) => result,
                // On a connection failure only, keep a previously signed and fully
                // staged download usable. Never fall back after a rejected manifest.
                Err(e) => {
                    view.last = stamp.to_owned();
                    view.phase = Phase::Error;
                    view.error = e;
                    if view.version.is_empty() {
                        if let Ok(r) = read_manifest(&dir) {
                            if job.ignore != r.version && staged(&dir, &exe, installed, &r) {
                                view.phase = Phase::Ready;
                                view.notes = r.notes;
                                view.version = r.version;
                            }
                        }
                    }
                    return Ok(view);
                }
            };
            view.checked = now();
            let (year, month, day, _, h, m, _, _) = sys::local_time();
            view.last = format!("{year}-{month:02}-{day:02} {h:02}:{m:02}");
            save(
                &dir,
                "checked",
                format!("{} {}", view.checked, view.last).as_bytes(),
            )?;
            result
        }
    };
    if view.last.is_empty() {
        view.last = stamp.to_owned()
    }
    if !view.last.is_empty() && (!matches!(job.work, Work::Restore(false)) || fresh) {
        view.phase = Phase::Latest;
    }
    let Some(r) = release else { return Ok(view) };
    view.version = r.version.clone();
    if job.work != Work::Download && job.ignore == r.version {
        view.phase = Phase::Ignored;
        return Ok(view);
    }
    let search = exe.with_file_name("rs.exe");
    let mut files = vec![];
    if installed {
        let Some(setup) = r.setup.as_ref() else {
            view.error = "此版本未提供安装包，请手动更新";
            view.phase = Phase::Error;
            return Ok(view);
        };
        files.push((format!("NockSetup-{}.exe", r.version), "setup.exe", setup));
    } else {
        files.push((
            format!("Nock-portable-{}.exe", r.version),
            "nock.exe",
            &r.app,
        ));
        if r.needs_search(&search) {
            files.push(("rs.exe".into(), "rs.exe", &r.search))
        }
    }
    view.notes = r.notes;
    view.size = files.iter().map(|(_, _, a)| a.size).sum();
    view.phase = Phase::Ready;
    for (name, local, file) in files {
        if file.matches(&dir.join(local)) {
            continue;
        }
        if job.work != Work::Download {
            view.phase = Phase::Available;
            break;
        }
        if cancel.cancelled() {
            return Err(download::CANCEL);
        }
        let bytes = asset(&r.tag, &name, file.size, cancel)?;
        if !file.valid(&bytes) {
            return Err(VERIFY);
        }
        save(&dir, local, &bytes)?;
    }
    Ok(view)
}

#[derive(Default)]
pub struct State {
    pub view: View,
    worker: Option<Latest<Job, Outcome<View>>>,
    due: u64,
    restart: bool,
}
impl State {
    pub fn settings(&mut self, hwnd: HWND, cfg: &Config) {
        if cfg.auto_update_check {
            if self.view.phase == Phase::Available && cfg.auto_download {
                self.submit(
                    hwnd,
                    Job {
                        work: Work::Download,
                        ignore: String::new(),
                    },
                );
            } else if self.view.phase == Phase::Idle {
                self.due = 0;
                self.tick(hwnd, cfg);
            }
        }
    }
    fn submit(&mut self, hwnd: HWND, job: Job) {
        if self.worker.is_some() {
            return;
        }
        self.view.phase = if job.work == Work::Download {
            Phase::Downloading
        } else {
            Phase::Checking
        };
        self.view.error = "";
        if let Some(mut w) =
            Latest::new_cancellable(hwnd, sys::WM_UPDATE, |job, token| run(job, &token))
        {
            w.submit(job);
            self.worker = Some(w);
        } else {
            self.fail("无法启动检查线程")
        }
    }
    fn fail(&mut self, e: &'static str) {
        self.view.error = e;
        self.view.phase = Phase::Error;
    }
    pub fn tick(&mut self, hwnd: HWND, cfg: &Config) {
        if self.worker.is_some() || (self.due != 0 && (!cfg.auto_update_check || now() < self.due))
        {
            return;
        }
        let work = if self.due == 0 {
            Work::Restore(cfg.auto_update_check)
        } else {
            Work::Check
        };
        self.due = now() + DAY;
        self.submit(
            hwnd,
            Job {
                work,
                ignore: cfg.ignore_update.clone(),
            },
        );
    }
    pub fn finish(&mut self, hwnd: HWND, cfg: &Config) -> bool {
        if std::mem::take(&mut self.restart) {
            return self.view.phase == Phase::Ready;
        }
        let Some(reply) = self.worker.as_mut().and_then(Latest::poll) else {
            return false;
        };
        self.worker = None;
        match reply {
            Ok(v) => {
                self.view = v;
                self.due = if !self.view.error.is_empty() {
                    now() + DAY
                } else {
                    self.view.checked.min(now()) + DAY
                };
                if self.view.phase == Phase::Available {
                    self.settings(hwnd, cfg);
                }
            }
            Err(e) => self.fail(e),
        }
        false
    }
    pub fn launch(&mut self) -> bool {
        match install::launch(&self.view.version) {
            Ok(()) => true,
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }
    pub fn action(&mut self, hwnd: HWND, cfg: &mut Config, action: Action) {
        use Action::*;
        match action {
            Check | Download => {
                let download = action == Download;
                self.submit(
                    hwnd,
                    Job {
                        work: if download {
                            Work::Download
                        } else {
                            Work::Check
                        },
                        ignore: String::new(),
                    },
                );
                self.due = now() + DAY;
            }
            Ignore => {
                cfg.ignore_update = self.view.version.clone();
                crate::store::save_config(cfg);
                self.view.phase = Phase::Ignored;
                self.view.notes.clear();
            }
            Restart if self.view.phase == Phase::Ready => {
                self.restart = true;
                unsafe {
                    let _ = PostMessageW(
                        Some(hwnd),
                        sys::WM_UPDATE,
                        Default::default(),
                        Default::default(),
                    );
                }
            }
            Manual => sys::open(RELEASES, ""),
            Packages => sys::open(&format!("{HOME}/releases"), ""),
            Project => sys::open(HOME, ""),
            Issues => sys::open(&format!("{HOME}/issues"), ""),
            Log => sys::open(&format!("{HOME}/blob/main/CHANGELOG.md"), ""),
            Upstream => sys::open("https://github.com/Akhilesh-Varute/Nock", ""),
            License => sys::open(&format!("{HOME}#credits"), ""),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_version_preserves_v1_notes() {
        let mut old = "第一条\n第二条".lines();
        assert_eq!(search_trailer(&mut old), Ok(None));
        let mut new = "第一条\n第二条\n搜索服务版本 0.10.2".lines();
        assert_eq!(search_trailer(&mut new), Ok(Some([0, 10, 2])));
        assert!(old.eq(new));
        assert!(search_trailer(&mut "搜索服务版本 0.x.1".lines()).is_err());
    }

    #[test]
    fn stable_cn_tags_and_no_preview_or_path_segments() {
        assert_eq!(release_version("nock-cn-v0.13.0-6.5.5"), Ok("6.5.5"));
        assert_eq!(release_version("v6.10.2"), Ok("6.10.2"));
        assert!(version("6.10.2") > version("6.9.10"));
        for s in [
            "v6.5.6-beta",
            "nock-cn-v0.13.0-6.5.5-r4",
            "v7/../6.7.8",
            "v1.2",
            "v6.01.1",
            "v9.2.1.2",
            "nock-cn-v-6.5.5",
        ] {
            assert!(release_version(s).is_err());
        }
        assert!(signed(&[0; 128], VERSION).is_err());
        assert!(signed(&[], VERSION).is_err());
        assert!(Asset::parse(&format!("67108865 {}", "a".repeat(64))).is_err());
    }
    #[test]
    #[ignore = "requires a local release directory signed by sign-update.ps1"]
    fn verify_local_release() {
        let dir = PathBuf::from(env::var_os("NOCK_SIGN_TEST").unwrap());
        let mut bytes = fs::read(dir.join("Nock-cn.update")).unwrap();
        let r = signed(&bytes, "0.0.0").unwrap();
        assert!(signed(&bytes, &r.version).is_err());
        assert!(r
            .app
            .matches(&dir.join(format!("Nock-portable-{}.exe", r.version))));
        let bundled = dir.join("rs.exe");
        assert!(r.search.matches(&bundled));
        let current = install::search_version(&bundled).unwrap();
        assert_eq!(r.search_version.unwrap_or([0, 1, 0]), current);
        let mut rebuilt = r.clone();
        rebuilt.search.hash.clear();
        rebuilt.search_version = Some(current);
        assert!(!rebuilt.needs_search(&bundled));
        rebuilt.search_version = Some([0; 3]);
        assert!(!rebuilt.needs_search(&bundled));
        rebuilt.search_version = Some([u16::MAX; 3]);
        assert!(rebuilt.needs_search(&bundled));
        assert!(!r.notes.is_empty());
        let stage = dir.join(format!(
            "test-{}",
            windows::core::GUID::new().unwrap().to_u128()
        ));
        let app = stage.join("portable");
        fs::create_dir_all(&app).unwrap();
        let exe = app.join("Nock.exe");
        let rs = app.join("rs.exe");
        fs::write(&exe, b"old main").unwrap();
        fs::write(&rs, b"old search").unwrap();
        fs::copy(
            dir.join(format!("Nock-portable-{}.exe", r.version)),
            stage.join("nock.exe"),
        )
        .unwrap();
        assert!(!staged(&stage, &exe, false, &r));
        fs::copy(dir.join("rs.exe"), stage.join("rs.exe")).unwrap();
        assert!(staged(&stage, &exe, false, &r));
        if let Some(setup) = &r.setup {
            assert!(setup.matches(&dir.join(format!("NockSetup-{}.exe", r.version))));
        }
        assert_eq!(
            install::apply_files(&exe, &stage, &r, || {
                assert!(r.app.matches(&exe) && r.search.matches(&rs));
                Err("simulated launch failure")
            }),
            Err("simulated launch failure")
        );
        assert_eq!(fs::read(&exe).unwrap(), b"old main");
        assert_eq!(fs::read(&rs).unwrap(), b"old search");
        install::apply_files(&exe, &stage, &r, || Ok(())).unwrap();
        assert!(r.app.matches(&exe) && r.search.matches(&rs));
        fs::remove_dir_all(stage).unwrap();
        bytes[71] ^= 1;
        assert!(signed(&bytes, "0.0.0").is_err());
    }
    #[test]
    #[ignore = "read-only check against GitHub's current public stable release"]
    fn live_stable_metadata() {
        let mut worker = Latest::new_cancellable(HWND::default(), sys::WM_UPDATE, |(), token| {
            let dir = env::temp_dir().join(format!("nock-release-probe-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let result = latest(&token, &dir, &mut View::default()).map(|_| ());
            let _ = fs::remove_file(dir.join("Nock-cn.update"));
            let _ = fs::remove_dir(dir);
            result
        })
        .unwrap();
        worker.submit(());
        for _ in 0..600 {
            if let Some(result) = worker.poll() {
                result.unwrap();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("update check timed out");
    }
}
