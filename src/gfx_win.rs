//! Windows backend. Rendering: Direct2D (software, GDI-compatible) + DirectWrite drawing into a
//! 32-bit premultiplied DIB that is pushed to a layered window with
//! `UpdateLayeredWindow`. Nothing here runs unless something changes on screen.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

pub use crate::gfx::{Align, Color, Rect};

/// Convert the shared geometry/colour types to their Direct2D forms.
trait D2d<T> {
    fn d2d(&self) -> T;
}
impl D2d<D2D_RECT_F> for Rect {
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}
impl D2d<D2D1_COLOR_F> for Color {
    fn d2d(&self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

/// Platform-neutral names used by the rest of the app.
pub type Font = IDWriteTextFormat;
#[allow(dead_code)]
pub type Bitmap = ID2D1Bitmap;

pub struct Fonts {
    pub tab: IDWriteTextFormat,
    pub panel_title: IDWriteTextFormat,
    pub heading: IDWriteTextFormat,
    pub timer_face: IDWriteTextFormat,
    pub media_meta: IDWriteTextFormat,
    pub icon16: IDWriteTextFormat,
    pub title: IDWriteTextFormat,
    pub body: IDWriteTextFormat,
    pub input: IDWriteTextFormat,
    pub small: IDWriteTextFormat,
    pub menu: IDWriteTextFormat,
    pub tiny: IDWriteTextFormat,
    keycap: IDWriteTextFormat,
    pub big: IDWriteTextFormat,
    pub icon14: IDWriteTextFormat,
    pub icon18: IDWriteTextFormat,
    pub icon22: IDWriteTextFormat,
}

// ----------------------------------------------------------------------- Gfx

/// A decoded preview image kept as an in-memory WIC bitmap so the viewer can
/// re-scale it with a high-quality filter whenever the zoom or window changes.
pub struct ImageSource {
    bitmap: IWICBitmap,
    pub width: u32,
    pub height: u32,
}

/// CPU pixels may cross worker threads; Direct2D/WIC surfaces stay on their owner.
#[derive(Clone)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}
impl Raster {
    fn validate(&self) -> Result<()> {
        Self::validate_pixels(self.width, self.height, &self.pixels)
    }
    fn validate_pixels(width: u32, height: u32, bytes: &[u8]) -> Result<()> {
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > 64_000_000 || bytes.len() as u64 != pixels * 4 {
            return Err(Error::from(E_INVALIDARG));
        }
        Ok(())
    }
}
impl ImageSource {
    pub fn pixels(&self) -> Result<Raster> {
        let mut pixels = vec![0; self.width as usize * self.height as usize * 4];
        unsafe { self.bitmap.CopyPixels(std::ptr::null(), self.width * 4, &mut pixels)?; }
        Ok(Raster { width: self.width, height: self.height, pixels })
    }
}

fn preview_bitmap_props() -> D2D1_BITMAP_PROPERTIES {
    D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    }
}

pub struct Gfx {
    key_labels: [std::cell::OnceCell<Option<KeyLabel>>; 3],
    d2d: ID2D1Factory,
    dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    memdc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
    pub fonts: Fonts,
    /// whole-window opacity used by `present` (255 = solid); lets a window fade
    alpha: std::cell::Cell<u8>,
    caret: std::cell::Cell<Option<Rect>>,
    /// Backing bitmap size in physical pixels.
    dims: (i32, i32),
}

struct KeyLabel {
    layout: IDWriteTextLayout,
    cx: f32,
    cy: f32,
}

impl Gfx {
    /// `max_w` / `max_h` are the largest window size in *physical* pixels.
    pub fn new(max_w: i32, max_h: i32, scale: f32) -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;

            // Memory DC + top-down 32bpp DIB.
            let memdc = CreateCompatibleDC(None);
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = max_w;
            bmi.bmiHeader.biHeight = -max_h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(memdc, dib.into());

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = d2d.CreateDCRenderTarget(&props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&Color::white(1.0).d2d(), None)?;

            let fonts = make_fonts(&dw)?;
            Ok(Gfx {
                key_labels: Default::default(),
                d2d,
                dw,
                wic,
                rt,
                brush,
                memdc,
                dib,
                old,
                fonts,
                alpha: std::cell::Cell::new(255),
                caret: std::cell::Cell::new(None),
                dims: (max_w, max_h),
            })
        }
    }

    /// Copy the backing bitmap as top-down premultiplied BGRA (also used by icon workers).
    pub fn snapshot(&self) -> (i32, i32, Vec<u8>) {
        let (w, h) = self.dims;
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        self.read_bgra(&mut buf);
        (w, h, buf)
    }

    pub(crate) fn read_bgra(&self, buf: &mut [u8]) -> bool {
        unsafe {
            let (w, h) = self.dims;
            if buf.len() != w as usize * h as usize * 4 { return false; }
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB.0;
            // GetDIBits requires the source bitmap to be deselected from its DC.
            let selected = SelectObject(self.memdc, self.old);
            let rows = GetDIBits(self.memdc, self.dib, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bmi, DIB_RGB_COLORS);
            let _ = SelectObject(self.memdc, selected);
            rows == h
        }
    }

    // ------------------------------------------------------------ frame ----

    pub fn begin(&self, pw: i32, ph: i32) -> Result<()> {
        self.caret.set(None);
        unsafe {
            let r = RECT {
                left: 0,
                top: 0,
                right: pw,
                bottom: ph,
            };
            self.rt.BindDC(self.memdc, &r)?;
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
        Ok(())
    }

    pub fn end(&self) -> Result<()> {
        unsafe { self.rt.EndDraw(None, None) }
    }

    /// Copy an opaque frame into a native window or owner-drawn control.
    pub fn blit(&self, dst: HDC, width: i32, height: i32) {
        unsafe {
            let _ = BitBlt(dst, 0, 0, width, height, Some(self.memdc), 0, 0, SRCCOPY);
        }
    }

    #[cfg(test)]
    pub fn print_dialog(&self, hwnd: HWND) {
        unsafe {
            let flags = PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND;
            SendMessageW(hwnd, WM_PRINT, Some(WPARAM(self.memdc.0 as usize)), Some(LPARAM(flags as isize)));
        }
    }

    pub fn present(&self, hwnd: HWND, x: i32, y: i32, pw: i32, ph: i32) -> Result<()> {
        unsafe {
            let dst = POINT { x, y };
            let size = SIZE { cx: pw, cy: ph };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: self.alpha.get(),
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst),
                Some(&size),
                Some(self.memdc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Set the window's opacity (0..1) right away, without redrawing it, and keep
    /// it for the next `present`.
    pub fn set_alpha(&self, hwnd: HWND, a: f32) {
        let v = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.alpha.set(v);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: v,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(hwnd, None, None, None, None, None, COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    // -------------------------------------------------------- primitives ----

    pub fn fill_rrect(&self, r: Rect, rad: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    pub fn stroke_rrect(&self, r: Rect, rad: f32, c: Color, width: f32) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: r.d2d(),
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.DrawRoundedRectangle(&rr, &self.brush, width, None);
        }
    }

    /// Filled polygon (ears, capes, tails...).
    pub fn fill_poly(&self, pts: &[(f32, f32)], c: Color) {
        if pts.len() < 3 {
            return;
        }
        unsafe {
            let Ok(geo) = self.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = geo.Open() else { return };
            sink.BeginFigure(
                windows_numerics::Vector2 { X: pts[0].0, Y: pts[0].1 },
                D2D1_FIGURE_BEGIN_FILLED,
            );
            let rest: Vec<windows_numerics::Vector2> = pts[1..]
                .iter()
                .map(|p| windows_numerics::Vector2 { X: p.0, Y: p.1 })
                .collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.brush.SetColor(&c.d2d());
            self.rt.FillGeometry(&geo, &self.brush, None);
        }
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            self.rt.DrawLine(
                windows_numerics::Vector2 { X: a.0, Y: a.1 },
                windows_numerics::Vector2 { X: b.0, Y: b.1 },
                &self.brush,
                width,
                None,
            );
        }
    }

    pub(crate) fn stroke_ellipse(&self, r: Rect, c: Color, width: f32) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let ellipse = D2D1_ELLIPSE {
                point: windows_numerics::Vector2 { X: r.cx(), Y: r.cy() },
                radiusX: r.w * 0.5, radiusY: r.h * 0.5,
            };
            self.rt.DrawEllipse(&ellipse, &self.brush, width, None);
        }
    }

    pub(crate) fn draw_pixelated(&self, bmp: &ID2D1Bitmap, r: Rect) {
        unsafe {
            self.rt.DrawBitmap(bmp, Some(&r.d2d()), 1., D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, rad: f32, c: Color) {
        unsafe {
            self.brush.SetColor(&c.d2d());
            let e = D2D1_ELLIPSE {
                point: windows_numerics::Vector2 { X: cx, Y: cy },
                radiusX: rad,
                radiusY: rad,
            };
            self.rt.FillEllipse(&e, &self.brush);
        }
    }

    pub(crate) fn text_brush(&self, color: Color) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&color.d2d(), None) }
    }

    pub(crate) fn wrapped_layout(&self, text: &[u16], width: f32) -> Result<IDWriteTextLayout> {
        unsafe {
            let layout = self.dw.CreateTextLayout(text, &self.fonts.body, width.max(1.), 10_000_000.)?;
            layout.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            layout.SetTrimming(&DWRITE_TRIMMING::default(), None)?;
            if let Ok(rich) = layout.cast::<IDWriteTextLayout3>() {
                let _ = rich.SetLineSpacing(&DWRITE_LINE_SPACING {
                    method: DWRITE_LINE_SPACING_METHOD_PROPORTIONAL,
                    height: 1.38,
                    baseline: 1.2,
                    leadingBefore: 0.5,
                    ..Default::default()
                });
            }
            Ok(layout)
        }
    }

    pub(crate) fn draw_layout(&self, layout: &IDWriteTextLayout, x: f32, y: f32, color: Color) {
        unsafe {
            self.brush.SetColor(&color.d2d());
            self.rt.DrawTextLayout(windows_numerics::Vector2 { X: x, Y: y }, layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    pub fn text_width(&self, s: &str, f: &IDWriteTextFormat) -> f32 {
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.dw.CreateTextLayout(&text, f, 4096.0, 64.0) else {
                return f.GetFontSize() * s.chars().count() as f32;
            };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                metrics.width
            } else {
                f.GetFontSize() * s.chars().count() as f32
            }
        }
    }

    pub(crate) fn caret_rect(&self) -> Option<Rect> {
        self.caret.get()
    }

    /// Draw an active single-line field and remember its caret in window coordinates.
    /// The caret sits at a UTF-16 index into `text` (`None` = end); the text scrolls
    /// when it runs out of room, keeping the insertion point visible.
    pub fn edit_text_at(
        &self, text: &str, suffix: &str, r: Rect, f: &IDWriteTextFormat, c: Color, cursor: Option<usize>,
    ) {
        if c.3 <= 0.003 || r.w < 2.0 {
            return;
        }
        let mut utf16: Vec<_> = text.encode_utf16().collect();
        let cursor = cursor.unwrap_or(utf16.len()).min(utf16.len()) as u32;
        utf16.extend(suffix.encode_utf16());

        let mut x = 0.0f32;
        let height = unsafe { f.GetFontSize() }.min(r.h);
        let y = (r.h - height) * 0.5;
        unsafe {
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            if let Ok(layout) = self.dw.CreateTextLayout(&utf16, f, 4096.0, r.h) {
                if !utf16.is_empty() {
                    let mut hit = DWRITE_HIT_TEST_METRICS::default();
                    let mut hit_y = 0.0;
                    let _ = layout.HitTestTextPosition(
                        cursor.saturating_sub(1), cursor != 0, &mut x, &mut hit_y, &mut hit,
                    );
                }
                let scroll = (x - r.w + 2.0).max(0.0);
                self.rt.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED);
                self.brush.SetColor(&c.d2d());
                self.rt.DrawTextLayout(
                    windows_numerics::Vector2 { X: r.x - scroll, Y: r.y },
                    &layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
                self.rt.PopAxisAlignedClip();
                x = (x - scroll).clamp(0.0, r.w - 1.0);
            }
        }
        let caret = Rect::new(r.x + x, r.y + y, 1.0, height);
        self.fill_rrect(caret, 0.0, c);
        let m = self.transform();
        let transform = |x: f32, y: f32| {
            (m.M11 * x + m.M21 * y + m.M31, m.M12 * x + m.M22 * y + m.M32)
        };
        let (x0, y0) = transform(caret.x, caret.y);
        let (x1, y1) = transform(caret.x + caret.w, caret.y + caret.h);
        self.caret.set(Some(Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs())));
    }

    /// UTF-16 caret index nearest to a logical x coordinate in an active field.
    /// Uses the same scroll offset as `edit_text_at` so clicking matches what is shown.
    pub fn text_index_at(&self, text: &str, r: Rect, f: &IDWriteTextFormat, x: f32, cursor: usize) -> usize {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        if utf16.is_empty() {
            return 0;
        }
        let cursor = cursor.min(utf16.len());
        unsafe {
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let Ok(layout) = self.dw.CreateTextLayout(&utf16, f, 4096.0, r.h) else {
                return cursor;
            };
            let mut caret_x = 0.0f32;
            let mut hit_y = 0.0f32;
            let mut hit = DWRITE_HIT_TEST_METRICS::default();
            let c = cursor as u32;
            let _ = layout.HitTestTextPosition(c.saturating_sub(1), c != 0, &mut caret_x, &mut hit_y, &mut hit);
            let scroll = (caret_x - r.w + 2.0).max(0.0);
            let local_x = (x - r.x + scroll).max(0.0);
            let mut trailing = BOOL(0);
            let mut inside = BOOL(0);
            let mut metrics = DWRITE_HIT_TEST_METRICS::default();
            if layout.HitTestPoint(local_x, r.h * 0.5, &mut trailing, &mut inside, &mut metrics).is_ok() {
                let at = if trailing.as_bool() {
                    metrics.textPosition.saturating_add(metrics.length)
                } else {
                    metrics.textPosition
                } as usize;
                at.min(utf16.len())
            } else {
                cursor
            }
        }
    }

    pub fn text(&self, s: &str, r: Rect, f: &IDWriteTextFormat, c: Color, align: Align) {
        if s.is_empty() || c.3 <= 0.003 {
            return;
        }
        unsafe {
            let w: Vec<u16> = s.encode_utf16().collect();
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            self.brush.SetColor(&c.d2d());
            self.rt.DrawText(
                &w,
                f,
                &r.d2d(),
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Centre the visible ink, not the line box (which reserves descender space).
    pub(crate) fn key_label(&self, label: char, r: Rect, color: Color) {
        let index = match label { 'A' => 0, '1' => 1, 'S' => 2, _ => return };
        let cached = self.key_labels[index].get_or_init(|| unsafe {
            let layout = self.dw.CreateTextLayout(&[label as u16], &self.fonts.keycap, 20., 20.).ok()?;
            let ink = layout.GetOverhangMetrics().ok()?;
            Some(KeyLabel {
                layout,
                cx: (20. + ink.right - ink.left) * 0.5,
                cy: (20. + ink.bottom - ink.top) * 0.5,
            })
        });
        if let Some(key) = cached {
            let origin = windows_numerics::Vector2 { X: r.cx() - key.cx, Y: r.cy() - key.cy };
            unsafe {
                self.brush.SetColor(&color.d2d());
                self.rt.DrawTextLayout(origin, &key.layout, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NO_SNAP);
            }
        } else {
            self.text(label.encode_utf8(&mut [0; 4]), r, &self.fonts.keycap, color, Align::Center);
        }
    }

    /// Draw a glyph from the icon font, centred in `r`.
    pub fn icon(&self, glyph: char, r: Rect, f: &IDWriteTextFormat, c: Color) {
        let mut buf = [0u8; 4];
        let s = glyph.encode_utf8(&mut buf);
        self.text(s, r, f, c, Align::Center);
    }

    /// Fill a rounded rect with a bitmap (used for album art / app icons).
    pub fn draw_bitmap(&self, bmp: &ID2D1Bitmap, r: Rect, rad: f32, alpha: f32) {
        unsafe {
            let size = bmp.GetSize();
            if size.width <= 0.0 || size.height <= 0.0 {
                return;
            }
            let props = D2D1_BITMAP_BRUSH_PROPERTIES {
                extendModeX: D2D1_EXTEND_MODE_CLAMP,
                extendModeY: D2D1_EXTEND_MODE_CLAMP,
                interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            };
            if let Ok(bb) = self.rt.CreateBitmapBrush(bmp, Some(&props), None) {
                bb.SetTransform(&Matrix3x2 {
                    M11: r.w / size.width,
                    M12: 0.0,
                    M21: 0.0,
                    M22: r.h / size.height,
                    M31: r.x,
                    M32: r.y,
                });
                bb.SetOpacity(alpha.clamp(0.0, 1.0));
                let rr = D2D1_ROUNDED_RECT {
                    rect: r.d2d(),
                    radiusX: rad,
                    radiusY: rad,
                };
                self.rt.FillRoundedRectangle(&rr, &bb);
            }
        }
    }

    /// The current drawing transform, so helpers can nest and always put it back.
    fn transform(&self) -> Matrix3x2 {
        let mut m = Matrix3x2::identity();
        unsafe { self.rt.GetTransform(&mut m) };
        m
    }

    /// Draw with `local` applied first and the current transform (for example the
    /// page shift) on top of it, then restore the current transform.
    fn with_transform(&self, local: Matrix3x2, f: impl FnOnce()) {
        let base = self.transform();
        // row-vector convention: p' = p * local * base
        let m = Matrix3x2 {
            M11: local.M11 * base.M11 + local.M12 * base.M21,
            M12: local.M11 * base.M12 + local.M12 * base.M22,
            M21: local.M21 * base.M11 + local.M22 * base.M21,
            M22: local.M21 * base.M12 + local.M22 * base.M22,
            M31: local.M31 * base.M11 + local.M32 * base.M21 + base.M31,
            M32: local.M31 * base.M12 + local.M32 * base.M22 + base.M32,
        };
        unsafe { self.rt.SetTransform(&m) };
        f();
        unsafe { self.rt.SetTransform(&base) };
    }

    /// Run `f` with everything it draws moved by (dx, dy).
    pub fn shifted(&self, dx: f32, dy: f32, f: impl FnOnce()) {
        self.with_transform(Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: dx, M32: dy }, f);
    }

    pub fn clipped(&self, rect: Rect, draw: impl FnOnce()) {
        unsafe { self.rt.PushAxisAlignedClip(&rect.d2d(), D2D1_ANTIALIAS_MODE_ALIASED); }
        draw();
        unsafe { self.rt.PopAxisAlignedClip(); }
    }

    /// Clip drawing to a rounded rectangle while `draw` runs. Falls back to a
    /// plain rectangle if the mask or layer cannot be created.
    pub fn clipped_rrect(&self, rect: Rect, rad: f32, draw: impl FnOnce()) {
        if rad <= 0.0 {
            self.clipped(rect, draw);
            return;
        }
        unsafe {
            let rounded = D2D1_ROUNDED_RECT {
                rect: rect.d2d(),
                radiusX: rad,
                radiusY: rad,
            };
            let Ok(geom) = self.d2d.CreateRoundedRectangleGeometry(&rounded) else {
                self.clipped(rect, draw);
                return;
            };
            let Ok(mask) = geom.cast::<ID2D1Geometry>() else {
                self.clipped(rect, draw);
                return;
            };
            let Ok(layer) = self.rt.CreateLayer(None) else {
                self.clipped(rect, draw);
                return;
            };
            let mut params = D2D1_LAYER_PARAMETERS {
                contentBounds: rect.d2d(),
                geometricMask: std::mem::ManuallyDrop::new(Some(mask)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS(0),
            };
            self.rt.PushLayer(&params, &layer);
            draw();
            self.rt.PopLayer();
            std::mem::ManuallyDrop::drop(&mut params.geometricMask);
        }
    }

    /// Run `f` with everything it draws scaled by (sx, sy) about (cx, cy).
    pub fn scaled(&self, cx: f32, cy: f32, sx: f32, sy: f32, f: impl FnOnce()) {
        self.with_transform(
            Matrix3x2 { M11: sx, M12: 0.0, M21: 0.0, M22: sy, M31: cx - cx * sx, M32: cy - cy * sy },
            f,
        );
    }

    /// Run `f` with everything it draws rotated `deg` degrees about (cx, cy).
    pub fn rotated(&self, cx: f32, cy: f32, deg: f32, f: impl FnOnce()) {
        let (sn, cs) = deg.to_radians().sin_cos();
        self.with_transform(
            Matrix3x2 {
                M11: cs,
                M12: sn,
                M21: -sn,
                M22: cs,
                M31: cx - (cx * cs - cy * sn),
                M32: cy - (cx * sn + cy * cs),
            },
            f,
        );
    }

    // ------------------------------------------------------------ images ----

    pub fn bitmap_from_raster(&self, image: &Raster) -> Result<ID2D1Bitmap> {
        image.validate()?;
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width: image.width, height: image.height },
            Some(image.pixels.as_ptr().cast()), image.width * 4, &preview_bitmap_props()) }
    }
    /// The unused high byte from GetDIBits is arbitrary. Let Direct2D ignore it
    /// instead of allocating and rewriting a second full-screen pixel buffer.
    pub(crate) fn bitmap_from_bgrx(&self, width: u32, height: u32, bytes: &[u8]) -> Result<ID2D1Bitmap> {
        Raster::validate_pixels(width, height, bytes)?;
        let mut props = preview_bitmap_props();
        props.pixelFormat.alphaMode = D2D1_ALPHA_MODE_IGNORE;
        unsafe { self.rt.CreateBitmap(D2D_SIZE_U { width, height }, Some(bytes.as_ptr().cast()), width * 4, &props) }
    }
    pub fn source_from_raster(&self, image: &Raster) -> Result<ImageSource> {
        image.validate()?;
        let bitmap = unsafe { self.wic.CreateBitmapFromMemory(image.width, image.height,
            &GUID_WICPixelFormat32bppPBGRA, image.width * 4, &image.pixels)? };
        Ok(ImageSource { bitmap, width: image.width, height: image.height })
    }

    /// Downscale before creating a bitmap for a local icon or file preview.
    pub fn thumbnail(&self, bytes: &[u8], edge: u32) -> Result<ID2D1Bitmap> {
        self.preview_bitmap(bytes, edge).map(|(bitmap, _, _)| bitmap)
    }

    pub fn preview_bitmap(&self, bytes: &[u8], edge: u32) -> Result<(ID2D1Bitmap, u32, u32)> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(|| Error::from(E_FAIL))?;
            let decoder = self.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            let frame = decoder.GetFrame(0)?;
            let (mut w,mut h)=(0,0);
            frame.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 64_000_000 {
                return Err(Error::from(E_INVALIDARG));
            }
            const MAX_PIXELS: f64 = 24_000_000.0;
            let scale = (edge as f64 / w.max(h) as f64)
                .min((MAX_PIXELS / (w as f64 * h as f64)).sqrt())
                .min(1.);
            let scaler=self.wic.CreateBitmapScaler()?;
            scaler.Initialize(&frame, ((w as f64*scale) as u32).max(1), ((h as f64*scale) as u32).max(1), WICBitmapInterpolationModeFant)?;
            let conv=self.wic.CreateFormatConverter()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            // Pin the bitmap DPI to 96 so its DIP size matches its pixel size,
            // whatever DPI metadata the source file carried.
            Ok((self.rt.CreateBitmapFromWicBitmap(&conv, Some(&preview_bitmap_props()))?, w, h))
        }
    }

    fn scaler(&self, source: &IWICBitmapSource, w: u32, h: u32) -> Result<IWICBitmapScaler> {
        unsafe {
            let mut last = Error::from(E_FAIL);
            for mode in [
                WICBitmapInterpolationModeHighQualityCubic,
                WICBitmapInterpolationModeFant,
                WICBitmapInterpolationModeCubic,
                WICBitmapInterpolationModeLinear,
            ] {
                let scaler = self.wic.CreateBitmapScaler()?;
                match scaler.Initialize(source, w, h, mode) {
                    Ok(()) => return Ok(scaler),
                    Err(e) => last = e,
                }
            }
            Err(last)
        }
    }

    /// Decode `bytes` once into a cached 32bpp WIC bitmap. Oversized sources are
    /// reduced to `edge` / 24 megapixels with a high-quality filter.
    pub fn image_source(&self, bytes: &[u8], edge: u32) -> Result<ImageSource> {
        self.image_source_with_limit(bytes, edge, 24_000_000.)
    }
    /// Keep original clipboard pixels available for preview and export.
    pub fn original_image_source(&self, bytes: &[u8]) -> Result<ImageSource> {
        self.image_source_with_limit(bytes, 32768, 64_000_000.)
    }
    fn image_source_with_limit(&self, bytes: &[u8], edge: u32, max_pixels: f64) -> Result<ImageSource> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(|| Error::from(E_FAIL))?;
            let decoder = self.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            let frame = decoder.GetFrame(0)?;
            let (mut w, mut h) = (0u32, 0u32);
            frame.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 64_000_000 {
                return Err(Error::from(E_INVALIDARG));
            }
            let scale = (edge as f64 / w.max(h) as f64)
                .min((max_pixels / (w as f64 * h as f64)).sqrt())
                .min(1.);
            let tw = ((w as f64 * scale) as u32).max(1);
            let th = ((h as f64 * scale) as u32).max(1);
            let frame: IWICBitmapSource = frame.cast()?;
            let conv = self.wic.CreateFormatConverter()?;
            if (tw, th) == (w, h) {
                conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            } else {
                let scaler = self.scaler(&frame, tw, th)?;
                conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            }
            let bitmap = self.wic.CreateBitmapFromSource(&conv, WICBitmapCacheOnLoad)?;
            Ok(ImageSource { bitmap, width: tw, height: th })
        }
    }

    /// Scale the cached source to an exact `w` x `h` pixel bitmap with the best
    /// available filter. The result is 96-DPI, so drawing it into a rect of
    /// `w/dpi` x `h/dpi` logical units maps 1:1 onto screen pixels.
    pub fn image_bitmap(&self, source: &ImageSource, w: u32, h: u32) -> Result<ID2D1Bitmap> {
        unsafe {
            let src: IWICBitmapSource = source.bitmap.cast()?;
            let props = preview_bitmap_props();
            if (w, h) == (source.width, source.height) {
                return self.rt.CreateBitmapFromWicBitmap(&src, Some(&props));
            }
            let scaler = self.scaler(&src, w, h)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            self.rt.CreateBitmapFromWicBitmap(&conv, Some(&props))
        }
    }

    /// Filter artwork once at the panel's physical size. Shrinking a full
    /// resolution cover with the bitmap brush alone aliases fine details.
    pub fn decode_cover(&self, bytes: &[u8], edge: u32) -> Result<(ID2D1Bitmap, Color)> {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes)).ok_or_else(|| Error::from(E_FAIL))?;
            let dec = self.wic.CreateDecoderFromStream(
                &stream,
                std::ptr::null(),
                WICDecodeMetadataCacheOnDemand,
            )?;
            let frame = dec.GetFrame(0)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            let (mut w, mut h) = (0, 0);
            conv.GetSize(&mut w, &mut h)?;
            let source: IWICBitmapSource = conv.cast()?;
            let filtered = if w.max(h) > edge {
                self.scaler(&source, edge, edge).and_then(|sc| sc.cast()).unwrap_or(source)
            } else {
                source
            };
            let bmp = self.rt.CreateBitmapFromWicBitmap(&filtered, Some(&preview_bitmap_props()))?;

            let sc = self.wic.CreateBitmapScaler()?;
            sc.Initialize(&filtered, 8, 8, WICBitmapInterpolationModeFant)?;
            let mut px = [0u8; 8 * 8 * 4];
            sc.CopyPixels(std::ptr::null(), 8 * 4, &mut px)?;
            let (mut r, mut g, mut b, mut n) = (0f32, 0f32, 0f32, 0f32);
            for p in px.chunks_exact(4) {
                if p[3] > 8 {
                    let a = p[3] as f32 / 255.0;
                    // premultiplied -> straight
                    b += p[0] as f32 / 255.0 / a;
                    g += p[1] as f32 / 255.0 / a;
                    r += p[2] as f32 / 255.0 / a;
                    n += 1.0;
                }
            }
            let col = if n > 0.0 {
                Color(r / n, g / n, b / n, 1.0)
            } else {
                Color::rgb(0, 0, 0) // fully transparent: boost() falls back to the default accent
            };
            Ok((bmp, col))
        }
    }

    /// Icon of a file (exe, folder, ...) as a D2D bitmap.
    pub fn bitmap_from_hicon(&self, icon: HICON) -> Result<ID2D1Bitmap> {
        unsafe {
            let wb = self.wic.CreateBitmapFromHICON(icon)?;
            let conv = self.wic.CreateFormatConverter()?;
            conv.Initialize(
                &wb,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )?;
            self.rt.CreateBitmapFromWicBitmap(&conv, None)
        }
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.memdc, self.old);
            let _ = DeleteObject(self.dib.into());
            let _ = DeleteDC(self.memdc);
        }
    }
}

// -------------------------------------------------------------------- fonts

fn make_fonts(dw: &IDWriteFactory) -> Result<Fonts> {
    unsafe {
        let icon_family = if font_exists(dw, w!("Segoe Fluent Icons")) {
            w!("Segoe Fluent Icons")
        } else {
            w!("Segoe MDL2 Assets")
        };
        let text =
            |family: PCWSTR, weight: DWRITE_FONT_WEIGHT, size: f32| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                if let Ok(sign) = dw.CreateEllipsisTrimmingSign(&f) {
                    let _ = f.SetTrimming(&trim, &sign);
                }
                Ok(f)
            };
        let ui = if font_exists(dw, w!("Microsoft YaHei UI")) {
            w!("Microsoft YaHei UI")
        } else {
            w!("Segoe UI")
        };
        Ok(Fonts {
            tab: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 13.0)?,
            panel_title: text(ui, DWRITE_FONT_WEIGHT_BOLD, 18.0)?,
            heading: text(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 15.0)?,
            timer_face: text(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 34.0)?,
            media_meta: text(w!("Segoe UI"), DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
            icon16: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 16.0)?,
            title: text(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 17.0)?,
            body: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
            input: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 20.0)?,
            small: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
            menu: text(ui, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.0)?,
            tiny: text(ui, DWRITE_FONT_WEIGHT_NORMAL, 11.0)?,
            keycap: text(w!("Segoe UI"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 10.7)?,
            big: text(ui, DWRITE_FONT_WEIGHT_LIGHT, 34.0)?,
            icon14: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
            icon18: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 18.0)?,
            icon22: text(icon_family, DWRITE_FONT_WEIGHT_NORMAL, 22.0)?,
        })
    }
}

#[test]
#[ignore = "requires a Windows DirectWrite drawing surface"]
fn keycap_ink_is_centered_at_each_display_scale() {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    for scale in [1., 1.25, 1.5, 1.75, 2.] {
        let (w, h) = ((80. * scale) as i32, (32. * scale) as i32);
        let g = Gfx::new(w, h, scale).unwrap();
        let amber = Color::rgb(255, 194, 64);
        let mut offsets = Vec::new();
        g.begin(w, h).unwrap();
        for (cx, label) in [(16., 'A'), (40., '1'), (64., 'S')] {
            g.key_label(label, Rect::new(cx - 10., 6., 20., 20.), amber);
        }
        g.end().unwrap();
        let (_, _, pixels) = g.snapshot();
        for cx in [16., 40., 64.] {
            let mid = (cx * scale) as i32;
            let mut bounds = (w, h, 0, 0);
            for y in 0..h {
                for x in mid-10..mid+10 {
                    if pixels[((y*w + x)*4 + 3) as usize] >= 48 {
                        bounds = (bounds.0.min(x), bounds.1.min(y), bounds.2.max(x+1), bounds.3.max(y+1));
                    }
                }
            }
            assert!(bounds.0 < bounds.2 && bounds.1 < bounds.3);
            offsets.push(((bounds.0+bounds.2) as f32 / 2. - mid as f32,
                          (bounds.1+bounds.3) as f32 / 2. - h as f32 / 2.));
        }
        eprintln!("scale {scale}, A/1/S centre offsets: {offsets:?}");
        if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
            g.begin(w, h).unwrap();
            g.fill_rrect(Rect::new(0., 0., 80., 32.), 0., Color::rgb(26, 19, 25));
            for (cx, label) in [(30., 'A'), (50., 'S')] {
                g.stroke_rrect(Rect::new(cx - 6.5, 9.5, 13., 13.), 2., amber, 1.25);
                g.key_label(label, Rect::new(cx - 10., 6., 20., 20.), amber);
            }
            g.end().unwrap();
            let mut raw = w.to_le_bytes().to_vec();
            raw.extend(h.to_le_bytes());
            raw.extend(g.snapshot().2);
            std::fs::write(std::path::Path::new(&dir).join(format!("notice_keys{}.raw", (scale*100.) as i32)), raw).unwrap();
        }
        assert!(offsets.iter().all(|(x,y)| x.abs() <= 0.5 && y.abs() <= 0.5));
    }
    unsafe { CoUninitialize() };
}

fn font_exists(dw: &IDWriteFactory, family: PCWSTR) -> bool {
    unsafe {
        let mut coll: Option<IDWriteFontCollection> = None;
        if dw.GetSystemFontCollection(&mut coll, false).is_err() {
            return false;
        }
        let Some(coll) = coll else { return false };
        let mut index = 0u32;
        let mut exists = BOOL(0);
        if coll
            .FindFamilyName(family, &mut index, &mut exists)
            .is_err()
        {
            return false;
        }
        exists.as_bool()
    }
}
