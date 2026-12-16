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

const TEXT_LIMIT: u64 = 65536;

/// True when the bytes start with a known image container signature.
fn image_magic(b: &[u8]) -> bool {
    if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"GIF87a")
        || b.starts_with(b"GIF89a")
        || b.starts_with(&[0x49, 0x49, 0x2A, 0x00])
        || b.starts_with(&[0x4D, 0x4D, 0x00, 0x2A])
        || b.starts_with(&[0x00, 0x00, 0x01, 0x00])
    {
        return true;
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return true;
    }
    // A BMP starts with "BM" but so can plain text; verify the DIB header size.
    if b.len() >= 18 && &b[0..2] == b"BM" {
        let dib = u32::from_le_bytes([b[14], b[15], b[16], b[17]]);
        if matches!(dib, 12 | 40 | 52 | 56 | 108 | 124) {
            return true;
        }
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        let brand = &b[8..12];
        return matches!(brand, b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" | b"avif" | b"avis");
    }
    false
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|p| if big_endian { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) })
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_utf32(bytes: &[u8], big_endian: bool) -> String {
    let mut out = String::new();
    for c in bytes.chunks_exact(4) {
        let v = if big_endian {
            u32::from_be_bytes([c[0], c[1], c[2], c[3]])
        } else {
            u32::from_le_bytes([c[0], c[1], c[2], c[3]])
        };
        out.push(char::from_u32(v).unwrap_or('\u{FFFD}'));
    }
    out
}

fn control_count(text: &str) -> (usize, usize) {
    let total = text.chars().count().max(1);
    let bad = text
        .chars()
        .filter(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{0c}' | '\u{1b}'))
        .count();
    (bad, total)
}

fn decode_utf16_no_bom(bytes: &[u8]) -> Option<String> {
    let pairs = bytes.len() / 2;
    if pairs == 0 {
        return None;
    }
    let (mut even_nul, mut odd_nul) = (0usize, 0usize);
    for (i, &b) in bytes[..pairs * 2].iter().enumerate() {
        if b == 0 {
            if i % 2 == 0 {
                even_nul += 1;
            } else {
                odd_nul += 1;
            }
        }
    }
    // Require NULs in at least half of one byte lane and almost none in the other.
    let le = odd_nul * 2 >= pairs && even_nul * 10 <= pairs;
    let be = even_nul * 2 >= pairs && odd_nul * 10 <= pairs;
    if !le && !be {
        return None;
    }
    let text = decode_utf16(&bytes[..pairs * 2], be);
    let (bad, total) = control_count(&text);
    let broken = text.chars().filter(|&c| c == '\u{FFFD}').count();
    if bad > 0 || broken * 10 > total {
        return None;
    }
    Some(text)
}

fn decode_ansi(bytes: &[u8]) -> Option<String> {
    use windows::Win32::Globalization::{GetACP, MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
    unsafe {
        let cp = GetACP();
        let n = MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if n <= 0 {
            return None;
        }
        let mut wide = vec![0u16; n as usize];
        let got = MultiByteToWideChar(cp, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut wide));
        (got > 0).then(|| String::from_utf16_lossy(&wide[..got as usize]))
    }
}

/// Decide from the bytes themselves whether a file is text, and decode it.
/// Returns None for binary data. No file extension is consulted.
fn decode_text(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        return Some(decode_utf32(&bytes[4..], false));
    }
    if bytes.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Some(decode_utf32(&bytes[4..], true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(decode_utf16(rest, false));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(decode_utf16(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(rest).into_owned());
    }
    if bytes.contains(&0) {
        return decode_utf16_no_bom(bytes);
    }
    let suspicious = bytes
        .iter()
        .filter(|&&b| b == 0x7F || (b < 0x20 && !matches!(b, 0x09 | 0x0A | 0x0D | 0x0C | 0x1B)))
        .count();
    if suspicious > 2 && suspicious * 100 > bytes.len() {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text.to_owned()),
        Err(e) if e.error_len().is_none() => {
            // The 64 KiB sample may stop in the middle of a UTF-8 character.
            Some(String::from_utf8_lossy(&bytes[..e.valid_up_to()]).into_owned())
        }
        Err(_) => decode_ansi(bytes).or_else(|| Some(String::from_utf8_lossy(bytes).into_owned())),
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
            let prefix = read_limited(p, TEXT_LIMIT);
            if let Some(bytes) = &prefix {
                if image_magic(bytes) {
                    const LIMIT: u64 = 16 * 1024 * 1024;
                    if meta.len() <= LIMIT {
                        out.image = read_image_bytes(path);
                    }
                    out.lines
                        .push("图片无法解码或超过预览限制（16 MB，6400 万像素）".into());
                    return out;
                }
                let truncated = bytes.len() as u64 > TEXT_LIMIT;
                let sample = &bytes[..bytes.len().min(TEXT_LIMIT as usize)];
                if let Some(text) = decode_text(sample) {
                    wrap(&mut out.lines, &text);
                    if truncated {
                        out.lines.push("仅显示前 64 KB".into());
                    }
                    if out.lines.is_empty() {
                        out.lines.push("空文件".into());
                    }
                    out.plain = true;
                    return out;
                }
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
    source: Option<ImageSource>,
    image: Option<ID2D1Bitmap>,
    bitmap_px: (u32, u32),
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
    #[cfg(test)]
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
        // The backing surface covers the whole monitor so any preview (text too)
        // can toggle full screen without reallocating.
        let (bw, bh) = (w, h);
        let gfx = Gfx::new(bw, bh, dpi).ok()?;
        let source = bytes.and_then(|b| gfx.image_source(b, 8192).ok());
        if data.path.is_empty() && source.is_none() {
            return None;
        }
        let original = source.as_ref().map_or((1., 1.), |s| (s.width as f32, s.height as f32));
        let icon = if source.is_none() && !data.plain && !data.path.is_empty() {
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
            full,
            source,
            image: None,
            bitmap_px: (0, 0),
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
        if v.source.is_some() && v.image.is_none() {
            return None;
        }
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
        if self.source.is_some() {
            self.refresh_image();
        }
    }
    /// Re-create the bitmap at the destination's exact device-pixel size using
    /// the high-quality WIC filter, and snap the destination to whole pixels.
    fn refresh_image(&mut self) {
        let Some(source) = self.source.as_ref() else { return; };
        let dpi = self.dpi;
        let tw = ((self.dest.w * dpi).round() as u32).max(1);
        let th = ((self.dest.h * dpi).round() as u32).max(1);
        if self.image.is_none() || self.bitmap_px != (tw, th) {
            let Ok(bitmap) = self.gfx.image_bitmap(source, tw, th) else { return; };
            self.image = Some(bitmap);
            self.bitmap_px = (tw, th);
        }
        self.dest.w = tw as f32 / dpi;
        self.dest.h = th as f32 / dpi;
        self.dest.x = (self.dest.x * dpi).round() / dpi;
        self.dest.y = (self.dest.y * dpi).round() / dpi;
    }
    /// Destination snapped to whole device pixels; the bitmap is already at
    /// that exact pixel size, so it is drawn 1:1 with no extra resampling.
    fn pixel_dest(&self) -> Rect {
        let dpi = self.dpi;
        Rect::new(
            (self.dest.x * dpi).round() / dpi,
            (self.dest.y * dpi).round() / dpi,
            self.bitmap_px.0 as f32 / dpi,
            self.bitmap_px.1 as f32 / dpi,
        )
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
        // Fixed width for every preview type so navigation buttons never shift
        // when stepping between images and text/files.
        Rect::new((w - 372.) / 2., h - 65., 372., 44.)
    }
    fn buttons(&self) -> Vec<(Action, Rect, char)> {
        use Action::*;
        let r = self.bar();
        let button = |a, x, g| (a, Rect::new(r.x + x, r.y + 5., 34., 34.), g);
        let mut b = vec![
            button(Step(-1), 6., '\u{e76b}'),
            button(Step(1), 124., '\u{e76c}'),
        ];
        if self.image.is_some() {
            b.extend([
                button(Zoom(-1), 166., '\u{e738}'),
                button(Zoom(1), 260., '\u{e710}'),
            ]);
        }
        b.push(button(Full, 296., if self.full { '\u{e73f}' } else { '\u{e740}' }));
        b.push(button(Close, r.w - 40., '\u{e711}'));
        b
    }
    fn rows(&self) -> usize {
        let h = if self.full && self.image.is_none() {
            self.dims().1.min(564.)
        } else {
            self.dims().1
        };
        ((h - 168.) / 22.) as usize
    }
    fn paint(&self) -> Result<()> {
        let g = &self.gfx;
        let f = &g.fonts;
        let (w, h) = self.dims();
        let (pw, ph) = self.size;
        let full_image = self.full && self.image.is_some();
        let radius = if full_image { 0. } else { 16. };
        g.begin(pw, ph)?;
        if let Some(image) = &self.image {
            let frame = Rect::new(0., 0., w, h);
            let dest = self.pixel_dest();
            let bg = Color::rgb(13, 13, 13);
            if radius > 0. {
                // Background and image share one antialiased rounded mask so the
                // corners have a single clean edge.
                g.clipped_rrect(frame, radius, || {
                    g.fill_rrect(frame, 0., bg);
                    g.draw_bitmap(image, dest, 0., 1.);
                });
            } else {
                g.fill_rrect(frame, 0., bg);
                g.clipped(frame, || g.draw_bitmap(image, dest, 0., 1.));
            }
        } else {
            g.fill_rrect(Rect::new(0., 0., w, h), radius, BG);
            // In full screen the text/info block keeps its compact window size
            // and is centered; the toolbar stays anchored at the bottom.
            let (bx, by, cw, ch) = if self.full {
                let (cw, ch) = (w.min(800.), h.min(564.));
                ((w - cw) / 2., (h - ch) / 2., cw, ch)
            } else {
                (0., 0., w, h)
            };
            let x = if let Some(icon) = &self.icon {
                g.draw_bitmap(icon, Rect::new(bx + 22., by + 16., 40., 40.), 0., 1.);
                76.
            } else {
                24.
            };
            g.text(
                &self.title,
                Rect::new(bx + x, by + 12., cw - x - 22., 26.),
                &f.title,
                LIGHT,
                Align::Left,
            );
            g.text(
                &self.info,
                Rect::new(bx + x, by + 38., cw - x - 22., 21.),
                &f.small,
                MUTED,
                Align::Left,
            );
            let area = Rect::new(bx + 16., by + 70., cw - 32., ch - 148.);
            g.fill_rrect(area, 10., Color::white(0.047));
            let rows = self.rows();
            for (i, line) in self.lines.iter().skip(self.line).take(rows).enumerate() {
                g.text(
                    line,
                    Rect::new(bx + 30., by + 80. + i as f32 * 22., cw - 64., 22.),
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
                    &format!("{:.0}%", self.bitmap_px.0 as f32 / self.original.0 * 100.),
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
        self.full = !self.full;
        self.layout();
        self.wake();
        let _ = self.paint();
    }
    fn magnify(&mut self, x: f32, y: f32, factor: Option<f32>) {
        let (w, h) = self.dims();
        let fit = image_rect(w, h, self.original.0, self.original.1);
        let actual = self.original.0 / self.dpi;
        let width = match factor {
            None if (self.bitmap_px.0 as f32 - self.original.0).abs() < 1.0 => {
                self.dest = fit;
                self.refresh_image();
                return;
            }
            None => actual,
            Some(k) => {
                (self.dest.w * k).clamp((actual * 0.05).min(fit.w), (actual * 16.).max(fit.w * 2.))
            }
        };
        self.dest = zoom(self.dest, x, y, width / self.dest.w, w, h);
        self.refresh_image();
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
    fn text_detection_uses_content_and_handles_common_encodings() {
        assert_eq!(decode_text(b"hello\r\nworld").as_deref(), Some("hello\r\nworld"));
        assert_eq!(decode_text(b"\xEF\xBB\xBFhello").as_deref(), Some("hello"));
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert_eq!(decode_text(&[0xFE, 0xFF, 0, b'h', 0, b'i']).as_deref(), Some("hi"));
        assert!(decode_text(&[0x00, 0x01, 0x02, 0x03, 0x04, 0x05]).is_none());
        assert!(decode_text(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0]).is_none());
        // Legacy ANSI/GBK text decodes through the active code page.
        assert!(decode_text(&[0xD6, 0xD0, 0xCE, 0xC4]).is_some());
        assert!(!image_magic(b"BMW owners manual"));
        let mut bmp = vec![0u8; 20];
        bmp[0] = b'B';
        bmp[1] = b'M';
        bmp[14] = 0x28;
        assert!(image_magic(&bmp));
    }

    #[test]
    fn file_preview_ignores_misleading_extensions() {
        let dir = std::env::temp_dir().join(format!("nock-preview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let plain = dir.join("notes");
        std::fs::write(&plain, "无扩展名的文本\n第二行").unwrap();
        let binary = dir.join("fake.txt");
        std::fs::write(&binary, [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap();
        let text_image = dir.join("fake.png");
        std::fs::write(&text_image, "其实是文本").unwrap();
        let pic = dir.join("picture");
        std::fs::copy("assets/icon256.png", &pic).unwrap();
        let read = |p: &std::path::Path| FileData::read(p.to_string_lossy().as_ref());
        let notes = read(&plain);
        assert!(notes.plain && notes.lines[0] == "无扩展名的文本");
        let fake = read(&binary);
        assert!(!fake.plain && fake.lines == vec![binary.to_string_lossy().into_owned()]);
        let renamed = read(&text_image);
        assert!(renamed.plain && renamed.lines[0] == "其实是文本");
        let picture = read(&pic);
        assert!(!picture.plain && picture.image.is_some());
        let _ = std::fs::remove_dir_all(&dir);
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
