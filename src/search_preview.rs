//! Preview pane drawn to the right of the global search card.
//!
//! It reuses the file classification from `app::viewer` and the asynchronous
//! PDF/AI renderer from `app::pdf`, but paints into the search card's existing
//! Direct2D surface so switching results stays fast.

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;

use crate::app::pdf::Pdf;
use crate::app::viewer::FileData;
use crate::gfx::{Align, Color, Gfx, ImageSource, Rect};

/// Preferred logical pane width.
pub(crate) const WIDTH: f32 = 520.0;
/// Smallest pane the layout accepts before hiding the preview.
pub(crate) const MIN_WIDTH: f32 = 300.0;

const INSET: f32 = 10.0;
const CAPTION_H: f32 = 30.0;
const ROW_H: f32 = 20.0;

const BORDER: Color = Color::white(0.12);
const T1: Color = Color::white(0.96);
const T2: Color = Color::white(0.62);
const T3: Color = Color::white(0.38);
const CANVAS: Color = Color::rgb(13, 13, 13);

fn fit_rect(area: Rect, iw: f32, ih: f32) -> Rect {
    if iw <= 0.0 || ih <= 0.0 {
        return area;
    }
    let k = (area.w / iw).min(area.h / ih);
    let (w, h) = (iw * k, ih * k);
    Rect::new(area.x + (area.w - w) / 2.0, area.y + (area.h - h) / 2.0, w, h)
}

/// Area that holds the page or picture (above the caption line).
fn image_area(rect: Rect) -> Rect {
    Rect::new(
        rect.x + INSET,
        rect.y + INSET,
        (rect.w - 2.0 * INSET).max(10.0),
        (rect.h - 2.0 * INSET - CAPTION_H).max(10.0),
    )
}

/// Re-wrap already decoded text lines for the narrower pane.
fn wrap_lines(lines: &[String], width: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let mut chunk = String::new();
        let mut units = 0;
        for c in line.chars() {
            let n = if c == '\t' {
                4
            } else if c.is_ascii() {
                1
            } else {
                2
            };
            if units + n > width && !chunk.is_empty() {
                out.push(std::mem::take(&mut chunk));
                units = 0;
            }
            chunk.push(c);
            units += n;
        }
        out.push(chunk);
    }
    out
}

pub(crate) struct Preview {
    pub(crate) path: String,
    data: FileData,
    source: Option<ImageSource>,
    pdf: Option<Pdf>,
    bitmap: Option<ID2D1Bitmap>,
    bitmap_px: (u32, u32),
    original: (f32, f32),
    scroll: usize,
}

impl Preview {
    pub(crate) fn start(path: &str, gfx: &Gfx, pane_w: f32, pane_h: f32, scale: f32) -> Self {
        let data = FileData::read(path);
        let mut out = Self {
            path: path.into(),
            data,
            source: None,
            pdf: None,
            bitmap: None,
            bitmap_px: (0, 0),
            original: (1.0, 1.0),
            scroll: 0,
        };
        let pane = Rect::new(0.0, 0.0, pane_w, pane_h);
        if out.data.pdf {
            match Pdf::open(path) {
                Some(mut doc) => {
                    let area = image_area(pane);
                    let fit = fit_rect(area, doc.size.0, doc.size.1);
                    let fit_px = (fit.w * scale).round().max(1.0) as u32;
                    let width = crate::app::pdf::initial_width(fit_px, doc.size);
                    if doc.start_render(width) {
                        out.original = doc.size;
                        out.pdf = Some(doc);
                    } else {
                        out.data.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
                    }
                }
                None => {
                    out.data.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
                }
            }
        } else if let Some(bytes) = out.data.image.take() {
            match gfx.image_source(&bytes, 8192) {
                Ok(src) => {
                    out.original = (src.width as f32, src.height as f32);
                    out.source = Some(src);
                }
                Err(_) => {
                    if out.data.lines.is_empty() {
                        out.data.lines =
                            vec!["图片无法解码或超过预览限制（16 MB，6400 万像素）".into()];
                    }
                }
            }
        } else {
            let units = (((pane_w - 2.0 * INSET - 16.0) / 6.5).floor() as usize).clamp(24, 80);
            out.data.lines = wrap_lines(&out.data.lines, units);
        }
        out
    }

    pub(crate) fn pending(&self) -> bool {
        self.pdf.as_ref().is_some_and(|p| p.is_pending())
    }

    /// Polls the asynchronous PDF render; returns true while it is still running.
    pub(crate) fn poll(&mut self, gfx: &Gfx) -> bool {
        let Some(p) = self.pdf.as_mut() else { return false };
        if !p.is_pending() {
            return false;
        }
        if let Some(bytes) = p.poll() {
            match gfx.image_source(&bytes, 8192) {
                Ok(src) => {
                    self.original = p.size;
                    self.source = Some(src);
                    self.bitmap = None;
                    self.bitmap_px = (0, 0);
                }
                Err(_) => {
                    p.fail();
                    self.data.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
                }
            }
        } else if !p.is_pending() && p.failed() {
            self.data.lines = vec!["PDF 无法预览（可能已加密或文件损坏）".into()];
        }
        p.is_pending()
    }

    /// Scrolls the text preview by `delta` lines; returns true when it moved.
    pub(crate) fn scroll_by(&mut self, delta: isize, pane_h: f32) -> bool {
        if self.source.is_some() || self.pdf.is_some() {
            return false;
        }
        let rows = ((pane_h - 2.0 * INSET - 58.0) / ROW_H).floor().max(1.0) as usize;
        let max = self.data.lines.len().saturating_sub(rows);
        let next = (self.scroll as isize + delta).clamp(0, max as isize) as usize;
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    /// Draws the pane content in logical coordinates inside the shared card.
    pub(crate) fn paint(&mut self, g: &Gfx, rect: Rect, scale: f32, accent: Color) {
        let f = &g.fonts;
        g.clipped(rect, || {
            let inner = Rect::new(
                rect.x + INSET,
                rect.y + INSET,
                (rect.w - 2.0 * INSET).max(10.0),
                (rect.h - 2.0 * INSET).max(10.0),
            );
            if let Some(src) = &self.source {
                let area = image_area(rect);
                g.fill_rrect(area, 8.0, CANVAS);
                let fit = fit_rect(area, self.original.0, self.original.1);
                let tw = ((fit.w * scale).round() as u32).max(1);
                let th = ((fit.h * scale).round() as u32).max(1);
                if self.bitmap.is_none() || self.bitmap_px != (tw, th) {
                    if let Ok(bmp) = g.image_bitmap(src, tw, th) {
                        self.bitmap = Some(bmp);
                        self.bitmap_px = (tw, th);
                    }
                }
                if let Some(bmp) = &self.bitmap {
                    g.draw_bitmap(bmp, fit, 4.0, 1.0);
                }
                let cap = Rect::new(
                    inner.x + 2.0,
                    rect.y + rect.h - INSET - CAPTION_H,
                    inner.w - 4.0,
                    CAPTION_H - 2.0,
                );
                let right_w = 110.0_f32.min(cap.w * 0.45);
                g.text(
                    &self.data.title,
                    Rect::new(cap.x, cap.y, (cap.w - right_w - 8.0).max(10.0), cap.h),
                    &f.small,
                    T1,
                    Align::Left,
                );
                let right = match &self.pdf {
                    Some(p) if p.pages > 1 => format!("第 {} / {} 页", p.page + 1, p.pages),
                    _ => format!("{:.0} × {:.0}", self.original.0, self.original.1),
                };
                g.text(
                    &right,
                    Rect::new(cap.x + cap.w - right_w, cap.y, right_w, cap.h),
                    &f.tiny,
                    T3,
                    Align::Right,
                );
            } else if self.pdf.as_ref().is_some_and(|p| p.is_pending()) {
                let area = image_area(rect);
                g.fill_rrect(area, 8.0, CANVAS);
                g.text("正在渲染…", area, &f.small, T2, Align::Center);
            } else {
                let head = Rect::new(inner.x + 4.0, inner.y + 2.0, inner.w - 8.0, 26.0);
                g.text(&self.data.title, head, &f.body, T1, Align::Left);
                let info = Rect::new(inner.x + 4.0, inner.y + 28.0, inner.w - 8.0, 18.0);
                g.text(&self.data.info, info, &f.tiny, T2, Align::Left);
                g.fill_rrect(
                    Rect::new(inner.x + 4.0, inner.y + 50.0, inner.w - 8.0, 1.0),
                    0.0,
                    BORDER,
                );
                let body = Rect::new(
                    inner.x + 4.0,
                    inner.y + 58.0,
                    inner.w - 8.0,
                    (inner.h - 58.0).max(ROW_H),
                );
                let rows = (body.h / ROW_H).floor().max(1.0) as usize;
                let total = self.data.lines.len();
                self.scroll = self.scroll.min(total.saturating_sub(rows));
                for (i, line) in self
                    .data
                    .lines
                    .iter()
                    .skip(self.scroll)
                    .take(rows)
                    .enumerate()
                {
                    g.text(
                        line,
                        Rect::new(body.x, body.y + i as f32 * ROW_H, body.w - 8.0, ROW_H),
                        &f.small,
                        T1,
                        Align::Left,
                    );
                }
                if total > rows {
                    let track = Rect::new(inner.x + inner.w - 5.0, body.y, 3.0, body.h);
                    g.fill_rrect(track, 1.5, Color::white(0.06));
                    let thumb_h = (body.h * rows as f32 / total as f32).max(18.0);
                    let t = self.scroll as f32 / (total - rows) as f32;
                    let thumb = Rect::new(
                        track.x,
                        body.y + (body.h - thumb_h) * t,
                        3.0,
                        thumb_h,
                    );
                    g.fill_rrect(thumb, 1.5, accent.fade(0.7));
                }
            }
        });
    }
}
