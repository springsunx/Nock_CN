//! One non-activating viewer for panel and Shell selections.
use super::*;
use std::io::Read;

pub(super) const WM_VIEW_INPUT: u32 = WM_APP + 40;
const BG: Color = Color::rgb(25, 24, 22);
const MUTED: Color = Color::rgb(191, 188, 180);
const LIGHT: Color = Color::rgb(246, 244, 239);
const GOLD: Color = Color::rgb(240, 211, 137);
const IDLE: usize = 1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Step(i32),
    Zoom(i32),
    Full,
    Close,
}

fn image_rect(w: f32, h: f32, iw: f32, ih: f32) -> Rect {
    let scale = (w / iw).min(h / ih);
    Rect::new(
        (w - iw * scale) / 2.,
        (h - ih * scale) / 2.,
        iw * scale,
        ih * scale,
    )
}
fn constrain(mut r: Rect, w: f32, h: f32) -> Rect {
    r.x = if r.w <= w {
        (w - r.w) / 2.
    } else {
        r.x.clamp(w - r.w, 0.)
    };
    r.y = if r.h <= h {
        (h - r.h) / 2.
    } else {
        r.y.clamp(h - r.h, 0.)
    };
    r
}
fn zoom(r: Rect, x: f32, y: f32, k: f32, w: f32, h: f32) -> Rect {
    constrain(
        Rect::new(x - (x - r.x) * k, y - (y - r.y) * k, r.w * k, r.h * k),
        w,
        h,
    )
}
pub(super) fn read_image_bytes(path: &str) -> Option<Vec<u8>> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    read_limited(Path::new(path), LIMIT).filter(|v| v.len() <= LIMIT as usize)
}
fn read_limited(p: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = vec![];
    std::fs::File::open(p)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}
fn wrap(lines: &mut Vec<String>, text: &str) {
    for line in text.lines() {
        let mut chunk = String::new();
        let mut width = 0;
        for c in line.chars() {
            let n = if c == '\t' {
                4
            } else if c.is_ascii() {
                1
            } else {
                2
            };
            if width + n > 80 {
                lines.push(std::mem::take(&mut chunk));
                width = 0;
            }
            if c == '\t' {
                chunk.push_str("    ")
            } else {
                chunk.push(c)
            }
            width += n;
        }
        lines.push(chunk);
    }
}

#[derive(Default)]
pub(super) struct FileData {
    pub path: String,
    title: String,
    info: String,
    image: Option<Vec<u8>>,
    lines: Vec<String>,
    plain: bool,
}
impl FileData {
    pub fn read(path: &str) -> Self {
        let p = Path::new(path);
        let mut out = Self {
            path: path.into(),
            title: p
                .file_name()
                .map_or_else(|| path.to_owned(), |s| s.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let Some(meta) = p.metadata().ok() else {
            out.info = "路径失效或暂时不可访问".into();
            wrap(&mut out.lines, path);
            return out;
        };
        let info = crate::extras::file_info(path);
        out.info = info
            .strip_suffix(path)
            .unwrap_or(&info)
            .trim_end_matches(" · ")
            .to_owned();
        if meta.is_dir() {
            wrap(&mut out.lines, path);
            out.lines.push(String::new());
            match std::fs::read_dir(p) {
                Ok(entries) => {
                    for (index, e) in entries.take(201).flatten().enumerate() {
                        if index == 200 {
                            out.lines.push("仅显示前 200 项".into());
                            break;
                        }
                        let prefix = if e.file_type().is_ok_and(|t| t.is_dir()) {
                            "▸  "
                        } else {
                            "    "
                        };
                        out.lines
                            .push(format!("{prefix}{}", e.file_name().to_string_lossy()));
                    }
                    if out.lines.last().is_some_and(String::is_empty) {
                        out.lines.push("空文件夹".into());
                    }
                }
                Err(_) => out.lines.push("无法读取目录".into()),
            }
        } else if meta.is_file() {
            match crate::extras::extension(path).as_str() {
                "jpg" | "jpeg" | "png" | "bmp" | "gif" | "ico" | "webp" | "tiff" | "tif"
                | "heic" | "avif" => {
                    const LIMIT: u64 = 16 * 1024 * 1024;
                    if meta.len() <= LIMIT {
                        out.image = read_image_bytes(path);
                    }
                    out.lines
                        .push("图片无法解码或超过预览限制（16 MB，6400 万像素）".into());
                }
                "txt" | "md" | "log" | "json" | "ini" | "xml" | "csv" | "html" | "rs" | "py"
                | "js" | "css" | "toml" | "yaml" | "yml" | "ts" | "sql" | "srt" | "c" | "cpp"
                | "h" | "go" | "java" | "ps1" | "sh" | "bat" | "conf" => {
                    if let Some(bytes) = read_limited(p, 65536) {
                        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(65536)]);
                        wrap(&mut out.lines, text.trim_start_matches('\u{feff}'));
                        if bytes.len() > 65536 {
                            out.lines.push("仅显示前 64 KB".into());
                        }
                        if out.lines.is_empty() {
                            out.lines.push("空文件".into());
                        }
                        out.plain = true;
                        return out;
                    }
                    out.lines.push("无法读取文本".into());
                }
                _ => {}
            }
            wrap(&mut out.lines, path);
        }
        out
    }
}

pub(super) struct Viewer {
    pub hwnd: HWND,
    gfx: Gfx,
    pub monitor: RECT,
    pub path: String,
    title: String,
    info: String,
    pub lines: Vec<String>,
    line: usize,
    icon: Option<ID2D1Bitmap>,
    image: Option<ID2D1Bitmap>,
    original: (f32, f32),
    dest: Rect,
    pub full: bool,
    pub position: (usize, usize),
    size: (i32, i32),
    dpi: f32,
    origin: (i32, i32),
    hover: Option<Action>,
    pressed: Option<Action>,
    pan: Option<(f32, f32)>,
    visible: bool,
}
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

// Route input through the owner's queue. No borrowed App pointer in a second
// window procedure, even during synchronous capture/visibility changes.
unsafe extern "system" fn viewer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            SetCapture(hwnd);
        }
        WM_LBUTTONUP => {
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
        WM_MOUSEMOVE | WM_MOUSEWHEEL | WM_LBUTTONDBLCLK | WM_RBUTTONUP | WM_CLOSE | WM_TIMER => {}
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
        if matches!(msg, WM_CLOSE | WM_RBUTTONUP) {
            let _ = PostMessageW(
                Some(owner),
                WM_PREVIEW_CLOSE,
                WPARAM(hwnd.0 as usize),
                LPARAM(0),
            );
        } else {
            let mut at = POINT {
                x: crate::lo(lp),
                y: crate::hi(lp),
            };
            if msg == WM_MOUSEWHEEL {
                let _ = ScreenToClient(hwnd, &mut at);
            }
            if msg == WM_TIMER {
                let _ = KillTimer(Some(hwnd), IDLE);
            }
            let packed = msg as u64
                | (wp.0 as u64 & 0xffff0000)
                | ((at.x as u16 as u64) << 32)
                | ((at.y as u16 as u64) << 48);
            let _ = PostMessageW(
                Some(owner),
                WM_VIEW_INPUT,
                WPARAM(hwnd.0 as usize),
                LPARAM(packed as isize),
            );
        }
    }
    LRESULT(0)
}

impl Viewer {
    pub fn has_image(&self) -> bool {
        self.image.is_some()
    }
    pub fn file(
        owner: HWND,
        monitor: RECT,
        path: &str,
        full: bool,
        pos: (usize, usize),
    ) -> Option<Self> {
        Self::from_file(owner, monitor, FileData::read(path), full, pos)
    }
    pub fn picture(
        owner: HWND,
        monitor: RECT,
        bytes: &[u8],
        full: bool,
        pos: (usize, usize),
    ) -> Option<Self> {
        let data = FileData {
            title: "剪贴板图片".into(),
            ..Default::default()
        };
        Self::new(owner, monitor, data, Some(bytes), full, pos)
    }
    pub fn from_file(
        owner: HWND,
        monitor: RECT,
        mut data: FileData,
        full: bool,
        pos: (usize, usize),
    ) -> Option<Self> {
        let bytes = data.image.take();
        Self::new(owner, monitor, data, bytes.as_deref(), full, pos)
    }
    fn new(
        owner: HWND,
        monitor: RECT,
        data: FileData,
        bytes: Option<&[u8]>,
        full: bool,
        pos: (usize, usize),
    ) -> Option<Self> {
        let (w, h) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let mon = unsafe { MonitorFromRect(&monitor, MONITOR_DEFAULTTONEAREST) };
        let dpi = sys::scale_of(mon).min(w as f32 / 420.).min(h as f32 / 260.);
        let (bw, bh) = if bytes.is_some() {
            (w, h)
        } else {
            (w.min((800. * dpi) as i32), h.min((564. * dpi) as i32))
        };
        let gfx = Gfx::new(bw, bh, dpi).ok()?;
        let bitmap = bytes.and_then(|b| gfx.preview_bitmap(b, 4096).ok());
        if data.path.is_empty() && bitmap.is_none() {
            return None;
        }
        let (image, original) = match bitmap {
            Some((i, x, y)) => (Some(i), (x as f32, y as f32)),
            None => (None, (1., 1.)),
        };
        let icon = if image.is_none() && !data.plain && !data.path.is_empty() {
            sys::file_icon(Path::new(&data.path)).and_then(|ico| {
                let bitmap = gfx.bitmap_from_hicon(ico).ok();
                unsafe {
                    let _ = DestroyIcon(ico);
                }
                bitmap
            })
        } else {
            None
        };
        let hwnd = unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                .ok()?
                .into();
            let class = w!("NockShelfImage");
            let wc = WNDCLASSW {
                hInstance: instance,
                style: CS_DBLCLKS,
                lpszClassName: class,
                lpfnWndProc: Some(viewer_proc),
                hCursor: LoadCursorW(None, IDC_ARROW).ok()?,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return None;
            }
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                w!(""),
                WS_POPUP,
                monitor.left,
                monitor.top,
                bw,
                bh,
                Some(owner),
                None,
                Some(instance),
                None,
            )
            .ok()?
        };
        let mut v = Self {
            hwnd,
            gfx,
            monitor,
            path: data.path,
            title: data.title,
            info: data.info,
            lines: data.lines,
            line: 0,
            icon,
            full: full && image.is_some(),
            image,
            original,
            dest: Rect::new(0., 0., 1., 1.),
            position: pos,
            size: (bw, bh),
            dpi,
            origin: (0, 0),
            hover: None,
            pressed: None,
            pan: None,
            visible: true,
        };
        v.layout();
        v.paint().ok()?;
        if !owner.is_invalid() && !cfg!(test) {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        v.wake();
        Some(v)
    }
    fn dims(&self) -> (f32, f32) {
        (self.size.0 as f32 / self.dpi, self.size.1 as f32 / self.dpi)
    }
    fn layout(&mut self) {
        let (w, h) = (
            self.monitor.right - self.monitor.left,
            self.monitor.bottom - self.monitor.top,
        );
        self.size = if self.full {
            (w, h)
        } else {
            (
                w.min((800. * self.dpi) as i32),
                h.min((564. * self.dpi) as i32),
            )
        };
        self.origin = (
            self.monitor.left + (w - self.size.0) / 2,
            self.monitor.top + (h - self.size.1) / 2,
        );
        let (w, h) = self.dims();
        self.dest = image_rect(w, h, self.original.0, self.original.1);
    }
    fn wake(&mut self) {
        self.visible = true;
        if self.image.is_some() {
            unsafe {
                SetTimer(Some(self.hwnd), IDLE, 2000, None);
            }
        }
    }
    fn bar(&self) -> Rect {
        let (w, h) = self.dims();
        let width = if self.image.is_some() { 372. } else { 216. };
        Rect::new((w - width) / 2., h - 65., width, 44.)
    }
    fn buttons(&self) -> Vec<(Action, Rect, char)> {
        use Action::*;
        let r = self.bar();
        let button = |a, x, g| (a, Rect::new(r.x + x, r.y + 5., 34., 34.), g);
        let mut b = vec![
            button(Step(-1), 6., '\u{e76b}'),
            button(Step(1), 124., '\u{e76c}'),
            button(Close, r.w - 40., '\u{e711}'),
        ];
        if self.image.is_some() {
            b.extend([
                button(Zoom(-1), 166., '\u{e738}'),
                button(Zoom(1), 260., '\u{e710}'),
                button(Full, 296., if self.full { '\u{e73f}' } else { '\u{e740}' }),
            ]);
        }
        b
    }
    fn rows(&self) -> usize {
        ((self.dims().1 - 168.) / 22.) as usize
    }
    fn paint(&self) -> Result<()> {
        let g = &self.gfx;
        let f = &g.fonts;
        let (w, h) = self.dims();
        let (pw, ph) = self.size;
        g.begin(pw, ph)?;
        g.fill_rrect(
            Rect::new(0., 0., w, h),
            if self.full { 0. } else { 16. },
            if self.image.is_some() {
                Color::rgb(13, 13, 13)
            } else {
                BG
            },
        );
        if let Some(image) = &self.image {
            g.clipped(Rect::new(0., 0., w, h), || {
                g.draw_bitmap(image, self.dest, 0., 1.)
            });
        } else {
            let x = if let Some(icon) = &self.icon {
                g.draw_bitmap(icon, Rect::new(22., 16., 40., 40.), 0., 1.);
                76.
            } else {
                24.
            };
            g.text(
                &self.title,
                Rect::new(x, 12., w - x - 22., 26.),
                &f.title,
                LIGHT,
                Align::Left,
            );
            g.text(
                &self.info,
                Rect::new(x, 38., w - x - 22., 21.),
                &f.small,
                MUTED,
                Align::Left,
            );
            let area = Rect::new(16., 70., w - 32., h - 148.);
            g.fill_rrect(area, 10., Color::white(0.047));
            let rows = self.rows();
            for (i, line) in self.lines.iter().skip(self.line).take(rows).enumerate() {
                g.text(
                    line,
                    Rect::new(30., 80. + i as f32 * 22., w - 64., 22.),
                    &f.body,
                    LIGHT,
                    Align::Left,
                );
            }
            if self.lines.len() > rows {
                let height = (area.h * rows as f32 / self.lines.len() as f32).max(16.);
                let y = area.y
                    + (area.h - height) * self.line as f32 / (self.lines.len() - rows) as f32;
                g.fill_rrect(Rect::new(area.x + area.w - 5., y, 3., height), 1.5, MUTED);
            }
        }
        if self.visible {
            let r = self.bar();
            g.fill_rrect(r, 22., Color(0.12, 0.115, 0.103, 0.96));
            g.stroke_rrect(r, 22., Color::white(0.14), 1.);
            let (index, total) = self.position;
            g.text(
                &format!("{index} / {total}"),
                Rect::new(r.x + 39., r.y, 86., r.h),
                &f.small,
                LIGHT,
                Align::Center,
            );
            if self.image.is_some() {
                g.text(
                    &format!("{:.0}%", self.dest.w * self.dpi / self.original.0 * 100.),
                    Rect::new(r.x + 200., r.y, 60., r.h),
                    &f.small,
                    GOLD,
                    Align::Center,
                );
                let label = format!(
                    "{}    {} × {}",
                    self.title, self.original.0, self.original.1
                );
                let length = (g.text_width(&label, &f.small) + 28.).min(w - 40.);
                let name = Rect::new((w - length) / 2., r.y - 37., length, 29.);
                g.fill_rrect(name, 14., Color(0., 0., 0., 0.72));
                g.text(
                    &label,
                    Rect::new(name.x + 10., name.y, name.w - 20., name.h),
                    &f.small,
                    LIGHT,
                    Align::Center,
                );
            }
            for (a, b, glyph) in self.buttons() {
                let enabled = !matches!(a,Action::Step(d) if (d<0&&index<=1)||(d>0&&index>=total));
                if self.hover == Some(a) && enabled {
                    g.fill_rrect(b, 17., Color::white(0.13));
                }
                g.icon(
                    glyph,
                    b,
                    &f.icon14,
                    if enabled { LIGHT } else { Color::white(0.26) },
                );
            }
        }
        g.end()?;
        g.present(self.hwnd, self.origin.0, self.origin.1, pw, ph)
    }

    pub fn toggle_full(&mut self) {
        if self.image.is_some() {
            self.full = !self.full;
            self.layout();
            self.wake();
            let _ = self.paint();
        }
    }
    fn magnify(&mut self, x: f32, y: f32, factor: Option<f32>) {
        let (w, h) = self.dims();
        let fit = image_rect(w, h, self.original.0, self.original.1);
        let actual = self.original.0 / self.dpi;
        let width = match factor {
            None if (self.dest.w - actual).abs() < 0.1 => {
                self.dest = fit;
                return;
            }
            None => actual,
            Some(k) => {
                (self.dest.w * k).clamp((actual * 0.05).min(fit.w), (actual * 16.).max(fit.w * 2.))
            }
        };
        self.dest = zoom(self.dest, x, y, width / self.dest.w, w, h);
    }
    pub fn input(&mut self, packed: isize) -> Option<Action> {
        let packed = packed as u64;
        let msg = packed as u16 as u32;
        let x = (packed >> 32) as i16 as f32 / self.dpi;
        let y = (packed >> 48) as i16 as f32 / self.dpi;
        let (w, h) = self.dims();
        if msg == WM_TIMER {
            if self.pan.is_none() && self.pressed.is_none() && self.hover.is_none() {
                self.visible = false;
                let _ = self.paint();
            }
            return None;
        }
        let was_visible = self.visible;
        self.wake();
        let old = self.hover;
        self.hover = self
            .buttons()
            .into_iter()
            .find(|(_, r, _)| r.contains(x, y))
            .map(|b| b.0);
        match msg {
            WM_MOUSEMOVE => {
                if let Some((ox, oy)) = self.pan {
                    if unsafe { GetCapture() } != self.hwnd {
                        self.pan = None;
                    } else {
                        self.dest.x += x - ox;
                        self.dest.y += y - oy;
                        self.dest = constrain(self.dest, w, h);
                        self.pan = Some((x, y));
                    }
                } else if old == self.hover && was_visible {
                    return None;
                }
            }
            WM_MOUSEWHEEL => {
                let delta = (packed >> 16) as i16;
                if self.image.is_some() {
                    self.magnify(x, y, Some(1.15f32.powf(delta as f32 / 120.)));
                } else {
                    self.line = self
                        .line
                        .saturating_add_signed(-3 * delta.signum() as isize)
                        .min(self.lines.len().saturating_sub(self.rows()));
                }
            }
            WM_LBUTTONDOWN => {
                self.pressed = self.hover;
                if self.hover.is_none() && self.image.is_some() && !self.bar().contains(x, y) {
                    self.pan = Some((x, y));
                }
            }
            WM_LBUTTONDBLCLK if self.image.is_some() && !self.bar().contains(x, y) => {
                self.magnify(x, y, None)
            }
            WM_LBUTTONUP => {
                self.pan = None;
                if let Some(a) = self.pressed.take().filter(|a| Some(*a) == self.hover) {
                    match a {
                        Action::Zoom(d) => self.magnify(w / 2., h / 2., Some(1.2f32.powi(d))),
                        Action::Full => {
                            self.toggle_full();
                            return None;
                        }
                        _ => return Some(a),
                    }
                }
            }
            _ => {}
        }
        let _ = self.paint();
        None
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Uses a hidden Windows owner to verify the image overlay and native mouse messages"]
    fn preview_window_dismisses_with_right_button() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("Static"),
                w!(""),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let bounds = RECT {
                left: 0,
                top: 0,
                right: 960,
                bottom: 540,
            };
            let mut window =
                Viewer::file(owner, bounds, "assets/icon256.png", true, (1, 2)).unwrap();
            if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
                let (_, _, buf) = window.gfx.snapshot();
                std::fs::write(PathBuf::from(dir).join("preview960.raw"), buf).unwrap();
            }
            let hwnd = window.hwnd;
            let mut actual = RECT::default();
            GetWindowRect(hwnd, &mut actual).unwrap();
            assert_eq!(actual, bounds);
            assert!(!IsWindowVisible(hwnd).as_bool());
            assert_eq!(GetWindow(hwnd, GW_OWNER).unwrap(), owner);
            let mouse = |v: &mut Viewer, msg: u32, x: i32, y: i32, delta: i32| {
                let wp = WPARAM((delta as u16 as usize) << 16);
                let lp = LPARAM((x as isize) | ((y as isize) << 16));
                SendMessageW(hwnd, msg, Some(wp), Some(lp));
                let mut event = MSG::default();
                assert!(PeekMessageW(
                    &mut event,
                    Some(owner),
                    WM_VIEW_INPUT,
                    WM_VIEW_INPUT,
                    PM_REMOVE
                )
                .as_bool());
                v.input(event.lParam.0)
            };
            let fit = window.dest;
            mouse(&mut window, WM_MOUSEWHEEL, 480, 270, 120);
            assert!(window.dest.h > fit.h);
            let before = window.dest;
            mouse(&mut window, WM_LBUTTONDOWN, 480, 270, 0);
            mouse(&mut window, WM_MOUSEMOVE, 480, 290, 0);
            mouse(&mut window, WM_LBUTTONUP, 480, 290, 0);
            assert!(window.dest.y > before.y);
            mouse(&mut window, WM_LBUTTONDBLCLK, 480, 270, 0);
            assert_eq!(window.dest.w * window.dpi, window.original.0);
            mouse(&mut window, WM_LBUTTONDBLCLK, 480, 270, 0);
            assert_eq!(window.dest, fit);
            window.input(WM_TIMER as isize);
            assert!(!window.visible);
            mouse(&mut window, WM_MOUSEMOVE, 300, 270, 0);
            assert!(window.visible);
            let next = window
                .buttons()
                .into_iter()
                .find(|b| b.0 == Action::Step(1))
                .unwrap()
                .1;
            let (x, y) = (
                (next.cx() * window.dpi) as i32,
                (next.cy() * window.dpi) as i32,
            );
            mouse(&mut window, WM_LBUTTONDOWN, x, y, 0);
            assert_eq!(
                mouse(&mut window, WM_LBUTTONUP, x, y, 0),
                Some(Action::Step(1))
            );
            SendMessageW(hwnd, WM_RBUTTONUP, None, None);
            let mut msg = MSG::default();
            assert!(PeekMessageW(
                &mut msg,
                Some(owner),
                WM_PREVIEW_CLOSE,
                WM_PREVIEW_CLOSE,
                PM_REMOVE
            )
            .as_bool());
            assert_eq!(msg.wParam.0, hwnd.0 as usize);
            drop(window);
            assert!(!IsWindow(Some(hwnd)).as_bool());
            DestroyWindow(owner).unwrap();
        }
    }

    #[test]
    fn zoom_keeps_cursor_anchor_and_clamps_pan() {
        let r = Rect::new(0., 0., 960., 540.);
        assert_eq!(
            zoom(r, 320., 90., 2., 960., 540.),
            Rect::new(-320., -90., 1920., 1080.)
        );
        assert_eq!(
            constrain(Rect::new(-800., 30., 1300., 400.), 960., 540.),
            Rect::new(-340., 70., 1300., 400.)
        );
    }
    #[test]
    fn fullscreen_fit_preserves_aspect_and_centers() {
        let portrait = image_rect(1920., 1080., 1000., 2000.);
        assert_eq!(
            (portrait.x, portrait.y, portrait.w, portrait.h),
            (690., 0., 540., 1080.)
        );
        let wide = image_rect(1080., 1920., 800., 400.);
        assert_eq!((wide.x, wide.y, wide.w, wide.h), (0., 690., 1080., 540.));
    }
}
