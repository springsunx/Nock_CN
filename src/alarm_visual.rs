//! Bright click-through edge illumination and a guarded, temporary cursor tint.
use std::time::Duration;
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
mod cursor;
mod glow;
pub(crate) fn cursor_guard_entry() -> Option<Result<()>> {
    cursor::entry()
}

const CLASS: PCWSTR = w!("NockAlarmVisual");

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut paint);
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Window(HWND);
impl Window {
    fn new() -> Result<Self> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(Error::from_thread());
            }
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )
            .map(Self)
        }
    }
    fn show(&self, show: bool) {
        if show {
            unsafe {
                let _ = SetWindowPos(
                    self.0,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

/// A small premultiplied DIB; edge tiles allocate only the perimeter, not a
/// monitor-sized surface. Geometry is cached and recolored in place.
struct Surface {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: SIZE,
}
impl Surface {
    fn new(width: i32, height: i32, pixels: &[u8]) -> Result<Self> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4));
        if width <= 0
            || height <= 0
            || len != Some(pixels.len())
            || pixels.len() > 128 * 1024 * 1024
        {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.0.is_null() {
                return Err(Error::from_thread());
            }
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) => bitmap,
                Err(error) => {
                    let _ = DeleteDC(dc);
                    return Err(error);
                }
            };
            let old = SelectObject(dc, bitmap.into());
            if bits.is_null() || old.0.is_null() || old.0 as isize == -1 {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return Err(Error::from_hresult(E_FAIL));
            }
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
            Ok(Self {
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                size: SIZE {
                    cx: width,
                    cy: height,
                },
            })
        }
    }
    fn solid(width: i32, height: i32, value: u8) -> Result<Self> {
        let mut pixels = vec![value; width as usize * height as usize * 4];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Self::new(width, height, &pixels)
    }
    fn pixels(&self) -> Vec<u8> {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, self.size.cx as usize * self.size.cy as usize * 4)
                .to_vec()
        }
    }
    fn present(&self, hwnd: HWND, point: POINT, alpha: u8) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&point),
                Some(&self.size),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
    fn recolor(&mut self, edge: &glow::Edge, palette: &glow::Palette) {
        unsafe {
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts_mut(
                self.bits,
                self.size.cx as usize * self.size.cy as usize * 4,
            );
            edge.render(palette, pixels);
        }
    }
}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

struct Border {
    window: Window,
    surface: Surface,
    edge: glow::Edge,
    bounds: RECT,
}
impl Border {
    fn new(screen: RECT, tile: RECT, scale: f32, show: bool) -> Result<Self> {
        let size = SIZE {
            cx: screen.right - screen.left,
            cy: screen.bottom - screen.top,
        };
        let edge = glow::Edge::new(size, tile, scale);
        let mut pixels =
            vec![0; ((tile.right - tile.left) * (tile.bottom - tile.top)) as usize * 4];
        edge.render(&glow::Palette::new(Duration::ZERO), &mut pixels);
        let surface = Surface::new(tile.right - tile.left, tile.bottom - tile.top, &pixels)?;
        let bounds = RECT {
            left: screen.left + tile.left,
            top: screen.top + tile.top,
            right: screen.left + tile.right,
            bottom: screen.top + tile.bottom,
        };
        let window = Window::new()?;
        surface.present(
            window.0,
            POINT {
                x: bounds.left,
                y: bounds.top,
            },
            240,
        )?;
        window.show(show);
        Ok(Self {
            window,
            surface,
            edge,
            bounds,
        })
    }
    fn animate(&mut self, palette: &glow::Palette, alpha: u8) {
        self.surface.recolor(&self.edge, palette);
        let _ = self.surface.present(
            self.window.0,
            POINT {
                x: self.bounds.left,
                y: self.bounds.top,
            },
            alpha,
        );
    }
}

struct CursorImage {
    size: SIZE,
    hotspot: POINT,
    coverage: Vec<f32>,
}
fn cursor_image(cursor: HCURSOR) -> Result<CursorImage> {
    let mut info = ICONINFO::default();
    unsafe {
        GetIconInfo(HICON(cursor.0), &mut info)?;
    }
    struct Bitmaps(HBITMAP, HBITMAP);
    impl Drop for Bitmaps {
        fn drop(&mut self) {
            unsafe {
                if !self.0 .0.is_null() {
                    let _ = DeleteObject(self.0.into());
                }
                if !self.1 .0.is_null() {
                    let _ = DeleteObject(self.1.into());
                }
            }
        }
    }
    let _bitmaps = Bitmaps(info.hbmColor, info.hbmMask);
    let color = !info.hbmColor.0.is_null();
    let bitmap = if color { info.hbmColor } else { info.hbmMask };
    let mut dimensions = BITMAP::default();
    if unsafe {
        GetObjectW(
            bitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut dimensions as *mut BITMAP).cast()),
        )
    } == 0
    {
        return Err(Error::from_thread());
    }
    let (w, h) = (
        dimensions.bmWidth,
        dimensions.bmHeight / if color { 1 } else { 2 },
    );
    if !(1..=256).contains(&w) || !(1..=256).contains(&h) {
        return Err(Error::from_hresult(E_INVALIDARG));
    }
    let black = Surface::solid(w, h, 0)?;
    let white = Surface::solid(w, h, 255)?;
    unsafe {
        DrawIconEx(black.dc, 0, 0, HICON(cursor.0), w, h, 0, None, DI_NORMAL)?;
        DrawIconEx(white.dc, 0, 0, HICON(cursor.0), w, h, 0, None, DI_NORMAL)?;
    }
    let (black, white) = (black.pixels(), white.pixels());
    let coverage = black
        .as_chunks::<4>()
        .0
        .iter()
        .zip(white.as_chunks::<4>().0)
        .map(|(black, white)| {
            let difference: i32 = (0..3).map(|i| white[i] as i32 - black[i] as i32).sum();
            (1. - difference as f32 / (255. * 3.)).clamp(0., 1.)
        })
        .collect();
    Ok(CursorImage {
        size: SIZE { cx: w, cy: h },
        hotspot: POINT {
            x: info.xHotspot as i32,
            y: info.yHotspot as i32,
        },
        coverage,
    })
}

pub struct Visuals {
    borders: Vec<Border>,
    cursor_tint: Option<cursor::Guard>,
    show: bool,
    frame: u128,
}
impl Visuals {
    pub fn new() -> Self {
        Self::create(!cfg!(test))
    }
    fn create(show: bool) -> Self {
        let mut visual = Self {
            borders: Vec::new(),
            cursor_tint: None,
            show,
            frame: u128::MAX,
        };
        visual.relayout();
        if show {
            visual.cursor_tint = cursor::Guard::start().ok();
        }
        visual.tick(Duration::ZERO);
        visual
    }
    pub fn relayout(&mut self) {
        self.frame = u128::MAX;
        self.borders.clear();
        for monitor in crate::sys::monitors() {
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if unsafe { GetMonitorInfoW(monitor, &mut info).as_bool() } {
                let scale = crate::sys::scale_of(monitor).max(0.5);
                let size = SIZE {
                    cx: info.rcMonitor.right - info.rcMonitor.left,
                    cy: info.rcMonitor.bottom - info.rcMonitor.top,
                };
                for tile in glow::tiles(size, scale) {
                    if let Ok(border) = Border::new(info.rcMonitor, tile, scale, self.show) {
                        self.borders.push(border);
                    }
                }
            }
        }
    }
    pub(crate) fn restart_cursor_tint(&mut self) {
        if self.show {
            // A queued reminder gets its own recovery timeout. Restore before
            // capturing the next backup so a tinted cursor is never retained.
            self.cursor_tint = None;
            self.cursor_tint = cursor::Guard::start().ok();
        }
    }
    pub fn tick(&mut self, elapsed: Duration) {
        let frame = elapsed.as_millis() / 33;
        if self.frame != frame {
            let palette = glow::Palette::new(elapsed);
            let strength = 0.94
                + 0.06 * (0.5 + 0.5 * (elapsed.as_secs_f32() * std::f32::consts::TAU / 2.8).sin());
            let alpha = (strength * 255.).round() as u8;
            for border in &mut self.borders {
                border.animate(&palette, alpha);
            }
            self.frame = frame;
        }
        if let Some(cursor) = &mut self.cursor_tint {
            cursor.check();
        }
    }
}

#[cfg(test)]
mod tests;
