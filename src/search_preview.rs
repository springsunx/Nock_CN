//! Preview pane drawn to the right of the global search card.
//!
//! It reuses the file classification from `app::viewer` and the asynchronous
//! PDF/AI renderer from `app::pdf`, but paints into the search card's existing
//! Direct2D surface so switching results stays fast.

#[cfg(all(test,feature = "psd-preview"))]
#[path = "app/psd/search_tests.rs"]
mod psd_tests;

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

/// Zoom limits for pictures and PDF pages (1.0 = fitted to the pane).
const MAX_ZOOM: f32 = 16.0;
const ZOOM_STEP: f32 = 1.25;
/// Cap the device-pixel bitmap built for a zoomed picture so large zoom steps
/// stay responsive; Direct2D stretches it smoothly beyond this.
const BITMAP_EDGE: f32 = 4096.0;
const BITMAP_PIXELS: f32 = 12_000_000.0;
/// Drawn scrollbar width and how far around it clicks still grab the thumb.
const SCROLLBAR_W: f32 = 4.0;
const SCROLLBAR_HIT: f32 = 5.0;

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

/// Body rectangle for text lines inside a pane rect.
fn text_body(rect: Rect) -> Rect {
    let inner = Rect::new(
        rect.x + INSET,
        rect.y + INSET,
        (rect.w - 2.0 * INSET).max(10.0),
        (rect.h - 2.0 * INSET).max(10.0),
    );
    Rect::new(
        inner.x + 4.0,
        inner.y + 58.0,
        (inner.w - 8.0).max(10.0),
        (inner.h - 58.0).max(ROW_H),
    )
}

fn text_rows(body: Rect) -> usize {
    (body.h / ROW_H).floor().max(1.0) as usize
}

/// Scrollbar track, thumb and maximum first-line index; None when all lines fit.
fn scrollbar(body: Rect, total: usize, rows: usize, scroll: usize) -> Option<(Rect, Rect, usize)> {
    if total <= rows {
        return None;
    }
    let track = Rect::new(body.x + body.w - 1.0, body.y, SCROLLBAR_W, body.h);
    let max = total - rows;
    let thumb_h = (body.h * rows as f32 / total as f32).max(18.0).min(body.h);
    let t = scroll.min(max) as f32 / max as f32;
    let thumb = Rect::new(
        track.x,
        body.y + (body.h - thumb_h) * t,
        track.w,
        thumb_h,
    );
    Some((track, thumb, max))
}

/// Maps a pointer y position (minus the grab offset inside the thumb) to a scroll line.
fn scroll_from_y(body: Rect, thumb_h: f32, grab: f32, y: f32, max: usize) -> usize {
    let travel = (body.h - thumb_h).max(0.0);
    if travel <= 0.0 || max == 0 {
        return 0;
    }
    let t = ((y - grab - body.y) / travel).clamp(0.0, 1.0);
    (t * max as f32).round() as usize
}

/// Keeps a zoomed picture covering the area: no empty gap along an axis where
/// it is larger, and centered where it is smaller.
fn clamp_pan(area: Rect, fit: Rect, zoom: f32, pan: (f32, f32)) -> (f32, f32) {
    let max_x = ((fit.w * zoom - area.w) / 2.0).max(0.0);
    let max_y = ((fit.h * zoom - area.h) / 2.0).max(0.0);
    (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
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

#[derive(Clone, Copy)]
enum Drag {
    /// Moving a zoomed picture: pointer start and pan at that moment.
    Pan { start: (f32, f32), pan: (f32, f32) },
    /// Dragging the scrollbar thumb; distance from the thumb top to the pointer.
    Scroll { grab: f32 },
}

pub(crate) struct Preview {
    pub(crate) path: String,
    data: FileData,
    source: Option<ImageSource>,
    pdf: Option<Pdf>,
    #[cfg(feature = "psd-preview")]
    psd: Option<crate::app::psd::Detail>,
    bitmap: Option<ID2D1Bitmap>,
    bitmap_px: (u32, u32),
    original: (f32, f32),
    scale: f32,
    /// Pane size in logical pixels (updated while painting).
    pane: (f32, f32),
    /// Zoom multiplier (1.0 fits the image area) and center offset in logical pixels.
    zoom: f32,
    pan: (f32, f32),
    drag: Option<Drag>,
    scroll: usize,
}

impl Preview {
    pub(crate) fn start(path: &str, _gfx: &Gfx, pane_w: f32, pane_h: f32, scale: f32) -> Self {
        let data = FileData::loading(path);
        Self {
            path: path.into(),
            data,
            source: None,
            pdf: None,
            #[cfg(feature = "psd-preview")]
            psd: None,
            bitmap: None,
            bitmap_px: (0, 0),
            original: (1.0, 1.0),
            scale,
            pane: (pane_w, pane_h),
            zoom: 1.0,
            pan: (0.0, 0.0),
            drag: None,
            scroll: 0,
        }
    }
    pub(crate) fn apply(&mut self, mut data: FileData, gfx: &Gfx) {
        data.image = None; // CPU pixels are ready; release the encoded copy.
        self.pdf = data.document.take();
        #[cfg(feature = "psd-preview")]
        {self.psd=data.psd.take().and_then(crate::app::psd::Detail::new);}
        self.data = data;
        let out = self;
        let (pane_w, pane_h) = out.pane;
        let scale = out.scale;
        let pane = Rect::new(0.0, 0.0, pane_w, pane_h);
        if out.data.pdf {
            match out.pdf.take() {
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
        } else if let Some(image) = out.data.raster.take() {
            match gfx.source_from_raster(&image) {
                Ok(src) => {
                    out.original = out.data.display_dimensions.map(|(w,h)|(w as f32,h as f32))
                        .unwrap_or((src.width as f32, src.height as f32));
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
    }

    pub(crate) fn pending(&self) -> bool {
        #[cfg(feature = "psd-preview")]
        if self.psd.as_ref().is_some_and(|p|p.pending()) {return true;}
        self.pdf.as_ref().is_some_and(|p| p.is_pending())
    }
    #[cfg(feature = "psd-preview")]
    pub(crate) fn psd_pending(&self)->bool {self.psd.as_ref().is_some_and(|p|p.pending())}

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Polls the asynchronous PDF render; returns true while it is still running.
    pub(crate) fn poll(&mut self, gfx: &Gfx) -> bool {
        #[cfg(feature = "psd-preview")]
        if let Some(psd)=&mut self.psd {psd.poll(gfx);return psd.pending();}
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
        // While zoomed, ask for a sharper page if the finished render is still
        // below the displayed pixel size.
        if !p.is_pending() && !p.failed() && self.source.is_some() {
            let pane = Rect::new(0.0, 0.0, self.pane.0, self.pane.1);
            let area = image_area(pane);
            let fit = fit_rect(area, self.original.0, self.original.1);
            self.request_pdf_detail(area, fit);
        }
        self.pdf.as_ref().is_some_and(|p| p.is_pending())
    }

    /// Re-renders a zoomed PDF page when the displayed pixel width exceeds the
    /// current bitmap; the existing bitmap stays visible until it arrives.
    fn request_pdf_detail(&mut self, area: Rect, fit: Rect) {
        let _ = area;
        let Some(p) = self.pdf.as_mut() else { return };
        if p.failed() || p.is_pending() {
            return;
        }
        let want_px = (fit.w * self.zoom * self.scale).round().max(1.0) as u32;
        let rendered = p.rendered().0;
        if want_px > rendered {
            let want = want_px
                .max(rendered + rendered / 2)
                .min(crate::app::pdf::max_width(p.size));
            if want > rendered {
                p.start_render(want);
            }
        }
    }

    /// Handles a mouse wheel notch over the pane: zooms pictures/PDF pages
    /// around the pointer, or scrolls text. Returns true when it changed.
    pub(crate) fn wheel(&mut self, pane_w: f32, pane_h: f32, x: f32, y: f32, up: bool) -> bool {
        let pane = Rect::new(0.0, 0.0, pane_w, pane_h);
        if self.source.is_some() {
            let area = image_area(pane);
            if !area.contains(x, y) {
                return false;
            }
            let fit = fit_rect(area, self.original.0, self.original.1);
            let old = self.zoom;
            let k = if up { ZOOM_STEP } else { 1.0 / ZOOM_STEP };
            let next = (old * k).clamp(1.0, MAX_ZOOM);
            if (next - old).abs() < 0.0001 {
                return false;
            }
            // Keep the point under the pointer fixed while scaling.
            let old_cx = area.x + area.w / 2.0 + self.pan.0;
            let old_cy = area.y + area.h / 2.0 + self.pan.1;
            let ratio = next / old;
            let cx = x - (x - old_cx) * ratio;
            let cy = y - (y - old_cy) * ratio;
            self.zoom = next;
            self.pan = clamp_pan(
                area,
                fit,
                next,
                (cx - (area.x + area.w / 2.0), cy - (area.y + area.h / 2.0)),
            );
            self.bitmap = None;
            self.bitmap_px = (0, 0);
            self.request_pdf_detail(area, fit);
            return true;
        }
        let body = text_body(pane);
        let rows = text_rows(body);
        let max = self.data.lines.len().saturating_sub(rows);
        let delta = if up { -3 } else { 3 };
        let next = (self.scroll as isize + delta).clamp(0, max as isize) as usize;
        let moved = next != self.scroll;
        self.scroll = next;
        moved
    }

    /// Starts panning a zoomed picture or dragging the scrollbar thumb when the
    /// pointer goes down on it. Returns true when the drag started.
    pub(crate) fn pointer_down(&mut self, pane_w: f32, pane_h: f32, x: f32, y: f32) -> bool {
        let pane = Rect::new(0.0, 0.0, pane_w, pane_h);
        if self.source.is_some() {
            let area = image_area(pane);
            if !area.contains(x, y) || self.zoom <= 1.0001 {
                return false;
            }
            let fit = fit_rect(area, self.original.0, self.original.1);
            if fit.w * self.zoom <= area.w + 0.5 && fit.h * self.zoom <= area.h + 0.5 {
                return false;
            }
            self.drag = Some(Drag::Pan {
                start: (x, y),
                pan: self.pan,
            });
            return true;
        }
        if self.pdf.as_ref().is_some_and(|p| p.is_pending()) {
            return false;
        }
        let body = text_body(pane);
        let rows = text_rows(body);
        let total = self.data.lines.len();
        let Some((track, thumb, max)) = scrollbar(body, total, rows, self.scroll) else {
            return false;
        };
        if x < track.x - SCROLLBAR_HIT
            || x > track.x + track.w + SCROLLBAR_HIT
            || y < body.y - 2.0
            || y > body.y + body.h + 2.0
        {
            return false;
        }
        let grab = if y >= thumb.y && y <= thumb.y + thumb.h {
            y - thumb.y
        } else {
            thumb.h / 2.0
        };
        self.drag = Some(Drag::Scroll { grab });
        self.scroll = scroll_from_y(body, thumb.h, grab, y, max);
        true
    }

    /// Updates an active drag; returns true when the view changed.
    pub(crate) fn pointer_move(&mut self, pane_w: f32, pane_h: f32, x: f32, y: f32) -> bool {
        let pane = Rect::new(0.0, 0.0, pane_w, pane_h);
        match self.drag {
            Some(Drag::Pan { start, pan }) => {
                if self.source.is_none() {
                    self.drag = None;
                    return false;
                }
                let area = image_area(pane);
                let fit = fit_rect(area, self.original.0, self.original.1);
                let next = clamp_pan(area, fit, self.zoom, (pan.0 + x - start.0, pan.1 + y - start.1));
                let moved = next != self.pan;
                self.pan = next;
                moved
            }
            Some(Drag::Scroll { grab }) => {
                let body = text_body(pane);
                let rows = text_rows(body);
                let total = self.data.lines.len();
                let Some((_, thumb, max)) = scrollbar(body, total, rows, self.scroll) else {
                    return false;
                };
                let next = scroll_from_y(body, thumb.h, grab, y, max);
                let moved = next != self.scroll;
                self.scroll = next;
                moved
            }
            None => false,
        }
    }

    /// Ends an active drag; returns true when there was one.
    pub(crate) fn pointer_up(&mut self) -> bool {
        self.drag.take().is_some()
    }

    /// Destination rectangle of the picture at the current zoom and pan.
    fn image_dest(&self, area: Rect, fit: Rect) -> Rect {
        let w = fit.w * self.zoom;
        let h = fit.h * self.zoom;
        let cx = area.x + area.w / 2.0 + self.pan.0;
        let cy = area.y + area.h / 2.0 + self.pan.1;
        Rect::new(cx - w / 2.0, cy - h / 2.0, w, h)
    }

    /// Draws the pane content in logical coordinates inside the shared card.
    pub(crate) fn paint(&mut self, g: &Gfx, rect: Rect, scale: f32, accent: Color) {
        let f = &g.fonts;
        self.pane = (rect.w, rect.h);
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
                let dest = self.image_dest(area, fit);
                #[cfg(feature = "psd-preview")]
                if let Some(psd)=&mut self.psd {psd.poll(g);psd.request(dest,area,scale);}
                let mut tw = ((dest.w * scale).round() as u32).max(1);
                let mut th = ((dest.h * scale).round() as u32).max(1);
                let shrink = (BITMAP_EDGE / tw.max(th) as f32)
                    .min((BITMAP_PIXELS / (tw as f32 * th as f32)).sqrt())
                    .min(1.0);
                #[cfg(feature = "psd-preview")]
                let shrink=if self.psd.is_some() {
                    shrink.min(crate::app::psd::PREVIEW_EDGE as f32/tw.max(th) as f32)
                } else {shrink};
                if shrink < 1.0 {
                    tw = ((tw as f32 * shrink).round() as u32).max(1);
                    th = ((th as f32 * shrink).round() as u32).max(1);
                }
                if self.bitmap.is_none() || self.bitmap_px != (tw, th) {
                    if let Ok(bmp) = g.image_bitmap(src, tw, th) {
                        self.bitmap = Some(bmp);
                        self.bitmap_px = (tw, th);
                    }
                }
                if let Some(bmp) = &self.bitmap {
                    g.clipped_rrect(area, 8.0, || {
                        g.draw_bitmap(bmp, dest, 4.0, 1.0);
                        #[cfg(feature = "psd-preview")]
                        if let Some(psd)=&self.psd {psd.draw(g,dest);}
                    });
                }
                let cap = Rect::new(
                    inner.x + 2.0,
                    rect.y + rect.h - INSET - CAPTION_H,
                    inner.w - 4.0,
                    CAPTION_H - 2.0,
                );
                let right_w = 150.0_f32.min(cap.w * 0.55);
                g.text(
                    &self.data.title,
                    Rect::new(cap.x, cap.y, (cap.w - right_w - 8.0).max(10.0), cap.h),
                    &f.small,
                    T1,
                    Align::Left,
                );
                let zoomed = self.zoom > 1.005;
                #[allow(unused_mut)]
                let mut right = match &self.pdf {
                    Some(p) if p.pages > 1 && zoomed => {
                        format!("第 {} / {} 页 · {:.0}%", p.page + 1, p.pages, self.zoom * 100.0)
                    }
                    Some(p) if p.pages > 1 => format!("第 {} / {} 页", p.page + 1, p.pages),
                    _ if zoomed => format!("{:.0}%", self.zoom * 100.0),
                    _ => format!("{:.0} × {:.0}", self.original.0, self.original.1),
                };
                #[cfg(feature = "psd-preview")]
                if let Some(psd)=&self.psd {
                    if psd.failed() {right="细节读取失败".into();}
                    else if psd.pending() {right="正在读取细节…".into();}
                }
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
                let body = text_body(rect);
                let rows = text_rows(body);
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
                if let Some((track, thumb, _)) = scrollbar(body, total, rows, self.scroll) {
                    let active = matches!(self.drag, Some(Drag::Scroll { .. }));
                    g.fill_rrect(track, SCROLLBAR_W / 2.0, Color::white(0.06));
                    g.fill_rrect(
                        thumb,
                        SCROLLBAR_W / 2.0,
                        accent.fade(if active { 1.0 } else { 0.7 }),
                    );
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; only a temporary image is read"]
    fn search_pane_installs_background_pixels_without_decoding_on_ui() {
        use windows::Win32::{Foundation::HWND, System::Com::*};
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap(); }
        let path = std::path::PathBuf::from(profile).join("picture.txt");
        std::fs::copy("assets/icon256.png", &path).unwrap();
        let path = path.to_string_lossy().into_owned();
        let mut worker = crate::background::Latest::new(HWND::default(), 0, |path: String| FileData::read(&path)).unwrap();
        let gfx = Gfx::new(600, 500, 1.).unwrap();
        let mut pane = Preview::start(&path, &gfx, 520., 450., 1.);
        assert!(pane.data.loading && pane.source.is_none());
        worker.submit(path.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut data = loop {
            if let Some(data) = worker.poll() { break data; }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(data.raster.is_some());
        data.image = None; // Prove the UI only needs already-decoded pixels.
        pane.apply(data, &gfx);
        assert!(pane.source.is_some());
        gfx.begin(600, 500).unwrap();
        pane.paint(&gfx, Rect::new(0., 0., 520., 450.), 1., Color::white(1.));
        gfx.end().unwrap();
        assert!(pane.bitmap.is_some());
        let mut damaged = FileData { path: path.clone(), image: Some(b"\x89PNG\r\n\x1a\ninvalid".to_vec()), ..Default::default() };
        damaged.prepare();
        assert!(damaged.raster.is_none() && damaged.image.is_some());
        assert!(damaged.lines[0].contains("图片无法预览"));
        let mut failure = Preview::start(&path, &gfx, 520., 450., 1.);
        failure.apply(damaged, &gfx);
        assert!(failure.source.is_none() && failure.data.lines.iter().any(|line| line.contains("图片无法预览")));
        drop(failure);
        drop(pane); drop(gfx); drop(worker);
        unsafe { CoUninitialize(); }
    }

    #[test]
    fn scrollbar_drag_maps_pointer_to_lines() {
        let body = Rect::new(0.0, 100.0, 400.0, 300.0);
        let (track, thumb, max) = scrollbar(body, 120, 15, 0).unwrap();
        assert_eq!(max, 105);
        assert!(track.x > body.x + body.w - 10.0);
        assert!((thumb.y - body.y).abs() < 0.01);
        let grab = 20.0;
        assert_eq!(scroll_from_y(body, thumb.h, grab, body.y + grab, max), 0);
        let bottom = scroll_from_y(body, thumb.h, grab, body.y + body.h - thumb.h + grab, max);
        assert_eq!(bottom, max);
        let mid = scroll_from_y(
            body,
            thumb.h,
            grab,
            body.y + (body.h - thumb.h) / 2.0 + grab,
            max,
        );
        assert!((mid as isize - (max / 2) as isize).abs() <= 1);
    }

    #[test]
    fn scrollbar_hidden_when_all_lines_fit() {
        let body = Rect::new(0.0, 0.0, 400.0, 300.0);
        assert!(scrollbar(body, 10, 15, 0).is_none());
    }

    #[test]
    fn zoom_pan_stays_inside_the_area() {
        let area = Rect::new(10.0, 10.0, 500.0, 400.0);
        let fit = fit_rect(area, 1200.0, 800.0);
        // At fit zoom nothing can pan.
        assert_eq!(clamp_pan(area, fit, 1.0, (120.0, -80.0)), (0.0, 0.0));
        // Zoomed in, panning stops at the edges so no blank gap shows.
        let z = 2.0;
        let max_x = (fit.w * z - area.w) / 2.0;
        let max_y = (fit.h * z - area.h) / 2.0;
        assert!(max_x > 0.0 && max_y > 0.0);
        assert_eq!(
            clamp_pan(area, fit, z, (max_x + 50.0, -max_y - 50.0)),
            (max_x, -max_y)
        );
    }
}
