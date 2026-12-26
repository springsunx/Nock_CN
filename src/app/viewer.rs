//! One non-activating viewer for panel and Shell selections.
use super::*;
use std::io::Read;
use super::image_ops::{self, Key as ImageKey, Orientation};
#[cfg(test)]
#[path = "image_ops_viewer_tests.rs"]
mod image_ops_tests;
#[cfg(all(test,feature = "psd-preview"))]
#[path = "psd/viewer_tests.rs"]
mod psd_tests;

pub(super) const WM_VIEW_INPUT: u32 = WM_APP + 40;
const BG: Color = Color::rgb(25, 24, 22);
const MUTED: Color = Color::rgb(191, 188, 180);
const LIGHT: Color = Color::rgb(246, 244, 239);
const GOLD: Color = Color::rgb(240, 211, 137);
const IDLE: usize = 1;
/// Polls the background PDF page render until it finishes.
const RENDER: usize = 2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Step(i32),
    Page(i32),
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

/// Grab width around the window border, in logical pixels.
const EDGE: f32 = 6.;
/// Smallest user-chosen compact window, in logical pixels.
const MIN_W: f32 = 420.;
const MIN_H: f32 = 280.;

fn monitor_size(m: RECT) -> (i32, i32) {
    (m.right - m.left, m.bottom - m.top)
}

/// Effective viewer scale on a monitor: its DPI, limited so the minimum
/// compact window still fits on very small displays.
fn viewer_dpi(mon: RECT) -> f32 {
    let (w, h) = monitor_size(mon);
    if w <= 0 || h <= 0 { return 1.0; }
    let hm = unsafe { MonitorFromRect(&mon, MONITOR_DEFAULTTONEAREST) };
    sys::scale_of(hm).min(w as f32 / 420.).min(h as f32 / 260.)
}

/// Border edges under a logical point: bit 1 left, 2 right, 4 top, 8 bottom.
fn edge_zone(w: f32, h: f32, x: f32, y: f32) -> u8 {
    let mut e = 0;
    if x <= EDGE {
        e |= 1;
    } else if x >= w - EDGE {
        e |= 2;
    }
    if y <= EDGE {
        e |= 4;
    } else if y >= h - EDGE {
        e |= 8;
    }
    e
}

fn clamp_compact(
    mon: RECT,
    dpi: f32,
    compact: (i32, i32),
    place: (i32, i32),
) -> ((i32, i32), (i32, i32)) {
    let (mw, mh) = monitor_size(mon);
    let min_w = ((MIN_W * dpi) as i32).min(mw);
    let min_h = ((MIN_H * dpi) as i32).min(mh);
    let w = compact.0.clamp(min_w, mw);
    let h = compact.1.clamp(min_h, mh);
    (
        (w, h),
        (
            place.0.clamp(mon.left, (mon.right - w).max(mon.left)),
            place.1.clamp(mon.top, (mon.bottom - h).max(mon.top)),
        ),
    )
}

/// Compact rect `(x, y, w, h)` after dragging a window by `(dx, dy)`.
#[cfg(test)]
fn move_rect(mon: RECT, start: (i32, i32, i32, i32), dx: i32, dy: i32) -> (i32, i32, i32, i32) {
    let (x, y, w, h) = start;
    (
        (x + dx).clamp(mon.left, (mon.right - w).max(mon.left)),
        (y + dy).clamp(mon.top, (mon.bottom - h).max(mon.top)),
        w,
        h,
    )
}

/// Compact rect `(x, y, w, h)` after dragging border `edges` by `(dx, dy)`.
fn resize_rect(
    mon: RECT,
    dpi: f32,
    start: (i32, i32, i32, i32),
    edges: u8,
    dx: i32,
    dy: i32,
) -> (i32, i32, i32, i32) {
    let (mw, mh) = monitor_size(mon);
    let min_w = ((MIN_W * dpi) as i32).min(mw);
    let min_h = ((MIN_H * dpi) as i32).min(mh);
    let (sx, sy, sw, sh) = start;
    let (mut x0, mut y0) = (sx, sy);
    let (mut x1, mut y1) = (sx + sw, sy + sh);
    if edges & 1 != 0 {
        x0 = (sx + dx).clamp(mon.left, (x1 - min_w).max(mon.left));
    }
    if edges & 2 != 0 {
        x1 = (sx + sw + dx).clamp((x0 + min_w).min(mon.right), mon.right);
    }
    if edges & 4 != 0 {
        y0 = (sy + dy).clamp(mon.top, (y1 - min_h).max(mon.top));
    }
    if edges & 8 != 0 {
        y1 = (sy + sh + dy).clamp((y0 + min_h).min(mon.bottom), mon.bottom);
    }
    (x0, y0, x1 - x0, y1 - y0)
}

/// An in-progress window drag: `edges == 0` moves the window, otherwise it
/// resizes the border bits (1 left, 2 right, 4 top, 8 bottom).
#[derive(Clone, Copy)]
struct Drag {
    edges: u8,
    start: (i32, i32),
    rect: (i32, i32, i32, i32),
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

/// True when the bytes carry a PDF header (the spec allows leading junk before `%PDF-`).
fn pdf_magic(b: &[u8]) -> bool {
    let head = &b[..b.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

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
pub(crate) fn decode_text(bytes: &[u8]) -> Option<String> {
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
pub(crate) struct FileData {
    pub path: String,
    pub(crate) title: String,
    pub(crate) info: String,
    pub(crate) image: Option<Vec<u8>>,
    pub(crate) raster: Option<crate::gfx::Raster>,
    #[cfg(feature = "psd-preview")]
    pub(crate) psd: Option<Arc<super::psd::Document>>,
    /// Original dimensions, shared by the caption, 100% view and copy output.
    pub(crate) display_dimensions: Option<(u32, u32)>,
    pub(crate) icon_pixels: Option<crate::gfx::Raster>,
    pub(crate) document: Option<super::pdf::Pdf>,
    pub(crate) loading: bool,
    pub(crate) pdf: bool,
    pub(crate) lines: Vec<String>,
    pub(crate) plain: bool,
}
impl FileData {
    pub(crate) fn loading(path: &str) -> Self {
        Self { path: path.into(), title: Path::new(path).file_name().map_or_else(|| "预览".into(), |s| s.to_string_lossy().into_owned()), lines: vec!["正在读取…".into()], plain: true, loading: true, ..Default::default() }
    }
    #[cfg(any(test, feature = "preview-probe"))]
    pub(crate) fn read(path: &str) -> Self {
        Self::read_cancellable(path,||false)
    }
    pub(crate) fn read_cancellable(path:&str,cancelled:impl Fn()->bool)->Self {
        let mut data = Self::read_raw(path,&cancelled);
        if cancelled() {return data;}
        data.prepare();
        data
    }
    pub(crate) fn prepare(&mut self) {
        if self.pdf { self.document = super::pdf::Pdf::open(&self.path); }
        if let Some(bytes) = &self.image {
            self.raster = crate::icon_work::decode_original(bytes);
            if self.display_dimensions.is_none() {
                self.display_dimensions = self.raster.as_ref().map(|r| (r.width, r.height));
            }
            if self.raster.is_none() {
                self.lines = vec!["图片无法预览（可能已损坏或格式不受支持）".into()];
            }
        }
        if self.image.is_none() && !self.pdf && !self.plain && !self.path.is_empty() {
            self.icon_pixels = crate::icon_work::load(vec![crate::icon_work::Key::file(self.path.clone())])
                .pop().and_then(|tile| tile.image.map(|image| (*image).clone()));
        }
    }
    fn read_raw(path: &str, cancelled:&impl Fn()->bool) -> Self {
        #[cfg(not(feature = "psd-preview"))]
        let _=cancelled;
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
                #[cfg(feature = "psd-preview")]
                if bytes.starts_with(b"8BPS") {
                    out.plain = true;
                    match super::psd::read_cancellable(p,cancelled) {
                        Ok(image) => {
                            out.display_dimensions = image.document.as_ref().map(|d|(d.width,d.height));
                            out.psd = image.document;
                            if let Some(note) = image.note { out.title.push_str(&format!(" · {note}")); }
                            out.raster = Some(image.raster);
                        }
                        Err(error) => out.lines.push(format!("PSD 无法预览：{error}")),
                    }
                    return out;
                }
                if image_magic(bytes) {
                    const LIMIT: u64 = 16 * 1024 * 1024;
                    if meta.len() <= LIMIT {
                        out.image = read_image_bytes(path);
                    }
                    out.lines
                        .push("图片无法解码或超过预览限制（16 MB，6400 万像素）".into());
                    return out;
                }
                if pdf_magic(bytes) {
                    out.pdf = true;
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
            if p.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("ai")) {
                out.lines.push("此 AI 文件未包含 PDF 兼容内容，无法预览".into());
                return out;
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
    monitor_id: String,
    pub path: String,
    title: String,
    info: String,
    pub lines: Vec<String>,
    line: usize,
    icon: Option<ID2D1Bitmap>,
    /// Raster pixels kept so the icon bitmap can be recreated after a Gfx rebuild.
    icon_pixels: Option<crate::gfx::Raster>,
    source: Option<ImageSource>,
    image: Option<ID2D1Bitmap>,
    #[cfg(feature = "psd-preview")]
    psd: Option<super::psd::Detail>,
    /// Loaded PDF document; its current page is shown through the image pipeline.
    pdf: Option<super::pdf::Pdf>,
    /// The pending PDF render produces a fresh page (fit to the window) rather
    /// than a sharper version of the current zoom.
    fit_render: bool,
    bitmap_px: (u32, u32),
    original: (f32, f32),
    display_dimensions: Option<(u32, u32)>,
    encoded: Option<Arc<Vec<u8>>>,
    orientation: Orientation,
    actual_size: bool,
    copier: Option<image_ops::Copier>,
    image_focus: bool,
    document_copy_dpi: u16,
    copy_dimensions: Option<(u32,u32)>,
    loading: bool,
    dest: Rect,
    pub full: bool,
    pub position: (usize, usize),
    size: (i32, i32),
    dpi: f32,
    /// Allocated Gfx surface size (compact window or full monitor).
    surface: (i32, i32),
    surface_dpi: f32,
    origin: (i32, i32),
    /// User-chosen compact window size and screen position (physical pixels);
    /// full screen temporarily overrides them and restores them on exit.
    compact: (i32, i32),
    place: (i32, i32),
    hover: Option<Action>,
    pressed: Option<Action>,
    pan: Option<(f32, f32)>,
    drag: Option<Drag>,
    visible: bool,
}
impl Drop for Viewer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Resize cursor when the pointer is over a resizable border of a compact
/// preview. Full-screen previews fill the monitor and have no borders.
unsafe fn resize_cursor(hwnd: HWND) -> Option<HCURSOR> {
    let mut wr = RECT::default();
    GetWindowRect(hwnd, &mut wr).ok()?;
    let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(mon, &mut mi).as_bool() || wr == mi.rcMonitor {
        return None;
    }
    let mut pt = POINT::default();
    GetCursorPos(&mut pt).ok()?;
    let edge = EDGE * sys::scale_of(mon);
    let (w, h) = ((wr.right - wr.left) as f32, (wr.bottom - wr.top) as f32);
    let (x, y) = ((pt.x - wr.left) as f32, (pt.y - wr.top) as f32);
    if x < 0. || y < 0. || x > w || y > h {
        return None;
    }
    let mut e = 0;
    if x <= edge {
        e |= 1;
    } else if x >= w - edge {
        e |= 2;
    }
    if y <= edge {
        e |= 4;
    } else if y >= h - edge {
        e |= 8;
    }
    let id = match e {
        1 | 2 | 3 => IDC_SIZEWE,
        4 | 8 | 12 => IDC_SIZENS,
        5 | 10 => IDC_SIZENWSE,
        6 | 9 => IDC_SIZENESW,
        _ => return None,
    };
    LoadCursorW(None, id).ok()
}

// Route input through the owner's queue. No borrowed App pointer in a second
// window procedure, even during synchronous capture/visibility changes.
unsafe extern "system" fn viewer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_SETCURSOR {
        if let Some(cursor) = resize_cursor(hwnd) {
            SetCursor(Some(cursor));
            return LRESULT(1);
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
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
            if msg == WM_TIMER && wp.0 == IDLE {
                let _ = KillTimer(Some(hwnd), IDLE);
            }
            let x_bits = if msg == WM_TIMER { wp.0 as u16 } else { at.x as u16 };
            let packed = msg as u64
                | (wp.0 as u64 & 0xffff0000)
                | ((x_bits as u64) << 32)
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
    #[cfg(any(test, feature = "preview-probe"))]
    pub fn has_image(&self) -> bool {
        self.image.is_some()
    }
    #[cfg(any(test, feature = "preview-probe"))]
    pub(super) fn document_dimensions(&self)->(u32,u32) {(self.original.0 as u32,self.original.1 as u32)}
    #[cfg(all(feature = "preview-probe",feature = "psd-preview"))]
    pub(super) fn probe_original_viewport(&mut self)->bool {
        self.toggle_full();
        let (w,h)=self.dims();self.magnify(w/2.,h/2.,None);let _=self.paint();
        let deadline=Instant::now()+std::time::Duration::from_secs(10);
        while self.poll_render() {
            if Instant::now()>deadline {return false;}
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.psd.as_ref().is_some_and(|p|p.has_detail() && !p.failed())
            && (self.dest.w*self.dpi-self.original.0).abs()<1.
    }
    pub(super) fn image_caption(&self) -> String {
        let (w, h) = self.display_dimensions.unwrap_or((self.original.0 as u32, self.original.1 as u32));
        let (w, h) = self.orientation.size(w, h);
        format!("{}    {w} × {h}", self.title)
    }
    #[cfg(any(test, feature = "preview-probe"))]
    pub(super) fn image_dimensions(&self) -> Option<(u32, u32)> {
        self.source.as_ref().map(|source| (source.width, source.height))
    }
    #[cfg(test)]
    pub fn file(
        owner: HWND,
        monitor: RECT,
        path: &str,
        full: bool,
        pos: (usize, usize),
        rect: Option<(i32, i32, i32, i32)>,
    ) -> Option<Self> {
        Self::from_file(owner, monitor, FileData::read(path), full, pos, rect)
    }
    pub fn from_file(
        owner: HWND,
        monitor: RECT,
        mut data: FileData,
        full: bool,
        pos: (usize, usize),
        rect: Option<(i32, i32, i32, i32)>,
    ) -> Option<Self> {
        let bytes = data.image.take();
        Self::new(owner, monitor, data, bytes, full, pos, rect)
    }
    fn new(
        owner: HWND,
        monitor: RECT,
        mut data: FileData,
        bytes: Option<Vec<u8>>,
        full: bool,
        pos: (usize, usize),
        rect: Option<(i32, i32, i32, i32)>,
    ) -> Option<Self> {
        let (w, h) = (monitor.right - monitor.left, monitor.bottom - monitor.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let dpi = viewer_dpi(monitor);
        let (dw, dh) = (w.min((800. * dpi) as i32), h.min((564. * dpi) as i32));
        // A remembered placement from another display does not apply here;
        // open centred on the display of the file window instead.
        let rect = rect.filter(|&(x, y, rw, rh)| {
            x >= monitor.left && y >= monitor.top && rw > 0 && rh > 0
                && x + rw <= monitor.right && y + rh <= monitor.bottom
        });
        let (size, place) = match rect {
            Some((x, y, rw, rh)) => ((rw, rh), (x, y)),
            None => ((dw, dh), (monitor.left + (w - dw) / 2, monitor.top + (h - dh) / 2)),
        };
        let (compact, place) = clamp_compact(monitor, dpi, size, place);
        // Compact previews allocate only their own window-sized surface; full
        // screen allocates the current display's size when it is entered.
        let (sw, sh) = if full { (w, h) } else { compact };
        let gfx = Gfx::new(sw, sh, dpi).ok()?;
        // PDF pages are rendered asynchronously through Windows.Data.Pdf and then
        // use the same zoom/pan/full-screen image pipeline as ordinary pictures.
        let pdf = data.document.take();
        let mut pdf_width = 0;
        if data.pdf {
            if let Some(doc) = &pdf {
                let (wlog, hlog) = if full {
                    (w as f32 / dpi, h as f32 / dpi)
                } else {
                    (compact.0 as f32 / dpi, compact.1 as f32 / dpi)
                };
                let fit = image_rect(wlog, hlog, doc.size.0, doc.size.1);
                let fit_px = (fit.w * dpi).round() as u32;
                pdf_width = super::pdf::initial_width(fit_px, doc.size);
            }
        }
        let source = data.raster.take().and_then(|image| gfx.source_from_raster(&image).ok())
            // Original clipboard pixels must arrive from the background loader.
            // A failed full-size decode must not silently retry a smaller image
            // on the UI thread while retaining the original-size caption.
            .or_else(|| if data.path.is_empty() && !data.loading && data.display_dimensions.is_none() { bytes.as_deref().and_then(|bytes| gfx.image_source(bytes, 8192).ok()) } else { None });
        if data.pdf && pdf.is_none() {
            data.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
        }
        if pdf.is_some() {
            data.lines = vec!["正在渲染…".into()];
        }
        if data.path.is_empty() && source.is_none() && pdf.is_none() && !data.loading {
            return None;
        }
        let original = match &pdf {
            Some(doc) => doc.size,
            None => data.display_dimensions.map(|(w,h)|(w as f32,h as f32))
                .unwrap_or_else(||source.as_ref().map_or((1., 1.), |s| (s.width as f32, s.height as f32))),
        };
        let icon_pixels = data.icon_pixels.take();
        let icon = icon_pixels.as_ref().and_then(|image| gfx.bitmap_from_raster(image).ok());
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
                if full { monitor.left } else { place.0 },
                if full { monitor.top } else { place.1 },
                sw,
                sh,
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
            monitor_id: sys::monitor_of_rect(&monitor).map(|m| m.id).unwrap_or_default(),
            path: data.path,
            title: data.title,
            info: data.info,
            lines: data.lines,
            line: 0,
            icon,
            icon_pixels,
            full,
            source,
            image: None,
            #[cfg(feature = "psd-preview")]
            psd: data.psd.take().and_then(super::psd::Detail::new),
            pdf,
            fit_render: false,
            bitmap_px: (0, 0),
            original,
            display_dimensions: data.display_dimensions,
            encoded: bytes.map(Arc::new),
            orientation: Orientation::default(),
            actual_size: false,
            copier: None,
            image_focus: false,
            document_copy_dpi: super::page_image::DEFAULT_DPI,
            copy_dimensions: None,
            loading: data.loading,
            dest: Rect::new(0., 0., 1., 1.),
            position: pos,
            size: if full { (w, h) } else { compact },
            dpi,
            surface: (sw, sh),
            surface_dpi: dpi,
            origin: if full { (monitor.left, monitor.top) } else { place },
            compact,
            place,
            hover: None,
            pressed: None,
            pan: None,
            drag: None,
            visible: true,
        };
        v.layout();
        if v.pdf.is_some() && !v.start_fit_render(pdf_width) {
            v.pdf = None;
            v.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
        }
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
    /// Starts a render of the current PDF page fitted to the window.
    fn start_fit_render(&mut self, width: u32) -> bool {
        let Some(p) = self.pdf.as_mut() else { return false; };
        if !p.start_render(width) {
            return false;
        }
        self.fit_render = true;
        unsafe {
            SetTimer(Some(self.hwnd), RENDER, 12, None);
        }
        true
    }
    /// Drops the PDF preview after a render or decode failure and shows the
    /// fallback message instead.
    fn pdf_failed(&mut self) {
        self.pdf = None;
        self.source = None;
        self.image = None;
        self.bitmap_px = (0, 0);
        self.pan = None;
        self.drag = None;
        self.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
        let _ = self.paint();
    }
    /// Checks the pending PDF render; returns true while one is still running.
    fn poll_render(&mut self) -> bool {
        #[cfg(feature = "psd-preview")]
        if let Some(psd)=&mut self.psd {
            let changed=psd.poll(&self.gfx);
            let pending=psd.pending();
            if changed {let _=self.paint();}
            return pending;
        }
        let done = match self.pdf.as_mut() {
            Some(p) => p.poll(),
            None => return false,
        };
        let Some(bytes) = done else {
            let pending = self.pdf.as_ref().is_some_and(|p| p.is_pending());
            if !pending
                && self.pdf.as_ref().is_some_and(|p| p.failed())
                && std::mem::take(&mut self.fit_render)
            {
                self.pdf_failed();
            }
            return pending;
        };
        let Ok(src) = self.gfx.image_source(&bytes, 8192) else {
            if let Some(p) = self.pdf.as_mut() {
                p.fail();
            }
            if std::mem::take(&mut self.fit_render) {
                self.pdf_failed();
            }
            return false;
        };
        let fit = std::mem::take(&mut self.fit_render);
        self.source = Some(src);
        if fit {
            self.lines.clear();
            if let Some(p) = self.pdf.as_ref() {
                self.original = p.size;
            }
            self.pan = None;
            self.drag = None;
            self.image = None;
            self.bitmap_px = (0, 0);
            self.layout();
        } else {
            self.refresh_image();
        }
        self.wake();
        let _ = self.paint();
        self.pdf.as_ref().is_some_and(|p| p.is_pending())
    }
    fn dims(&self) -> (f32, f32) {
        (self.size.0 as f32 / self.dpi, self.size.1 as f32 / self.dpi)
    }
    fn layout(&mut self) {
        if self.full {
            let (mw, mh) = monitor_size(self.monitor);
            self.size = (mw, mh);
            self.origin = (self.monitor.left, self.monitor.top);
        } else {
            self.size = self.compact;
            self.origin = self.place;
        }
        if self.surface != self.size || (self.surface_dpi - self.dpi).abs() > 0.01 {
            self.rebuild_gfx();
        }
        let (w, h) = self.dims();
        let (iw, ih) = self.orientation.size(self.original.0, self.original.1);
        self.dest = if self.actual_size {
            constrain(Rect::new((w - iw / self.dpi) / 2., (h - ih / self.dpi) / 2., iw / self.dpi, ih / self.dpi), w, h)
        } else { image_rect(w, h, iw, ih) };
        if self.source.is_some() {
            self.refresh_image();
        }
    }
    /// Recreate the drawing surface at the current window/monitor size and DPI.
    fn rebuild_gfx(&mut self) {
        let (w, h) = self.size;
        if w <= 0 || h <= 0 {
            return;
        }
        let Ok(g) = Gfx::new(w, h, self.dpi) else { return };
        self.gfx = g;
        self.surface = self.size;
        self.surface_dpi = self.dpi;
        self.image = None;
        self.bitmap_px = (0, 0);
        self.icon = self.icon_pixels.as_ref().and_then(|r| self.gfx.bitmap_from_raster(r).ok());
        #[cfg(feature = "psd-preview")]
        if let Some(psd) = &mut self.psd {
            psd.invalidate();
        }
    }
    /// Re-resolve the display after a display/DPI change. Moving the notch does
    /// not touch an open preview; an unplugged display moves it to the nearest one.
    pub(super) fn reflow(&mut self) {
        let target = sys::monitor_list().into_iter().find(|m| !self.monitor_id.is_empty() && m.id == self.monitor_id)
            .or_else(|| sys::monitor_of_rect(&self.monitor));
        let Some(m) = target else { return };
        let dpi = viewer_dpi(m.rect);
        if m.rect == self.monitor && (dpi - self.dpi).abs() <= 0.01 {
            return;
        }
        self.monitor = m.rect;
        self.monitor_id = m.id;
        self.dpi = dpi;
        if self.full {
            self.layout();
        } else {
            let (compact, place) = clamp_compact(m.rect, dpi, self.compact, self.place);
            self.compact = compact;
            self.place = place;
            self.layout();
        }
        self.wake();
        let _ = self.paint();
    }
    /// Compact placement `(x, y, w, h)` in physical screen pixels.
    pub fn compact_rect(&self) -> (i32, i32, i32, i32) {
        (self.place.0, self.place.1, self.compact.0, self.compact.1)
    }
    /// True when the image is panned/zoomed beyond the window on some axis, so
    /// dragging pans the picture instead of moving the window.
    fn zoomed(&self) -> bool {
        let (w, h) = self.dims();
        self.dest.w > w + 0.5 || self.dest.h > h + 0.5
    }
    /// Re-create the bitmap at the destination's exact device-pixel size using
    /// the high-quality WIC filter, and snap the destination to whole pixels.
    fn refresh_image(&mut self) {
        let dpi = self.dpi;
        let tw = ((self.dest.w * dpi).round() as u32).max(1);
        let th = ((self.dest.h * dpi).round() as u32).max(1);
        // Zooming a PDF past the rendered page resolution re-renders it sharper
        // in the background; the current bitmap is scaled up until it arrives.
        if let Some(p) = self.pdf.as_mut() {
            let (rw, _) = p.rendered();
            let (source_width,_)=self.orientation.size(tw,th);
            if source_width > rw && !p.failed() && !p.is_pending() {
                let want = (source_width.max(rw + rw / 2)).min(super::pdf::max_width(p.size));
                if want > rw && p.start_render(want) {
                    self.fit_render = false;
                    unsafe {
                        SetTimer(Some(self.hwnd), RENDER, 12, None);
                    }
                }
            }
        }
        let Some(source) = self.source.as_ref() else { return; };
        let (bw, bh) = self.orientation.size(tw, th);
        #[cfg(feature = "psd-preview")]
        let (bw,bh)=if self.psd.is_some() {
            let k=(super::psd::PREVIEW_EDGE as f32/bw.max(bh) as f32).min(1.);
            ((bw as f32*k).round().max(1.) as u32,(bh as f32*k).round().max(1.) as u32)
        } else {(bw,bh)};
        if self.image.is_none() || self.bitmap_px != (bw, bh) {
            let Ok(bitmap) = self.gfx.image_bitmap(source, bw, bh) else { return; };
            self.image = Some(bitmap);
            self.bitmap_px = (bw, bh);
        }
        self.dest.w = tw as f32 / dpi;
        self.dest.h = th as f32 / dpi;
        self.dest.x = (self.dest.x * dpi).round() / dpi;
        self.dest.y = (self.dest.y * dpi).round() / dpi;
    }
    /// Shows another page of a PDF, fitted to the window again.
    pub fn turn_page(&mut self, d: i32) -> bool {
        let Some(p) = self.pdf.as_mut() else { return false; };
        if !p.turn(d) {
            return false;
        }
        let size = p.size;
        self.cancel_copy();
        self.orientation=Orientation::default();
        self.actual_size=false;
        self.copy_dimensions=None;
        let (w, h) = self.dims();
        let fit = image_rect(w, h, size.0, size.1);
        let fit_px = (fit.w * self.dpi).round() as u32;
        let width = super::pdf::initial_width(fit_px, size);
        self.original = size;
        self.source = None;
        self.image = None;
        self.bitmap_px = (0, 0);
        self.pan = None;
        self.drag = None;
        self.lines = vec!["正在渲染…".into()];
        self.layout();
        self.wake();
        if !self.start_fit_render(width) {
            self.pdf_failed();
            return false;
        }
        let _ = self.paint();
        true
    }
    /// Destination snapped to whole device pixels; the bitmap is already at
    /// that exact pixel size, so it is drawn 1:1 with no extra resampling.
    fn pixel_dest(&self) -> Rect {
        let dpi = self.dpi;
        #[cfg(feature = "psd-preview")]
        if self.psd.is_some() {
            // A bounded proxy bitmap is stretched over document coordinates;
            // its cached texture size must never become the displayed size.
            return Rect::new((self.dest.x*dpi).round()/dpi,(self.dest.y*dpi).round()/dpi,
                (self.dest.w*dpi).round()/dpi,(self.dest.h*dpi).round()/dpi);
        }
        let (w, h) = self.orientation.size(self.bitmap_px.0, self.bitmap_px.1);
        Rect::new(
            (self.dest.x * dpi).round() / dpi,
            (self.dest.y * dpi).round() / dpi,
            w as f32 / dpi,
            h as f32 / dpi,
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
        b.extend(self.page_buttons());
        b
    }
    fn page_label(&self) -> Option<String> {
        let p = self.pdf.as_ref()?;
        Some(format!("{}    第 {} / {} 页", self.title, p.page + 1, p.pages))
    }
    /// Floating pill above the toolbar with the file name and PDF page indicator.
    fn page_bar(&self) -> Option<Rect> {
        let label = self.page_label()?;
        let (w, _) = self.dims();
        let r = self.bar();
        let length = (self.gfx.text_width(&label, &self.gfx.fonts.small) + 28. + 68.).min(w - 40.);
        Some(Rect::new((w - length) / 2., r.y - 37., length, 29.))
    }
    fn page_buttons(&self) -> Vec<(Action, Rect, char)> {
        let Some(pill) = self.page_bar() else { return Vec::new() };
        vec![
            (Action::Page(-1), Rect::new(pill.x + 2., pill.y + 2., 28., 25.), '\u{e76b}'),
            (Action::Page(1), Rect::new(pill.x + pill.w - 30., pill.y + 2., 28., 25.), '\u{e76c}'),
        ]
    }
    fn rows(&self) -> usize {
        let h = if self.full && self.image.is_none() {
            self.dims().1.min(564.)
        } else {
            self.dims().1
        };
        ((h - 168.) / 22.) as usize
    }
    fn paint(&mut self) -> Result<()> {
        #[cfg(feature = "psd-preview")]
        let detail_dest=self.pixel_dest();
        #[cfg(feature = "psd-preview")]
        if let Some(psd)=&mut self.psd {
            psd.poll(&self.gfx);
            let view=Rect::new(0.,0.,self.size.0 as f32/self.dpi,self.size.1 as f32/self.dpi);
            let (dest,view)=self.orientation.source_view(detail_dest,view);
            psd.request(dest,view,self.dpi);
            if psd.pending() {unsafe {SetTimer(Some(self.hwnd),RENDER,12,None);}}
        }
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
            let (iw, ih) = self.orientation.size(dest.w, dest.h);
            let unrotated = Rect::new(dest.cx() - iw / 2., dest.cy() - ih / 2., iw, ih);
            let draw = || g.rotated(dest.cx(), dest.cy(), self.orientation.turns as f32 * 90., || {
                g.scaled(dest.cx(), dest.cy(), if self.orientation.mirror { -1. } else { 1. }, 1., || {
                    g.draw_bitmap(image, unrotated, 0., 1.);
                    #[cfg(feature = "psd-preview")]
                    if let Some(psd)=&self.psd {psd.draw(g,unrotated);}
                });
            });
            if radius > 0. {
                // Background and image share one antialiased rounded mask so the
                // corners have a single clean edge.
                g.clipped_rrect(frame, radius, || {
                    g.fill_rrect(frame, 0., bg);
                    draw();
                });
            } else {
                g.fill_rrect(frame, 0., bg);
                g.clipped(frame, draw);
            }
            #[cfg(feature = "psd-preview")]
            if let Some(psd)=&self.psd {
                let status=if psd.failed() {"原图细节读取失败，请重新打开"}
                    else if psd.pending() {"正在读取原图细节…"} else {""};
                if !status.is_empty() {g.text(status,Rect::new(16.,12.,380.,24.),&f.small,MUTED,Align::Left);}
            }
            if self.image_focus && self.editable_image() {
                g.stroke_rrect(Rect::new(1., 1., w - 2., h - 2.), radius, GOLD.fade(0.8), 1.5);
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
                    &format!("{:.0}%", self.dest.w * self.dpi / self.orientation.size(self.original.0, self.original.1).0 * 100.),
                    Rect::new(r.x + 200., r.y, 60., r.h),
                    &f.small,
                    GOLD,
                    Align::Center,
                );
                if let Some(pill) = self.page_bar() {
                    g.fill_rrect(pill, 14., Color(0., 0., 0., 0.72));
                    g.stroke_rrect(pill, 14., Color::white(0.14), 1.);
                    if let Some(label) = self.page_label() {
                        g.text(
                            &label,
                            Rect::new(pill.x + 34., pill.y, pill.w - 68., pill.h),
                            &f.small,
                            LIGHT,
                            Align::Center,
                        );
                    }
                } else {
                    let label = self.image_caption();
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
            }
            for (a, b, glyph) in self.buttons() {
                let enabled = match a {
                    Action::Step(d) => !((d < 0 && index <= 1) || (d > 0 && index >= total)),
                    Action::Page(d) => self.pdf.as_ref().is_some_and(|p| {
                        let next = p.page as i64 + d as i64;
                        next >= 0 && next < p.pages as i64
                    }),
                    _ => true,
                };
                if self.hover == Some(a) && enabled {
                    let radius = if matches!(a, Action::Page(_)) { 8. } else { 17. };
                    g.fill_rrect(b, radius, Color::white(0.13));
                }
                g.icon(
                    glyph,
                    b,
                    &f.icon14,
                    if enabled { LIGHT } else { Color::white(0.26) },
                );
            }
        }
        let copying=self.copier.as_ref().is_some_and(image_ops::Copier::pending);
        if (self.visible || copying) && self.editable_image() {
            let copied_size=self.copy_dimensions.map(|(w,h)|format!("图片已复制 · {w} × {h}"));
            let text = if copying && self.pdf.is_some() {"正在生成页面图片… · 关闭预览可取消"}
                else if copying {"正在准备原尺寸图片… · 关闭预览可取消"}
                else if let Some(text)=copied_size.as_deref(){text}
                else if self.image_focus { "图片操作 · L/R 旋转 · H/V 翻转 · F 缩放 · Tab 返回列表" }
                else { "浏览文件 · 字母/拼音首字母定位 · 单击图片或 Tab 操作" };
            let width = (g.text_width(text, &f.small) + 24.).min(w - 24.);
            let pill = Rect::new((w - width) / 2., 12., width, 28.);
            g.fill_rrect(pill, 14., Color(0., 0., 0., 0.75));
            g.text(text, pill, &f.small, LIGHT, Align::Center);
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
        let (iw, ih) = self.orientation.size(self.original.0, self.original.1);
        let fit = image_rect(w, h, iw, ih);
        let actual = iw / self.dpi;
        let width = match factor {
            None if self.actual_size => {
                self.actual_size = false;
                self.dest = fit;
                self.refresh_image();
                return;
            }
            None => { self.actual_size = true; actual },
            Some(k) => {
                self.actual_size = false;
                (self.dest.w * k).clamp((actual * 0.05).min(fit.w), (actual * 16.).max(fit.w * 2.))
            }
        };
        self.dest = zoom(self.dest, x, y, width / self.dest.w, w, h);
        self.refresh_image();
    }
    pub(super) fn editable_image(&self) -> bool {
        let source=self.encoded.is_some();
        #[cfg(feature = "psd-preview")]
        let source=source||self.psd.is_some();
        self.image.is_some() && (self.pdf.as_ref().is_some_and(super::pdf::Pdf::supports_image_ops) || (self.pdf.is_none() && source))
    }
    pub(super) fn image_focused(&self) -> bool { self.image_focus }
    #[cfg(feature = "psd-preview")]
    pub(super) fn large_psd_copy(&self)->bool {self.psd.is_some() && self.original.0 as u64*self.original.1 as u64*4+124>capture::LIMIT as u64}
    pub(super) fn cancel_copy(&mut self){if let Some(copier)=&mut self.copier {copier.cancel();}}
    pub(super) fn set_image_focus(&mut self, focused: bool) {
        let focused = focused && (self.editable_image() || self.loading || self.pdf.as_ref().is_some_and(super::pdf::Pdf::supports_image_ops));
        if self.image_focus == focused { return; }
        self.image_focus = focused;
        if !focused { if let Some(copier) = &mut self.copier { copier.cancel(); } }
        self.wake();
        let _ = self.paint();
    }
    pub(super) fn set_document_copy_dpi(&mut self,dpi:u16) {self.document_copy_dpi=super::page_image::valid_dpi(dpi);}
    pub(super) fn copy_original(&mut self) -> bool {
        self.editable_image() && self.queue_copy(Orientation::default())
    }
    fn queue_copy(&mut self, orientation: Orientation) -> bool {
        let Ok(owner) = (unsafe { GetWindow(self.hwnd, GW_OWNER) }) else { return false; };
        if self.copier.is_none() { self.copier = image_ops::Copier::new_cancellable(owner, image_ops::WM_READY, image_ops::prepare_cancellable); }
        let Some(copier) = &mut self.copier else { return false; };
        let (sequence, foreground) = image_ops::context();
        self.copy_dimensions=None;
        let source=if let Some(document)=self.pdf.as_ref().and_then(|p|p.copy_source(self.document_copy_dpi)){image_ops::CopySource::Document(document)}
        else if let Some(bytes)=&self.encoded {image_ops::CopySource::Encoded(bytes.clone())}
        else {
            #[cfg(feature = "psd-preview")]
            {let Some(psd)=&self.psd else {return false;};image_ops::CopySource::Psd(psd.document())}
            #[cfg(not(feature = "psd-preview"))]
            {return false;}
        };
        copier.submit(image_ops::CopyRequest { source, orientation, sequence, foreground });
        self.wake();let _=self.paint();
        true
    }
    pub(super) fn image_key(&mut self, key: ImageKey) -> bool {
        if !self.editable_image() { return false; }
        if key == ImageKey::Copy {
            return self.queue_copy(self.orientation);
        }
        self.copy_dimensions=None;
        self.pan = None;
        self.drag = None;
        if key == ImageKey::Fit {
            self.actual_size = !self.actual_size;
        } else {
            self.orientation.apply(key);
            if let Some(copier) = &mut self.copier { copier.cancel(); }
        }
        self.layout();
        self.wake();
        let _ = self.paint();
        true
    }
    pub(super) fn finish_copy(&mut self, owner: HWND) -> Option<bool> {
        let reply = self.copier.as_mut()?.poll()?;
        let (sequence, foreground) = image_ops::context();
        if !reply.current(sequence, foreground) {let _=self.paint();return None;}
        let dimensions=reply.dimensions;
        let copied=reply.put(owner).is_some();if copied {self.copy_dimensions=dimensions;}self.wake();let _=self.paint();Some(copied)
    }
    /// Move an in-progress compact drag onto another display, keeping the
    /// pointer at the same relative spot and scaling for the new DPI.
    fn switch_drag_monitor(&mut self, m: &sys::Monitor, sx: i32, sy: i32, raw_x: i32, raw_y: i32) {
        let old_dpi = self.dpi;
        let new_dpi = viewer_dpi(m.rect);
        let ratio = new_dpi / old_dpi;
        let rel_x = (sx - raw_x) as f32 / old_dpi;
        let rel_y = (sy - raw_y) as f32 / old_dpi;
        let (cw, ch) = if (ratio - 1.0).abs() > 0.001 {
            (((self.compact.0 as f32) * ratio).round() as i32, ((self.compact.1 as f32) * ratio).round() as i32)
        } else {
            self.compact
        };
        let (compact, _) = clamp_compact(m.rect, new_dpi, (cw, ch), (0, 0));
        let nx = sx - (rel_x * new_dpi).round() as i32;
        let ny = sy - (rel_y * new_dpi).round() as i32;
        self.monitor = m.rect;
        self.monitor_id = m.id.clone();
        self.dpi = new_dpi;
        self.compact = compact;
        self.place = (nx, ny);
        if let Some(d) = self.drag.as_mut() {
            d.start = (sx, sy);
            d.rect = (nx, ny, compact.0, compact.1);
        }
        self.layout();
        self.wake();
        let _ = self.paint();
    }

    pub fn input(&mut self, packed: isize) -> Option<Action> {
        let packed = packed as u64;
        let msg = packed as u16 as u32;
        let px = (packed >> 32) as i16 as i32;
        let py = (packed >> 48) as i16 as i32;
        let x = px as f32 / self.dpi;
        let y = py as f32 / self.dpi;
        let (w, h) = self.dims();
        if msg == WM_TIMER {
            if px as usize == RENDER {
                if !self.poll_render() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), RENDER);
                    }
                }
                return None;
            }
            if self.pan.is_none()
                && self.drag.is_none()
                && self.pressed.is_none()
                && self.hover.is_none()
            {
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
                if let Some(d) = self.drag {
                    if unsafe { GetCapture() } != self.hwnd {
                        self.drag = None;
                    } else {
                        // The client point is relative to the window as it is
                        // now, so its screen position tracks the drag even as
                        // the origin moves under the cursor.
                        let (sx, sy) = (self.origin.0 + px, self.origin.1 + py);
                        let (dx, dy) = (sx - d.start.0, sy - d.start.1);
                        if d.edges == 0 {
                            // Window moves are not clamped to the starting
                            // display; once the pointer crosses into another
                            // display the viewer adopts its monitor and DPI.
                            let raw_x = d.rect.0 + dx;
                            let raw_y = d.rect.1 + dy;
                            let outside = sx < self.monitor.left || sx >= self.monitor.right
                                || sy < self.monitor.top || sy >= self.monitor.bottom;
                            if outside {
                                if let Some(m) = sys::monitor_at_point(sx, sy) {
                                    if m.rect != self.monitor {
                                        self.switch_drag_monitor(&m, sx, sy, raw_x, raw_y);
                                        return None;
                                    }
                                }
                            }
                            if (raw_x, raw_y) != self.place {
                                self.place = (raw_x, raw_y);
                                self.layout();
                                let _ = self.paint();
                            }
                        } else {
                            let rect = resize_rect(self.monitor, self.dpi, d.rect, d.edges, dx, dy);
                            if rect != (self.place.0, self.place.1, self.compact.0, self.compact.1) {
                                self.place = (rect.0, rect.1);
                                self.compact = (rect.2, rect.3);
                                self.layout();
                                let _ = self.paint();
                            }
                        }
                        return None;
                    }
                }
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
                if self.editable_image() && self.hover.is_none() && !self.bar().contains(x, y)
                    && (self.full || edge_zone(w, h, x, y) == 0) { self.image_focus = true; }
                if self.hover.is_none() && !self.bar().contains(x, y) {
                    let edge = if self.full { 0 } else { edge_zone(w, h, x, y) };
                    let start = (self.origin.0 + px, self.origin.1 + py);
                    let rect = self.compact_rect();
                    if edge != 0 {
                        self.drag = Some(Drag { edges: edge, start, rect });
                    } else if self.image.is_some() {
                        if self.zoomed() {
                            self.pan = Some((x, y));
                        } else if !self.full {
                            self.drag = Some(Drag { edges: 0, start, rect });
                        }
                    } else if !self.full {
                        self.drag = Some(Drag { edges: 0, start, rect });
                    }
                }
            }
            WM_LBUTTONDBLCLK
                if self.image.is_some()
                    && !self.bar().contains(x, y)
                    && (self.full || edge_zone(w, h, x, y) == 0) =>
            {
                self.magnify(x, y, None)
            }
            WM_LBUTTONUP => {
                self.pan = None;
                if let Some(d) = self.drag.take() {
                    if d.edges == 0 && !self.full {
                        let (sx, sy) = (self.origin.0 + px, self.origin.1 + py);
                        let outside = sx < self.monitor.left || sx >= self.monitor.right
                            || sy < self.monitor.top || sy >= self.monitor.bottom;
                        if outside {
                            if let Some(m) = sys::monitor_at_point(sx, sy) {
                                if m.rect != self.monitor {
                                    self.switch_drag_monitor(&m, sx, sy, self.place.0, self.place.1);
                                }
                            }
                        }
                        let (compact, place) = clamp_compact(self.monitor, self.dpi, self.compact, self.place);
                        if (compact, place) != (self.compact, self.place) {
                            self.compact = compact;
                            self.place = place;
                            self.layout();
                            let _ = self.paint();
                        }
                    }
                }
                if let Some(a) = self.pressed.take().filter(|a| Some(*a) == self.hover) {
                    match a {
                        Action::Zoom(d) => self.magnify(w / 2., h / 2., Some(1.2f32.powi(d))),
                        Action::Page(d) => {
                            self.turn_page(d);
                            return None;
                        }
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
                Viewer::file(owner, bounds, "assets/icon256.png", true, (1, 2), None).unwrap();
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

            // Compact preview: drag to move, drag a border to resize.
            let room = RECT {
                left: 0,
                top: 0,
                right: 1200,
                bottom: 800,
            };
            let mut compact =
                Viewer::file(owner, room, "assets/icon256.png", false, (1, 1), None).unwrap();
            assert_eq!(compact.compact_rect(), (200, 118, 800, 564));
            let send = |v: &mut Viewer, msg: u32, x: i32, y: i32| {
                let lp = LPARAM((x as isize) | ((y as isize) << 16));
                SendMessageW(v.hwnd, msg, None, Some(lp));
                let mut event = MSG::default();
                assert!(PeekMessageW(
                    &mut event,
                    Some(owner),
                    WM_VIEW_INPUT,
                    WM_VIEW_INPUT,
                    PM_REMOVE
                )
                .as_bool());
                v.input(event.lParam.0);
            };
            send(&mut compact, WM_LBUTTONDOWN, 400, 250);
            send(&mut compact, WM_MOUSEMOVE, 430, 270);
            send(&mut compact, WM_LBUTTONUP, 430, 270);
            assert_eq!(compact.compact_rect(), (230, 138, 800, 564));
            send(&mut compact, WM_LBUTTONDOWN, 798, 300);
            send(&mut compact, WM_MOUSEMOVE, 848, 300);
            send(&mut compact, WM_LBUTTONUP, 848, 300);
            assert_eq!(compact.compact_rect(), (230, 138, 850, 564));
            drop(compact);
            DestroyWindow(owner).unwrap();
        }
    }

    #[test]
    #[ignore = "Uses a hidden Windows owner and two physical monitors to verify cross-monitor dragging"]
    fn compact_preview_moves_to_another_monitor() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let list = sys::monitor_list();
        if list.len() < 2 { return; }
        let (a, b) = (&list[0], &list[1]);
        let owner = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10,
                None, None, None, None).unwrap()
        };
        let mut v = Viewer::file(owner, a.rect, "assets/icon256.png", false, (1, 1), None).unwrap();
        let start = v.compact_rect();
        let pack = |msg: u32, x: i32, y: i32| -> isize {
            (msg as u64 | ((x as u16 as u64) << 32) | ((y as u16 as u64) << 48)) as isize
        };
        let (px, py) = (start.2 / 2, start.3 / 2);
        unsafe { SetCapture(v.hwnd); }
        v.input(pack(WM_LBUTTONDOWN, px, py));
        let tx = b.rect.left + (b.rect.right - b.rect.left) / 2;
        let ty = b.rect.top + (b.rect.bottom - b.rect.top) / 2;
        let cpx = tx - start.0;
        let cpy = ty - start.1;
        assert!(cpx < 32767 && cpy < 32767);
        v.input(pack(WM_MOUSEMOVE, cpx, cpy));
        assert_eq!(v.monitor, b.rect, "viewer adopts the target display");
        let moved = v.compact_rect();
        assert!(moved.0 >= b.rect.left && moved.0 + moved.2 <= b.rect.right);
        assert!(moved.1 >= b.rect.top && moved.1 + moved.3 <= b.rect.bottom);
        assert_eq!(v.surface, v.size, "compact surface matches the window, not the monitor");
        let (rpx, rpy) = (tx - moved.0, ty - moved.1);
        v.input(pack(WM_LBUTTONUP, rpx, rpy));
        unsafe { let _ = ReleaseCapture(); }
        let end = v.compact_rect();
        assert!(end.0 >= b.rect.left && end.0 + end.2 <= b.rect.right);
        drop(v);
        unsafe { let _ = DestroyWindow(owner); }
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
        assert!(pdf_magic(b"%PDF-1.7\n"));
        assert!(pdf_magic(b"junk\r\n%PDF-1.4\n"));
        assert!(!pdf_magic(b"PDF is not a header"));
        let late = [vec![b' '; 1100], b"%PDF-1.4".to_vec()].concat();
        assert!(!pdf_magic(&late), "header must be within the first 1024 bytes");
    }

    #[test]
    fn file_preview_ignores_misleading_extensions() {
        // Exercise wrapping even on machines with a short temporary directory.
        let dir = std::env::temp_dir().join(format!("nock-preview-{}", std::process::id()))
            .join("long-path-".repeat(10));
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
        assert!(!fake.plain && fake.image.is_none() && !fake.pdf);
        assert!(fake.lines.len() > 1);
        assert_eq!(fake.lines.concat(), binary.to_string_lossy());
        let renamed = read(&text_image);
        assert!(renamed.plain && renamed.lines[0] == "其实是文本");
        let picture = read(&pic);
        assert!(!picture.plain && picture.image.is_some());
        let fake_pdf = dir.join("report.txt");
        std::fs::write(&fake_pdf, b"%PDF-1.4\nnot really a pdf").unwrap();
        let pdf = read(&fake_pdf);
        assert!(pdf.pdf && pdf.lines.is_empty() && !pdf.plain && pdf.image.is_none());
        // PDF-compatible Illustrator files are recognized by their header alone.
        let ai_pdf = dir.join("artwork.ai");
        std::fs::write(&ai_pdf, b"%PDF-1.6\n%....").unwrap();
        assert!(read(&ai_pdf).pdf);
        // Illustrator files saved without PDF compatibility cannot be rendered.
        let ai_raw = dir.join("private.ai");
        std::fs::write(&ai_raw, [0x25, 0x21, 0x50, 0x53, 0x00, 0x01, 0x02, 0x03, 0xff]).unwrap();
        let raw = read(&ai_raw);
        assert!(!raw.pdf && !raw.plain && raw.lines.iter().any(|l| l.contains("PDF 兼容")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "Windows PDF/WIC hidden preview, image focus, async copy and page cancellation; no clipboard writes"]
    fn document_preview_operations_keep_page_and_copy_state_consistent() {
        unsafe {windows::Win32::System::Com::CoInitializeEx(None,windows::Win32::System::Com::COINIT_APARTMENTTHREADED).ok().unwrap();}
        for extension in ["ai","pdf"] {
        let path=std::env::temp_dir().join(format!("Nock-Document-Viewer-{}.{extension}",std::process::id()));
        std::fs::write(&path,sample_pdf()).unwrap();
        let owner=unsafe {CreateWindowExW(WS_EX_TOOLWINDOW,w!("Static"),w!(""),WS_POPUP,-32000,-32000,10,10,None,None,None,None).unwrap()};
        let data=FileData::read(path.to_str().unwrap());
        let bounds=RECT{left:0,top:0,right:960,bottom:640};
        let mut v=Viewer::from_file(owner,bounds,data,false,(1,1),None).unwrap();
        v.set_image_focus(true);
        let pump=|v:&mut Viewer| {
            let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
            while v.pdf.as_ref().is_some_and(|p|p.is_pending()) {
                assert!(std::time::Instant::now()<deadline);
                std::thread::sleep(std::time::Duration::from_millis(3));v.poll_render();
            }
        };
        pump(&mut v);assert!(v.image_focused() && v.editable_image());
        v.set_document_copy_dpi(300);
        let size=super::page_image::dimensions(v.pdf.as_ref().unwrap().size,300).unwrap();
        assert!(v.image_key(ImageKey::Right));assert_eq!(v.orientation.turns,1);
        assert!(v.image_key(ImageKey::Fit));assert!(v.actual_size);
        assert!(v.image_key(ImageKey::Copy));
        let deadline=std::time::Instant::now()+std::time::Duration::from_secs(15);
        let reply=loop {
            if let Some(reply)=v.copier.as_mut().unwrap().poll(){break reply;}
            assert!(std::time::Instant::now()<deadline);std::thread::sleep(std::time::Duration::from_millis(3));
        };
        assert!(reply.prepared.is_some());assert_eq!(reply.dimensions,Some((size.1,size.0)));drop(reply);
        assert!(v.image_key(ImageKey::Copy));assert!(v.turn_page(1));
        assert_eq!(v.orientation,Orientation::default());assert!(!v.actual_size);
        assert!(!v.copier.as_ref().unwrap().pending());assert!(v.copier.as_mut().unwrap().poll().is_none());
        pump(&mut v);assert!(v.image_focused() && v.editable_image());
        assert_eq!(v.pdf.as_ref().unwrap().page,1);
        drop(v);unsafe {let _=DestroyWindow(owner);}let _=std::fs::remove_file(path);
        }
    }

    fn sample_pdf() -> Vec<u8> {
        let page1 = "BT /F1 24 Tf 24 350 Td (Page One) Tj ET";
        let page2 = "BT /F1 24 Tf 24 250 Td (Page Two) Tj ET";
        let objects: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 7 0 R >> >> /Contents 5 0 R >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Resources << /Font << /F1 7 0 R >> >> /Contents 6 0 R >>".into(),
            format!("<< /Length {} >>\nstream\n{page1}\nendstream", page1.len()),
            format!("<< /Length {} >>\nstream\n{page2}\nendstream", page2.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
        }
        let xref = pdf.len();
        pdf.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
        for off in &offsets {
            pdf.push_str(&format!("{off:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        ));
        pdf.into_bytes()
    }

    #[test]
    #[ignore = "requires Windows.Data.Pdf and a hidden owner window"]
    fn pdf_preview_renders_and_turns_pages() {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let dir = std::env::temp_dir().join(format!("nock-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.pdf");
        std::fs::write(&path, sample_pdf()).unwrap();
        let owner = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap()
        };
        let bounds = RECT { left: 0, top: 0, right: 1200, bottom: 800 };
        let mut worker = crate::background::Latest::new(HWND::default(), 0, |path: String| FileData::read(&path)).unwrap();
        worker.submit(path.to_string_lossy().into_owned());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let data = loop {
            if let Some(data) = worker.poll() { break data; }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(data.document.is_some(), "PDF must open on its background worker");
        let mut v = Viewer::from_file(owner, bounds, data, false, (1, 1), None).unwrap();
        let pump = |v: &mut Viewer| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while v.pdf.as_ref().is_some_and(|p| p.is_pending()) {
                assert!(std::time::Instant::now() < deadline, "PDF render timed out");
                std::thread::sleep(std::time::Duration::from_millis(5));
                // Drive the real render timer path through the viewer window.
                let mut event = MSG::default();
                unsafe {
                    SendMessageW(v.hwnd, WM_TIMER, Some(WPARAM(RENDER)), Some(LPARAM(0)));
                    while PeekMessageW(&mut event, Some(owner), WM_VIEW_INPUT, WM_VIEW_INPUT, PM_REMOVE).as_bool() {
                        v.input(event.lParam.0);
                    }
                }
            }
        };
        assert!(v.pdf.is_some() && v.image.is_none(), "page renders asynchronously");
        assert!(v.lines.iter().any(|l| l.contains("正在渲染")), "{:?}", v.lines);
        pump(&mut v);
        assert!(v.pdf.is_some() && v.image.is_some(), "PDF page should render through the image pipeline");
        assert!(v.lines.is_empty(), "{:?}", v.lines);
        let p = v.pdf.as_ref().unwrap();
        assert_eq!((p.pages, p.page), (2, 0));
        let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1;
        // PdfPage.Size() reports 96-DPI DIPs: a 300 x 400 pt page is 400 x 533.3 DIP.
        assert!(close(v.original, (400., 533.3333)), "{:?}", v.original);
        assert!(v.page_bar().is_some());
        assert!(v.buttons().iter().any(|b| b.0 == Action::Page(1)));
        let click = |v: &mut Viewer, x: i32, y: i32| {
            let lp = LPARAM((x as isize) | ((y as isize) << 16));
            for msg in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
                let mut event = MSG::default();
                unsafe {
                    SendMessageW(v.hwnd, msg, None, Some(lp));
                    assert!(PeekMessageW(&mut event, Some(owner), WM_VIEW_INPUT, WM_VIEW_INPUT, PM_REMOVE).as_bool());
                }
                v.input(event.lParam.0);
            }
        };
        let next = v.page_buttons().into_iter().find(|b| b.0 == Action::Page(1)).unwrap().1;
        click(&mut v, next.cx() as i32, next.cy() as i32);
        assert_eq!(v.pdf.as_ref().unwrap().page, 1, "page button click should turn the page");
        assert!(close(v.original, (533.3333, 400.)), "{:?}", v.original);
        pump(&mut v);
        assert!(v.image.is_some());
        assert!(!v.turn_page(1));
        assert!(v.turn_page(-1));
        assert_eq!(v.pdf.as_ref().unwrap().page, 0);
        assert!(close(v.original, (400., 533.3333)), "{:?}", v.original);
        pump(&mut v);
        assert!(v.image.is_some());
        assert!(!v.turn_page(-1));
        // Zooming past the rendered page resolution re-renders it sharper.
        let before = v.pdf.as_ref().unwrap().rendered().0;
        let (w, h) = v.dims();
        for _ in 0..6 {
            v.magnify(w / 2., h / 2., Some(1.5));
        }
        pump(&mut v);
        assert!(v.pdf.as_ref().unwrap().rendered().0 > before, "expected a sharper page render");
        drop(v);
        unsafe { let _ = DestroyWindow(owner); }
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
    #[test]
    fn edge_zone_marks_borders_and_corners() {
        let (w, h) = (800., 564.);
        assert_eq!(edge_zone(w, h, 400., 300.), 0);
        assert_eq!(edge_zone(w, h, 2., 300.), 1);
        assert_eq!(edge_zone(w, h, 798., 300.), 2);
        assert_eq!(edge_zone(w, h, 400., 3.), 4);
        assert_eq!(edge_zone(w, h, 400., 562.), 8);
        assert_eq!(edge_zone(w, h, 1., 1.), 5);
        assert_eq!(edge_zone(w, h, 799., 563.), 10);
        assert_eq!(edge_zone(w, h, 799., 1.), 6);
        assert_eq!(edge_zone(w, h, 1., 563.), 9);
    }
    #[test]
    fn dragging_moves_and_resizes_within_the_monitor() {
        let mon = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let start = (560, 258, 800, 564);
        assert_eq!(move_rect(mon, start, 40, -20), (600, 238, 800, 564));
        // Stops at the monitor edges instead of leaving the screen.
        assert_eq!(move_rect(mon, start, 5000, -5000), (1120, 0, 800, 564));
        assert_eq!(move_rect(mon, start, -5000, 5000), (0, 516, 800, 564));
        // Right/bottom edges grow and clamp to the monitor.
        assert_eq!(
            resize_rect(mon, 1., start, 2 | 8, 100, 50),
            (560, 258, 900, 614)
        );
        assert_eq!(
            resize_rect(mon, 1., start, 2 | 8, 5000, 5000),
            (560, 258, 1360, 822)
        );
        // Left/top edges move the origin and stop at the minimum size.
        assert_eq!(
            resize_rect(mon, 1., start, 1 | 4, 60, 40),
            (620, 298, 740, 524)
        );
        assert_eq!(
            resize_rect(mon, 1., start, 1 | 4, 5000, 5000),
            (940, 542, 420, 280)
        );
        // A saved placement on another monitor is clamped into this one.
        assert_eq!(
            clamp_compact(mon, 1., (300, 200), (-900, 40)),
            ((420, 280), (0, 40))
        );
    }
}
