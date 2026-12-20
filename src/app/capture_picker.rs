//! Screenshot selection adapted from PixelPerch's tools/picker.rs (MIT).
//! Copyright (c) 2026 Rover1218. See the additional notice in LICENSE.
//! The selection/placement rules are reused with Nock's Direct2D renderer.
use super::*;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

const HINT: &str = "拖动选择区域，或单击窗口 · Enter 截取全部 · Esc";
pub(super) struct Picker {
    pub canvas: Option<Canvas>,
    pub frame: Frame,
    pub windows: Vec<RECT>,
    pub screens: Vec<RECT>,
    pub origin: Option<POINT>,
    pub area: Option<RECT>,
    pub finished: bool,
    pub cursor: POINT,
}
pub(super) struct Canvas {
    gfx: Gfx,
    picture: ID2D1Bitmap,
}
impl Canvas {
    fn new(frame: &Frame) -> windows::core::Result<Self> {
        let gfx = Gfx::new(frame.w, frame.h, 1.)?;
        let mut pixels = frame.bytes[54..].to_vec();
        for p in pixels.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
        let picture = gfx.bitmap_from_raster(&crate::gfx::Raster {
            width: frame.w as u32,
            height: frame.h as u32,
            pixels,
        })?;
        Ok(Self { gfx, picture })
    }
}

impl Picker {
    fn bounds(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.frame.w,
            bottom: self.frame.h,
        }
    }
    pub(super) fn at(&self, p: POINT) -> Option<RECT> {
        // PixelPerch includes the final row and column in a dragged rectangle.
        if let Some(a) = self
            .origin
            .filter(|a| (a.x - p.x).abs() >= 4 || (a.y - p.y).abs() >= 4)
        {
            let mut r = selection(a, p);
            r.right += 1;
            r.bottom += 1;
            return bounded(r, self.bounds());
        }
        self.windows
            .iter()
            .chain(&self.screens)
            .copied()
            .find(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
            .or(Some(self.bounds()))
    }
    fn screen(&self) -> RECT {
        self.screens
            .iter()
            .copied()
            .find(|r| {
                self.cursor.x >= r.left
                    && self.cursor.x < r.right
                    && self.cursor.y >= r.top
                    && self.cursor.y < r.bottom
            })
            .unwrap_or(self.bounds())
    }
    fn brighten(&self, area: RECT) -> bool {
        if self.origin.is_some() {
            return true;
        }
        let screen = self.screen();
        let w = (area.right.min(screen.right) - area.left.max(screen.left)).max(0) as i64;
        let h = (area.bottom.min(screen.bottom) - area.top.max(screen.top)).max(0) as i64;
        // Desktop/maximized-window hover must not erase almost all the shade.
        w * h * 10 < (screen.right - screen.left) as i64 * (screen.bottom - screen.top) as i64 * 9
    }
    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let result = self.draw(dc, hwnd);
        let _ = EndPaint(hwnd, &ps);
        if result.is_err() {
            self.cancel();
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
    pub(super) unsafe fn draw(&mut self, dc: HDC, hwnd: HWND) -> windows::core::Result<()> {
        if self.canvas.is_none() {
            self.canvas = Some(Canvas::new(&self.frame)?);
        }
        let canvas = self.canvas.as_ref().unwrap();
        let g = &canvas.gfx;
        let full = Rect::new(0., 0., self.frame.w as f32, self.frame.h as f32);
        g.begin(self.frame.w, self.frame.h)?;
        g.draw_bitmap(&canvas.picture, full, 0., 1.);
        g.fill_rrect(full, 0., Color(0., 0., 0., 0.46));
        if let Some(area) = self.area {
            let mut absolute = self.cursor;
            let _ = ClientToScreen(hwnd, &mut absolute);
            let monitor = MonitorFromPoint(absolute, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let scale = dx as f32 / 96.;
            let selected = Rect::new(
                area.left as f32,
                area.top as f32,
                (area.right - area.left) as f32,
                (area.bottom - area.top) as f32,
            );
            if self.brighten(area) {
                g.clipped(selected, || g.draw_bitmap(&canvas.picture, full, 0., 1.));
            }
            let line = 1.5 * scale;
            g.stroke_rrect(
                Rect::new(
                    selected.x - line / 2.,
                    selected.y - line / 2.,
                    selected.w + line,
                    selected.h + line,
                ),
                0.,
                DEFAULT_ACCENT,
                line,
            );
            let size = format!("{} × {}", area.right - area.left, area.bottom - area.top);
            let label = label_place(
                area,
                (
                    (g.text_width(&size, &g.fonts.small) * scale + 20. * scale).ceil() as i32,
                    (25. * scale).ceil() as i32,
                ),
                (8. * scale) as i32,
                self.screen(),
            );
            smooth_pill(g, &size, label, scale);
            if self.origin.is_none() {
                let screen = self.screen();
                let width =
                    (g.text_width(HINT, &g.fonts.small) * scale + 36. * scale).ceil() as i32;
                let width = width.min((screen.right - screen.left - 16).max(1));
                let left = screen.left + (screen.right - screen.left - width) / 2;
                let top = screen.top + ((screen.bottom - screen.top) as f32 * 0.82) as i32;
                smooth_pill(
                    g,
                    HINT,
                    RECT {
                        left,
                        top,
                        right: left + width,
                        bottom: (top + (32. * scale) as i32).min(screen.bottom),
                    },
                    scale,
                );
            }
        }
        g.end()?;
        g.blit(dc, self.frame.w, self.frame.h);
        Ok(())
    }
    pub(super) unsafe fn pick(mut self, bounds: RECT) -> Option<Frame> {
        let class = w!("NockRegionPick");
        let inst = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_CROSS).ok()?,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class,
            w!(""),
            WS_POPUP,
            bounds.left,
            bounds.top,
            self.frame.w,
            self.frame.h,
            None,
            None,
            Some(inst),
            None,
        )
        .ok()?;
        let previous = GetForegroundWindow();
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut self as *mut Self as isize);
        if GetCursorPos(&mut self.cursor).is_ok() {
            self.cursor.x -= bounds.left;
            self.cursor.y -= bounds.top;
        }
        self.area = self.at(self.cursor);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let mut msg = MSG::default();
        while !self.finished && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        if GetForegroundWindow() == hwnd && IsWindow(Some(previous)).as_bool() {
            let _ = SetForegroundWindow(previous);
        }
        let _ = DestroyWindow(hwnd);
        if !self.finished {
            return None;
        }
        self.area.and_then(|r| self.frame.crop(r))
    }
    fn cancel(&mut self) {
        self.area = None;
        self.origin = None;
        self.finished = true;
    }
}
fn smooth_pill(g: &Gfx, text: &str, r: RECT, scale: f32) {
    let rect = Rect::new(
        r.left as f32,
        r.top as f32,
        (r.right - r.left) as f32,
        (r.bottom - r.top) as f32,
    );
    g.fill_rrect(rect, rect.h / 2., Color(0.10, 0.10, 0.11, 0.94));
    g.scaled(0., 0., scale, scale, || {
        g.text(
            text,
            Rect::new(
                rect.x / scale,
                rect.y / scale,
                rect.w / scale,
                rect.h / scale,
            ),
            &g.fonts.small,
            Color::white(1.),
            Align::Center,
        )
    });
}
// PixelPerch's label placement, clamped also for very small/partial monitors.
fn label_place(part: RECT, size: (i32, i32), gap: i32, screen: RECT) -> RECT {
    let w = size.0.min((screen.right - screen.left).max(1));
    let h = size.1.min((screen.bottom - screen.top).max(1));
    let below = part.bottom + gap;
    let y = if below + h <= screen.bottom {
        below
    } else {
        part.bottom - gap - h
    };
    let left = (part.right - w)
        .min(screen.right - gap - w)
        .max(screen.left)
        .min(screen.right - w);
    let top = y.max(screen.top).min(screen.bottom - h);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}
pub(super) unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Picker;
    if ptr.is_null() {
        return DefWindowProcW(h, m, w, l);
    }
    let picker = &mut *ptr;
    let p = POINT {
        x: l.0 as i16 as i32,
        y: (l.0 >> 16) as i16 as i32,
    };
    match m {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => picker.paint(h),
        WM_MOUSEMOVE | WM_LBUTTONDOWN => {
            picker.cursor = p;
            if m == WM_LBUTTONDOWN {
                picker.origin = Some(p);
                SetCapture(h);
            }
            let area = picker.at(p);
            if picker.area != area || m == WM_LBUTTONDOWN {
                picker.area = area;
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        WM_LBUTTONUP if picker.origin.is_some() => {
            picker.cursor = p;
            picker.area = picker.at(p);
            picker.finished = picker.area.is_some();
            picker.origin = None;
            let _ = ReleaseCapture();
        }
        WM_KEYDOWN if w.0 == VK_RETURN.0 as usize => {
            picker.area = Some(picker.bounds());
            picker.finished = true;
            picker.origin = None;
            let _ = ReleaseCapture();
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => picker.cancel(),
        WM_CLOSE | WM_KILLFOCUS | WM_RBUTTONDOWN => {
            picker.cancel();
            let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
        }
        WM_CAPTURECHANGED if picker.origin.is_some() => picker.cancel(),
        WM_ACTIVATE if w.0 as u32 & 0xFFFF == WA_INACTIVE => picker.cancel(),
        _ => return DefWindowProcW(h, m, w, l),
    }
    if picker.finished {
        let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::{GetGuiResources, GR_GDIOBJECTS};
    fn picker() -> Picker {
        Picker {
            canvas: None,
            frame: Frame::new(800, 500).unwrap(),
            windows: vec![RECT {
                left: 100,
                top: 100,
                right: 300,
                bottom: 200,
            }],
            screens: vec![
                RECT {
                    left: 0,
                    top: 0,
                    right: 400,
                    bottom: 500,
                },
                RECT {
                    left: 400,
                    top: 0,
                    right: 800,
                    bottom: 500,
                },
            ],
            origin: None,
            area: None,
            finished: false,
            cursor: POINT { x: 150, y: 150 },
        }
    }
    #[test]
    fn desktop_and_maximized_hover_keep_the_mask_until_dragging() {
        let mut p = picker();
        assert!(p.brighten(p.windows[0]));
        assert!(!p.brighten(p.screens[0]));
        assert!(!p.brighten(RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 470
        }));
        p.origin = Some(POINT { x: 0, y: 0 });
        assert!(p.brighten(p.screens[0]));
    }
    #[test]
    fn pixelperch_click_drag_edges_and_size_label_rules() {
        let mut p = picker();
        assert_eq!(p.at(POINT { x: 150, y: 150 }), Some(p.windows[0]));
        assert_eq!(p.at(POINT { x: 600, y: 40 }), Some(p.screens[1]));
        p.origin = Some(POINT { x: 10, y: 20 });
        let wanted = RECT {
            left: 10,
            top: 20,
            right: 111,
            bottom: 71,
        };
        assert_eq!(p.at(POINT { x: 110, y: 70 }), Some(wanted));
        p.origin = Some(POINT { x: 110, y: 70 });
        assert_eq!(p.at(POINT { x: 10, y: 20 }), Some(wanted));
        p.origin = Some(POINT { x: 0, y: 0 });
        assert_eq!(p.at(POINT { x: 799, y: 499 }), Some(p.bounds()));
        for part in [
            p.bounds(),
            p.windows[0],
            RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
        ] {
            let r = label_place(part, (120, 24), 8, p.screens[0]);
            assert!(r.left >= 0 && r.right <= 400 && r.top >= 0 && r.bottom <= 500);
        }
        let tiny = label_place(
            p.windows[0],
            (120, 24),
            8,
            RECT {
                left: 0,
                top: 0,
                right: 5,
                bottom: 5,
            },
        );
        assert!(tiny.right <= 5 && tiny.bottom <= 5);
    }
    #[test]
    #[ignore = "offscreen Windows fixture only; no desktop screenshot or clipboard writes"]
    fn native_picker_keys_cancel_and_drawing_preserve_source_pixels() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Nock screenshot test"),
                WS_POPUP,
                -32000,
                -32000,
                800,
                500,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let mut p = picker();
            for pixel in p.frame.bytes[54..].as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&[160, 180, 200, 255]);
            }
            let original = p.frame.bytes.clone();
            p.area = p.at(p.cursor);
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(
                Some(dc),
                &p.frame.info(),
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )
            .unwrap();
            let old = SelectObject(dc, bmp.into());
            let process = windows::Win32::System::Threading::GetCurrentProcess();
            // Windows realizes linked fonts on first use; measure repeated
            // painting after that cache is warm, rather than counting its cache.
            p.draw(dc, hwnd).unwrap();
            let _ = GdiFlush();
            let before = GetGuiResources(process, GR_GDIOBJECTS);
            for _ in 0..20 {
                p.draw(dc, hwnd).unwrap();
            }
            let _ = GdiFlush();
            let after = GetGuiResources(process, GR_GDIOBJECTS);
            assert!(
                after <= before + 1,
                "GDI objects leaked: {before} -> {after}"
            );
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), 800 * 500 * 4);
            assert_eq!(
                &pixels[(150 * 800 + 150) * 4..(150 * 800 + 150) * 4 + 3],
                &[160, 180, 200]
            );
            assert!(pixels[(20 * 800 + 20) * 4] < 120); // Only the preview is shaded.
            if let Some(dir) = std::env::var_os("NOCK_CAPTURE_PREVIEW") {
                let mut preview = p.frame.bytes[..54].to_vec();
                preview.extend_from_slice(pixels);
                std::fs::write(PathBuf::from(dir).join("screenshot-picker.bmp"), preview).unwrap();
            }
            for hovered in [
                p.screens[0],
                RECT {
                    left: 0,
                    top: 0,
                    right: 400,
                    bottom: 470,
                },
            ] {
                p.area = Some(hovered);
                p.draw(dc, hwnd).unwrap();
                let _ = GdiFlush();
                let preview = std::slice::from_raw_parts(bits.cast::<u8>(), 800 * 500 * 4);
                assert!(
                    preview[(150 * 800 + 150) * 4] < 120,
                    "full-screen hover erased the shade"
                );
            }
            if let Some(dir) = std::env::var_os("NOCK_CAPTURE_PREVIEW") {
                let mut preview = p.frame.bytes[..54].to_vec();
                preview.extend_from_slice(std::slice::from_raw_parts(
                    bits.cast::<u8>(),
                    800 * 500 * 4,
                ));
                std::fs::write(PathBuf::from(dir).join("screenshot-maximized.bmp"), preview)
                    .unwrap();
            }
            p.origin = Some(POINT { x: 0, y: 0 });
            p.draw(dc, hwnd).unwrap();
            let _ = GdiFlush();
            let preview = std::slice::from_raw_parts(bits.cast::<u8>(), 800 * 500 * 4);
            assert_eq!(
                &preview[(150 * 800 + 150) * 4..(150 * 800 + 150) * 4 + 3],
                &[160, 180, 200]
            );
            p.origin = None;
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut p as *mut _ as isize);
            proc(hwnd, WM_LBUTTONUP, WPARAM(0), LPARAM(0));
            assert!(!p.finished); // Ignore an opening click's release.
            proc(hwnd, WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0));
            assert!(p.finished);
            assert_eq!(p.area, Some(p.bounds()));
            for (message, key) in [
                (WM_KEYDOWN, VK_ESCAPE.0 as usize),
                (WM_KILLFOCUS, 0),
                (WM_RBUTTONDOWN, 0),
                (WM_CAPTURECHANGED, 0),
                (WM_ACTIVATE, WA_INACTIVE as usize),
            ] {
                p.finished = false;
                p.area = Some(p.bounds());
                p.origin = Some(POINT { x: 5, y: 5 });
                proc(hwnd, message, WPARAM(key), LPARAM(0));
                assert!(p.finished && p.area.is_none());
            }
            assert_eq!(p.frame.bytes, original);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd).unwrap();
            drop(p);
            CoUninitialize();
        }
    }
}
