use super::*;
use crate::app::OcrPaths;
use std::path::Path;
pub(super) mod download;

#[cfg(test)]
#[test]
#[ignore = "downloads and validates all three pinned models in a dedicated test folder"]
fn ocr_download_models() {
    use std::time::{Duration, Instant};
    for (model, name) in [(0, "tiny"), (1, "small"), (2, "medium")] {
        let paths = OcrPaths::local(model).unwrap();
        let mut job = download::Download::start(HWND::default(), paths).unwrap();
        let start = Instant::now();
        loop {
            if let Some(result) = job.poll() {
                println!("{name}: received {} bytes", job.received());
                result.unwrap();
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(240));
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

pub(super) const PROGRESS_TIMER: usize = 83;

#[derive(Default)]
pub(super) struct State {
    pub paths: bool,
    sizes: download::Estimate,
    job: Option<download::Download>,
    pub failed: Option<&'static str>,
}

impl State {
    pub fn rows<'a>(&self, group: &'a Group, cfg: &store::Config) -> &'a [Row] {
        let rows = group.rows;
        if !matches!(
            rows.first().map(|r| r.action),
            Some(Action::Toggle(Switch::Ocr))
        ) {
            return rows;
        }
        if !cfg.ocr_enabled {
            &rows[..1]
        } else if !self.paths || self.downloading() {
            &rows[..4]
        } else {
            rows
        }
    }

    pub fn downloading(&self) -> bool {
        self.job.is_some()
    }

    pub fn refresh(&mut self, cfg: &store::Config) {
        if cfg.ocr_enabled && !self.downloading() {
            self.sizes = download::estimate(cfg.ocr_model);
        }
    }
}

fn mib(n: usize) -> f64 {
    n as f64 / 1_048_576.
}

impl Options {
    pub(super) fn draw_ocr_actions(
        &self,
        r: Rect,
        cfg: &store::Config,
        accent: Color,
        hits: &mut Vec<Hit>,
        advanced: bool,
    ) {
        use Command::*;
        let state = &self.ocr;
        let sizes = &state.sizes;
        let g = &self.gfx;
        let custom = crate::app::OcrPaths::custom(cfg);
        let action = if state.downloading() {
            "取消下载"
        } else if state.failed.is_some() {
            "重试"
        } else if sizes.installed() {
            if custom {
                "用默认目录"
            } else {
                "重新检测"
            }
        } else {
            "下载模型"
        };
        let buttons: &[(Command, &str)] = if advanced {
            &[(OcrCheck, "检测配置"), (OcrReset, "恢复默认")]
        } else if state.downloading() {
            &[(OcrDownload, action)]
        } else {
            &[
                (OcrDownload, action),
                (OcrManual, "手动安装"),
                (
                    OcrPaths,
                    if state.paths {
                        "收起路径"
                    } else {
                        "本地路径"
                    },
                ),
            ]
        };
        let wide = r.w >= 320.;
        let width = ((r.w - 12.) / 3.).min(84.);
        for (i, &(command, label)) in buttons.iter().enumerate() {
            let b = Rect::new(r.x + i as f32 * (width + 6.), r.y + 4., width, 28.);
            let primary = i == 0 && !advanced;
            g.fill_rrect(
                b,
                9.,
                if primary {
                    accent.fade(0.18)
                } else {
                    PANEL_FIELD
                },
            );
            self.draw_hit(Action::Run(command), b, hits, true, accent, false);
            g.text(
                label,
                b,
                &g.fonts.small,
                if primary { accent } else { TEXT },
                Align::Center,
            );
        }
        if advanced {
            return;
        }
        if wide {
            let label = if state.downloading() {
                "下载中"
            } else if cfg.ocr_ready {
                "已启用"
            } else if sizes.installed() || custom {
                "未就绪"
            } else {
                "待下载"
            };
            g.text(
                label,
                Rect::new(r.x, r.y, r.w, 36.),
                &g.fonts.small,
                if cfg.ocr_ready { accent } else { MUTED },
                Align::Right,
            );
        }
        let summary = if let Some(job) = &state.job {
            format!(
                "已下载 {:.1} MiB / 预计 {:.1} MiB",
                mib(job.received()),
                mib(sizes.transfer)
            )
        } else if custom && cfg.ocr_ready && sizes.installed() {
            "正在使用自定义路径，程序目录中也有此模型".into()
        } else if custom && cfg.ocr_ready {
            "正在使用自定义路径，下载后将改用程序目录".into()
        } else if sizes.installed() {
            format!("本地已有 · 模型和运行库共 {:.1} MiB", mib(sizes.total))
        } else if wide {
            format!(
                "预计下载 {:.1} MiB    新增占用 {:.1} MiB    共 {:.1} MiB",
                mib(sizes.transfer),
                mib(sizes.added),
                mib(sizes.total)
            )
        } else {
            format!(
                "下载 {:.1} MiB · 占用 {:.1} MiB",
                mib(sizes.transfer),
                mib(sizes.total)
            )
        };
        g.text(
            &summary,
            Rect::new(r.x, r.y + 34., r.w, 23.),
            &g.fonts.small,
            MUTED,
            Align::Left,
        );
    }

    fn stop_ocr_download(&mut self) {
        self.ocr.job = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), PROGRESS_TIMER);
        }
    }
}

pub(super) fn toggle(app: &mut App) {
    app.cfg.ocr_enabled = !app.cfg.ocr_enabled;
    let enabled = app.cfg.ocr_enabled;
    if let Some(opts) = &mut app.options {
        opts.stop_ocr_download();
        opts.ocr.paths = false;
        opts.ocr.failed = None;
        opts.scroll = f32::MAX;
        if !enabled {
            opts.status = "OCR 已关闭，保留已下载的模型";
        }
    }
    if !enabled {
        app.set_ocr_ready(false);
    } else if OcrPaths::custom(&app.cfg) {
        save(app);
    } else if let Some(model) =
        installed_model(app.cfg.ocr_model, |id| download::estimate(id).installed())
    {
        app.cfg.ocr_model = model;
        save(app);
    } else {
        need_download(app);
    }
}

fn installed_model(selected: u16, installed: impl Fn(u16) -> bool) -> Option<u16> {
    installed(selected).then_some(selected).or_else(|| {
        [1, 0, 2]
            .into_iter()
            .find(|&id| id != selected && installed(id))
    })
}

fn need_download(app: &mut App) {
    app.set_ocr_ready(false);
    if let Some(opts) = &mut app.options {
        opts.ocr.refresh(&app.cfg);
        opts.status = "请下载所选模型，或在「本地路径」选择已有文件";
    }
}

pub(crate) fn resume_ocr(app: &mut App) {
    if app.cfg.ocr_enabled
        && !app.cfg.ocr_ready
        && !OcrPaths::custom(&app.cfg)
        && download::estimate(app.cfg.ocr_model).installed()
    {
        app.check_ocr();
    }
}

pub(super) fn select_model(app: &mut App, model: u16) {
    if !app.cfg.ocr_enabled || model > 2 || model == app.cfg.ocr_model {
        return;
    }
    let Some(opts) = &mut app.options else { return };
    if opts.ocr.downloading() {
        return;
    }
    app.cfg.ocr_model = model;
    opts.ocr.failed = None;
    if download::estimate(model).installed() {
        reset(app);
    } else {
        need_download(app);
    }
}

pub(super) fn download_or_cancel(app: &mut App) {
    let Some(opts) = &mut app.options else { return };
    if !app.cfg.ocr_enabled {
        return;
    }
    if opts.ocr.downloading() {
        opts.stop_ocr_download();
        opts.ocr.refresh(&app.cfg);
        opts.status = "已取消，校验通过的文件可继续使用";
        return;
    }
    opts.ocr.paths = false;
    opts.ocr.failed = None;
    opts.ocr.refresh(&app.cfg);
    opts.scroll = f32::MAX;
    if opts.ocr.sizes.installed() {
        reset(app);
        return;
    }
    let model = app.cfg.ocr_model;
    match OcrPaths::local(model).and_then(|p| download::Download::start(opts.hwnd, p)) {
        Ok(job) => {
            opts.ocr.job = Some(job);
            opts.status = "正在准备程序目录下的 ocr 文件夹…";
            unsafe {
                SetTimer(Some(opts.hwnd), PROGRESS_TIMER, 250, None);
            }
        }
        Err(problem) => {
            opts.ocr.failed = Some(problem);
            opts.status = problem;
        }
    }
}

pub(super) fn finish_download(app: &mut App) {
    let Some(opts) = &mut app.options else { return };
    let Some(result) = opts.ocr.job.as_mut().and_then(download::Download::poll) else {
        return;
    };
    opts.stop_ocr_download();
    opts.ocr.refresh(&app.cfg);
    if let Err(problem) = result {
        opts.ocr.failed = Some(problem);
        opts.status = problem;
    } else {
        reset(app);
    }
    redraw(app);
}

pub(super) fn manual(opts: &Options, r: Rect, model: u16) {
    let Ok(paths) = OcrPaths::local(model) else {
        return;
    };
    let mut at = POINT {
        x: (r.x * opts.scale) as i32,
        y: ((r.y + r.h) * opts.scale) as i32,
    };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (index, label) in [
            "下载运行库 ZIP，取 lib 中的 onnxruntime.dll",
            "下载检测模型，改名为 det.onnx",
            "下载识别模型，改名为 rec.onnx",
            "下载字典，改名为 dict.txt",
            "打开运行库目录，放入 DLL",
            "打开所选模型目录，放入模型和字典",
        ]
        .iter()
        .enumerate()
        {
            if index == 4 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let _ = AppendMenuW(menu, MF_STRING, index + 1, &HSTRING::from(*label));
        }
        let _ = ClientToScreen(opts.hwnd, &mut at);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY,
            at.x,
            at.y,
            None,
            opts.hwnd,
            None,
        )
        .0;
        let _ = DestroyMenu(menu);
        match chosen {
            1..=4 => sys::open(&download::source(model, chosen as usize - 1), ""),
            5 | 6 => {
                let path = if chosen == 5 {
                    paths.component
                } else {
                    paths.models
                };
                if std::fs::create_dir_all(&path).is_ok() {
                    sys::open(&path.to_string_lossy(), "");
                } else {
                    let _ = MessageBoxW(
                        Some(opts.hwnd),
                        w!("程序目录不可写，请在「本地路径」选择有写入权限的目录。"),
                        w!("手动安装"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn open_ocr(app: &mut App, problem: &'static str) {
    if app
        .options
        .as_ref()
        .is_some_and(|o| unsafe { !IsWindowEnabled(o.hwnd).as_bool() })
    {
        return;
    }
    open_with_ocr_error(app, Some(problem));
}

pub(crate) fn ocr_checked(app: &mut App, problem: Option<&'static str>) {
    let Some(options) = app
        .options
        .as_mut()
        .filter(|o| o.category == Category::System)
    else {
        return;
    };
    options.status = problem.unwrap_or("检测通过，可以在「控制 → 截图」中提取文字");
    redraw(app);
}

fn folder(owner: HWND, title: &str, current: Option<&Path>) -> Option<String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoTaskMemFree, IBindCtx, CLSCTX_INPROC_SERVER,
    };
    use windows::Win32::UI::Shell::*;
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetTitle(&HSTRING::from(title)).ok()?;
        dialog
            .SetOptions(
                dialog.GetOptions().ok()?
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .ok()?;
        if let Some(path) = current {
            let item: Result<IShellItem> =
                SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None::<&IBindCtx>);
            if let Ok(item) = item {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(owner)).ok()?;
        let raw = dialog
            .GetResult()
            .ok()?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        path
    }
}

pub(super) fn pick(owner: HWND, command: Command, paths: Option<OcrPaths>) {
    let component = command == Command::OcrComponent;
    let title = if component {
        "选择包含 onnxruntime.dll 的文件夹"
    } else {
        "选择包含 det.onnx、rec.onnx 和 dict.txt 的文件夹"
    };
    let current = paths
        .as_ref()
        .map(|p| if component { &p.component } else { &p.models });
    let Some(path) = folder(owner, title, current.map(|p| p.as_path())) else {
        return;
    };
    // The system picker runs its own message loop. Reacquire the app afterwards.
    let Some(app) = crate::app().filter(|a| a.options.as_ref().is_some_and(|o| o.hwnd == owner))
    else {
        return;
    };
    if component {
        app.cfg.ocr_dir = path;
    } else {
        app.cfg.ocr_models = path;
    }
    save(app);
    redraw(app);
}

pub(super) fn reset(app: &mut App) {
    app.cfg.ocr_dir.clear();
    app.cfg.ocr_models.clear();
    save(app);
}

fn save(app: &mut App) {
    if let Some(o) = &mut app.options {
        o.ocr.failed = None;
        o.ocr.refresh(&app.cfg);
    }
    let status = app.check_ocr();
    if let Some(options) = &mut app.options {
        options.status = status;
    }
}

#[test]
fn ocr_installed_model_prefers_selection_and_skips_missing_packs() {
    assert_eq!(installed_model(2, |_| true), Some(2));
    assert_eq!(installed_model(1, |id| id == 0), Some(0));
    assert_eq!(installed_model(0, |id| id != 0), Some(1));
    assert_eq!(installed_model(1, |_| false), None);
    assert!(!download::Estimate::default().installed());
    assert!(!download::Estimate {
        total: 10,
        added: 1,
        transfer: 1
    }
    .installed());
}

#[test]
#[ignore = "isolated NOCK_TEST_APPDATA, native Windows drawing and PP-OCRv6 Small and Tiny files"]
fn ocr_model_gates_capture_and_hotkey() {
    use crate::app::{panel_layout_tests, Act, EXP_W};
    use std::time::{Duration, Instant};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut app = App::new(HWND::default(), 1.).unwrap();
    app.options = Some(Options::new(sys::pick_monitor(0)).unwrap());
    app.page = Page::Controls;
    app.prev_page = Page::Controls;
    app.expanded = true;
    app.sw.x = EXP_W;
    app.sh.x = Page::Controls.expanded_height();
    let check = |app: &mut App, enabled| {
        app.render();
        assert_eq!(app.hits.iter().any(|h| h.act == Act::ExtractText), enabled);
        let opts = app.options.as_mut().unwrap();
        opts.category = Category::Keys;
        opts.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
        assert_eq!(
            opts.hits
                .iter()
                .any(|h| h.action == Action::Record(Shortcut::Ocr)),
            enabled
        );
        opts.category = Category::System;
        opts.scroll = f32::MAX;
        opts.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
    };
    let wait_for_local = |app: &mut App| {
        let start = Instant::now();
        while !app.cfg.ocr_ready {
            let opts = app.options.as_ref().unwrap();
            assert!(!opts.ocr.downloading());
            assert!(start.elapsed() < Duration::from_secs(10), "{}", opts.status);
            app.on_ocr_ready();
            std::thread::sleep(Duration::from_millis(5));
        }
        check(app, true);
    };
    check(&mut app, false);
    toggle(&mut app);
    check(&mut app, false);
    wait_for_local(&mut app);
    select_model(&mut app, 0);
    assert_eq!(store::load_config().ocr_model, 0);
    wait_for_local(&mut app);
    let opts = app.options.as_mut().unwrap();
    opts.ocr.failed = Some("网络连接失败");
    opts.ocr.sizes = download::Estimate {
        transfer: 10_663_910,
        added: 17_839_254,
        total: 17_839_254,
    };
    opts.paint(&app.cfg, crate::app::DEFAULT_ACCENT).unwrap();
    assert!(opts
        .hits
        .iter()
        .any(|h| h.action == Action::Run(Command::OcrManual)));
    panel_layout_tests::snapshot_gfx(
        &opts.gfx,
        "ocr-failed",
        opts.scale,
        (opts.width * opts.scale) as u32,
        (opts.height * opts.scale) as u32,
    );
    select_model(&mut app, 1);
    let paths = OcrPaths::from_config(&app.cfg).unwrap();
    app.cfg.ocr_models = paths.models.join("missing").display().to_string();
    save(&mut app);
    check(&mut app, false);
    download_or_cancel(&mut app);
    wait_for_local(&mut app);
    panel_layout_tests::snapshot(&app, "ocr-controls");
    let opts = app.options.as_ref().unwrap();
    panel_layout_tests::snapshot_gfx(
        &opts.gfx,
        "ocr-settings",
        opts.scale,
        (opts.width * opts.scale) as u32,
        (opts.height * opts.scale) as u32,
    );
    Choice::OcrLayout.apply(&mut app, 1);
    let loaded = store::load_config();
    assert!(loaded.ocr_ready);
    assert_eq!(loaded.ocr_models, app.cfg.ocr_models);
    assert_eq!(loaded.ocr_layout, 1);
    toggle(&mut app);
    check(&mut app, false);
    assert!(!store::load_config().ocr_ready);
    assert!(!store::load_config().ocr_enabled);
    toggle(&mut app);
    wait_for_local(&mut app);
    app.set_ocr_ready(false);
    resume_ocr(&mut app);
    wait_for_local(&mut app);
    toggle(&mut app);
    toggle(&mut app);
    toggle(&mut app);
    app.on_ocr_ready();
    check(&mut app, false);
}
