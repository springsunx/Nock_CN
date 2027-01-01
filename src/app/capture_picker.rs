//! Screenshot selection adapted from PixelPerch's tools/picker.rs (MIT).
//! Copyright (c) 2026 Rover1218. See the additional notice in LICENSE.
//! The selection/placement rules are reused with Nock's Direct2D renderer.
use super::*;

#[path = "capture_cursor.rs"]
mod cursor;
use cursor::Crosshair;
#[path = "capture_editor.rs"]
mod editor;
use editor::{Editor, Event};

#[derive(Default)]
pub(super) struct EditOptions {
    pub enabled: bool,
    pub pen: (u8, u8),
    pub save: Option<PathBuf>,
}

const HINT: &str = "拖动框选或单击窗口 · 按住 Shift 编辑 · Enter 截取本屏 · Esc 取消";
const EDIT_HINT: &str = "框选或单击窗口后编辑 · 按住 Shift 直接复制 · Enter 截取本屏 · Esc 取消";
const OCR_HINT: &str = "移动鼠标切换屏幕 · 拖动框选 · Esc 或右键取消";

// A topmost window with mouse capture is not necessarily the foreground
// keyboard window. Bind only these two keys to the short-lived picker thread.
const CANCEL_KEY: i32 = 0x4E01;
const SCREEN_KEY: i32 = 0x4E02;
pub(super) struct PickerKeys {
    pub(super) mode: CaptureMode,
    cancel: bool,
    screen: bool,
}

impl PickerKeys {
    pub(super) fn register(mode: CaptureMode) -> Self {
        unsafe {
            Self {
                mode,
                cancel: RegisterHotKey(None, CANCEL_KEY, MOD_NOREPEAT, VK_ESCAPE.0.into()).is_ok(),
                screen: mode == CaptureMode::Region
                    && RegisterHotKey(None, SCREEN_KEY, MOD_NOREPEAT, VK_RETURN.0.into()).is_ok(),
            }
        }
    }

    fn route(&self, msg: &mut MSG, hwnd: HWND) {
        if msg.message != WM_HOTKEY || !msg.hwnd.is_invalid() {
            return;
        }
        let key = match msg.wParam.0 as i32 {
            CANCEL_KEY if self.cancel => VK_ESCAPE,
            SCREEN_KEY if self.screen => VK_RETURN,
            _ => return,
        };
        // Use the same path as a focused picker, including monitor switching.
        msg.hwnd = hwnd;
        msg.message = WM_KEYDOWN;
        msg.wParam = WPARAM(key.0.into());
        msg.lParam = LPARAM(0);
    }
}

impl Drop for PickerKeys {
    fn drop(&mut self) {
        unsafe {
            if self.cancel { let _ = UnregisterHotKey(None, CANCEL_KEY); }
            if self.screen { let _ = UnregisterHotKey(None, SCREEN_KEY); }
        }
    }
}

pub(super) struct Picker {
    mode: CaptureMode,
    crosshair: Option<Crosshair>,
    canvas: Option<Canvas>,
    frame: Frame,
    windows: Vec<RECT>,
    scale: f32,
    pub(super) origin: Option<POINT>,
    dragging: bool,
    area: Option<RECT>,
    editor: Option<Editor>,
    edit_default: bool,
    dialog: bool,
    finished: bool,
}
struct Canvas {
    gfx: Gfx,
    picture: ID2D1Bitmap,
}
impl Canvas {
    fn new(frame: &Frame) -> windows::core::Result<Self> {
        let gfx = Gfx::new(frame.w, frame.h, 1.)?;
        let picture = gfx.bitmap_from_bgrx(frame.w as u32, frame.h as u32, &frame.bytes[54..])?;
        Ok(Self { gfx, picture })
    }
}

impl Picker {
    pub(super) fn new(frame: Frame, windows: Vec<RECT>, scale: f32) -> Self {
        Self {
            mode: CaptureMode::Region,
            crosshair: None,
            canvas: None,
            frame,
            windows,
            scale,
            origin: None,
            dragging: false,
            area: None,
            editor: None,
            edit_default: false,
            dialog: false,
            finished: false,
        }
    }

    fn bounds(&self) -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: self.frame.w,
            bottom: self.frame.h,
        }
    }
    fn set_crosshair(&mut self, fallback: HCURSOR) {
        // The class is reused between captures. Keep the DPI-specific cursor
        // on this picker, and deselect the previous cursor before dropping it.
        let next = Crosshair::new(self.scale);
        unsafe { SetCursor(Some(next.as_ref().map_or(fallback, |c| c.0))); }
        self.crosshair = next;
    }
    pub(super) fn at(&mut self, p: POINT) -> Option<RECT> {
        // Until the drag threshold is crossed, keep the same hover target and
        // shade. Once crossed, moving back to the origin must not select a window.
        if let Some(a) = self.origin {
            self.dragging |= (a.x - p.x).abs() >= 4 || (a.y - p.y).abs() >= 4;
        }
        if let Some(a) = self.origin.filter(|_| self.dragging) {
            // Include the final row and column, even when dragging backwards.
            let mut r = selection(a, p);
            r.right += 1;
            r.bottom += 1;
            return bounded(r, self.bounds());
        }
        // OCR waits for a drag. Neither hovering nor a click selects pixels.
        if self.mode == CaptureMode::Ocr {
            return None;
        }
        let p = self.origin.unwrap_or(p);
        self.windows
            .iter()
            .copied()
            .find(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
            .or(Some(self.bounds()))
    }
    fn brighten(&self, area: RECT) -> bool {
        if self.dragging {
            return true;
        }
        let w = (area.right - area.left) as i64;
        let h = (area.bottom - area.top) as i64;
        // Desktop/maximized-window hover must not erase almost all the shade.
        w * h * 10 < self.frame.w as i64 * self.frame.h as i64 * 9
    }
    unsafe fn paint(&mut self, hwnd: HWND) {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let result = self.draw(dc);
        let _ = EndPaint(hwnd, &ps);
        if result.is_err() {
            self.cancel();
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
    unsafe fn draw(&mut self, dc: HDC) -> windows::core::Result<()> {
        if self.canvas.is_none() {
            self.canvas = Some(Canvas::new(&self.frame)?);
        }
        let canvas = self.canvas.as_ref().unwrap();
        let g = &canvas.gfx;
        let full = Rect::new(0., 0., self.frame.w as f32, self.frame.h as f32);
        g.begin(self.frame.w, self.frame.h)?;
        g.draw_bitmap(&canvas.picture, full, 0., 1.);
        g.fill_rrect(full, 0., Color(0., 0., 0., 0.46));
        let scale = self.scale;
        if let Some(area) = self.area {
            let selected = Rect::new(
                area.left as f32,
                area.top as f32,
                (area.right - area.left) as f32,
                (area.bottom - area.top) as f32,
            );
            if self.editor.is_some() || self.brighten(area) {
                g.clipped(selected, || g.draw_bitmap(&canvas.picture, full, 0., 1.));
            }
            if let Some(editor) = &self.editor {
                editor.draw_marks(g);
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
                self.bounds(),
            );
            smooth_pill(g, &size, label, scale);
        }
        if let Some(editor) = &self.editor {
            editor.toolbar(g,self.bounds());
        } else if !self.dragging {
            let screen = self.bounds();
            let hint = if self.mode == CaptureMode::Ocr { OCR_HINT } else if self.edit_default { EDIT_HINT } else { HINT };
            let width = (g.text_width(hint, &g.fonts.small) * scale + 36. * scale).ceil() as i32;
            let width = width.min((screen.right - screen.left - 16).max(1));
            let left = screen.left + (screen.right - screen.left - width) / 2;
            let top = screen.top + ((screen.bottom - screen.top) as f32 * 0.82) as i32;
            smooth_pill(
                g,
                hint,
                RECT {
                    left,
                    top,
                    right: left + width,
                    bottom: (top + (32. * scale) as i32).min(screen.bottom),
                },
                scale,
            );
        }
        g.end()?;
        g.blit(dc, self.frame.w, self.frame.h);
        Ok(())
    }
    // Only one overlay exists. Capture the destination while the overlay is
    // still on the old screen, so the mask cannot enter the new image.
    fn follow_cursor(&mut self, bounds: &mut RECT, pt: POINT) -> Option<bool> {
        let mode = self.mode;
        self.follow_with(bounds, pt, || {
            let monitor = sys::monitor_at_point(pt.x, pt.y)?;
            Some((monitor.rect, screen_picker(&monitor, mode)?))
        })
    }

    fn follow_with(
        &mut self,
        bounds: &mut RECT,
        pt: POINT,
        load: impl FnOnce() -> Option<(RECT, Self)>,
    ) -> Option<bool> {
        if self.editor.is_some() || self.origin.is_some() || (pt.x >= bounds.left && pt.x < bounds.right
            && pt.y >= bounds.top && pt.y < bounds.bottom) {
            return Some(false);
        }
        let (rect, mut next) = load()?;
        if rect == *bounds {
            return Some(false);
        }
        self.canvas = None;
        next.mode = self.mode;
        next.edit_default = self.edit_default;
        next.canvas = Some(Canvas::new(&next.frame).ok()?);
        next.crosshair = self.crosshair.take();
        *bounds = rect;
        next.area = next.at(local_point(pt, *bounds));
        *self = next;
        Some(true)
    }

    pub(super) unsafe fn pick(mut self, mut bounds: RECT, keys: PickerKeys, options: &mut EditOptions) -> Option<Frame> {
        self.mode = keys.mode;
        self.edit_default = options.enabled;
        let mut keys = Some(keys);
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor).is_ok() {
            self.follow_cursor(&mut bounds, cursor)?;
        }
        // Prepare the frozen image before the overlay becomes visible.
        if self.canvas.is_none() {
            self.canvas = Some(Canvas::new(&self.frame).ok()?);
        }
        let class = w!("NockRegionPick");
        let inst = GetModuleHandleW(None).ok()?.into();
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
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
        self.area = self.at(local_point(cursor, bounds));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        // Receive moves over other monitors without a global hook or polling.
        SetCapture(hwnd);
        self.set_crosshair(wc.hCursor);
        let mut msg = MSG::default();
        while !self.finished && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            // A synchronous focus/capture change can cancel us inside GetMessage.
            if self.finished { break; }
            if let Some(keys) = &keys { keys.route(&mut msg, hwnd); }
            if msg.hwnd == hwnd && self.editor.is_none() && msg.message == WM_LBUTTONDBLCLK {
                msg.message = WM_LBUTTONDOWN;
            }
            if msg.hwnd == hwnd && self.editor.is_some()
                && (matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_KEYDOWN)
                    || (msg.message == WM_TIMER && msg.wParam.0 == editor::TEXT_TIMER))
            {
                let event = self.editor.as_mut().unwrap().input(&msg, bounds, self.crosshair.as_ref());
                match event {
                    Event::Idle => continue,
                    Event::Redraw => {}
                    Event::Copy => self.finished = true,
                    Event::Cancel => self.cancel(),
                    Event::Type(_) | Event::Save => {
                        // Modal dialogs pump their own messages and need Esc/Enter.
                        self.dialog = true;
                        drop(keys.take());
                        let _ = ReleaseCapture();
                        self.editor_dialog(hwnd, event, options);
                        self.dialog = false;
                        if !self.finished {
                            keys = Some(PickerKeys::register(self.mode));
                            let _ = SetForegroundWindow(hwnd);
                            let _ = SetFocus(Some(hwnd));
                            SetCapture(hwnd);
                        }
                    }
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                continue;
            }
            if msg.hwnd == hwnd && (matches!(msg.message, WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP)
                || (self.mode == CaptureMode::Region && msg.message == WM_KEYDOWN && msg.wParam.0 == VK_RETURN.0 as usize)) {
                let mut pt = msg.pt;
                if msg.message == WM_KEYDOWN {
                    let _ = GetCursorPos(&mut pt);
                }
                match self.follow_cursor(&mut bounds, pt) {
                    Some(true) => {
                        self.set_crosshair(wc.hCursor);
                        if SetWindowPos(hwnd, None, bounds.left, bounds.top, self.frame.w, self.frame.h,
                            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS).is_err() {
                            self.cancel();
                            break;
                        }
                        let _ = InvalidateRect(Some(hwnd), None, false);
                        let _ = UpdateWindow(hwnd);
                    }
                    Some(false) => {}
                    None => { self.cancel(); break; }
                }
                // Messages queued before the move may still carry old client coordinates.
                if msg.message != WM_KEYDOWN {
                    let p = local_point(pt, bounds);
                    msg.lParam = LPARAM((p.x as u16 as isize) | ((p.y as u16 as isize) << 16));
                }
            }
            DispatchMessageW(&msg);
            if msg.hwnd == hwnd && msg.message == WM_LBUTTONUP && self.begin_edit(msg.wParam, options.pen) {
                let _ = InvalidateRect(Some(hwnd),None,false);
            }
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
        if GetForegroundWindow() == hwnd && IsWindow(Some(previous)).as_bool() {
            let _ = SetForegroundWindow(previous);
        }
        let _ = DestroyWindow(hwnd);
        drop(keys);
        if let Some(editor) = &self.editor { options.pen = editor.pen; }
        if !self.finished {
            return None;
        }
        self.into_selection()
    }
    fn begin_edit(&mut self, modifiers: WPARAM, pen: (u8, u8)) -> bool {
        let shift = modifiers.0 & 4 != 0; // MK_SHIFT at mouse release
        if !self.finished || self.mode != CaptureMode::Region || self.edit_default == shift {
            return false;
        }
        let (Some(area), Some(canvas)) = (self.area, &self.canvas) else { return false };
        self.finished = false;
        self.editor = Some(Editor::new(area, self.scale, pen, &self.frame, &canvas.gfx));
        true
    }

    fn into_selection(mut self) -> Option<Frame> {
        let area = self.area?;
        if let Some(editor) = self.editor.take().filter(Editor::annotated) {
            // Repaint only the frozen image and marks, without the picker UI.
            let canvas = self.canvas.as_ref()?;
            let g = &canvas.gfx;
            let (w,h) = (self.frame.w,self.frame.h);
            g.begin(w,h).ok()?;
            g.draw_bitmap(&canvas.picture,Rect::new(0.,0.,w as f32,h as f32),0.,1.);
            editor.draw_marks(g);
            g.end().ok()?;
            if !g.read_bgra(&mut self.frame.bytes[54..]) { return None; }
        }
        self.canvas = None;
        if area == self.bounds() {
            Some(self.frame)
        } else {
            self.frame.crop(area)
        }
    }
    fn cancel(&mut self) {
        self.area = None;
        self.origin = None;
        self.finished = true;
    }
}
fn local_point(p: POINT, screen: RECT) -> POINT {
    POINT { x: p.x - screen.left, y: p.y - screen.top }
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
    if picker.dialog && !matches!(m, WM_PAINT | WM_ERASEBKGND | WM_CLOSE | WM_DISPLAYCHANGE) {
        return DefWindowProcW(h,m,w,l);
    }
    let p = POINT {
        x: l.0 as i16 as i32,
        y: (l.0 >> 16) as i16 as i32,
    };
    match m {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            if let Some(cursor) = &picker.crosshair {
                SetCursor(Some(cursor.0));
                return LRESULT(1);
            }
            return DefWindowProcW(h, m, w, l);
        }
        WM_PAINT => picker.paint(h),
        WM_MOUSEMOVE | WM_LBUTTONDOWN => {
            if m == WM_LBUTTONDOWN {
                picker.origin = Some(p);
                picker.dragging = false;
            }
            let was_dragging = picker.dragging;
            let area = picker.at(p);
            if picker.area != area || picker.dragging != was_dragging {
                picker.area = area;
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
        WM_LBUTTONUP if picker.origin.is_some() => {
            picker.area = picker.at(p);
            picker.finished = picker.area.is_some();
            picker.origin = None;
        }
        WM_KEYDOWN if w.0 == VK_RETURN.0 as usize => {
            if picker.mode != CaptureMode::Region { return LRESULT(0); }
            picker.area = Some(picker.bounds());
            picker.finished = true;
            picker.origin = None;
        }
        WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize => picker.cancel(),
        WM_CLOSE | WM_KILLFOCUS | WM_RBUTTONDOWN | WM_DISPLAYCHANGE => picker.cancel(),
        WM_CAPTURECHANGED if !picker.finished => picker.cancel(),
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
        Picker::new(
            Frame::new(800, 500).unwrap(),
            vec![RECT {
                left: 100,
                top: 100,
                right: 300,
                bottom: 200,
            }],
            1.,
        )
    }
    #[test]
    fn picker_hotkeys_route_only_the_owned_thread_messages() {
        let hwnd = HWND(std::ptr::dangling_mut());
        // Synthetic registrations must never unregister keys from this test thread.
        let mut keys = std::mem::ManuallyDrop::new(PickerKeys { mode: CaptureMode::Region, cancel: false, screen: false });
        let mut event = MSG { message: WM_HOTKEY, wParam: WPARAM(SCREEN_KEY as usize), ..Default::default() };
        keys.route(&mut event, hwnd);
        assert_eq!(event.message, WM_HOTKEY);
        keys.screen = true;
        event.hwnd = hwnd;
        keys.route(&mut event, hwnd);
        assert_eq!(event.message, WM_HOTKEY);
        event.hwnd = HWND::default();
        keys.route(&mut event, hwnd);
        assert_eq!(event.hwnd, hwnd);
        assert_eq!(event.message, WM_KEYDOWN);
        assert_eq!(event.wParam.0, VK_RETURN.0 as usize);
    }

    #[test]
    #[ignore = "Windows thread hotkey registration, no keyboard input sent to the desktop"]
    fn native_picker_hotkeys_work_without_focus_and_release_both_keys() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        unsafe {
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, w!("STATIC"), w!(""),
                WS_POPUP, -32000, -32000, 10, 10, None, None, None, None).unwrap();
            for id in [SCREEN_KEY, CANCEL_KEY, SCREEN_KEY] {
                let keys = PickerKeys::register(CaptureMode::Region);
                assert!(keys.screen && keys.cancel, "Esc or Enter is already in use");
                let mut p = picker();
                p.area = Some(p.windows[0]);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut p as *mut _ as isize);
                assert_ne!(GetForegroundWindow(), hwnd);
                PostThreadMessageW(GetCurrentThreadId(), WM_HOTKEY, WPARAM(id as usize), LPARAM(0)).unwrap();
                let mut msg = MSG::default();
                assert!(PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool());
                keys.route(&mut msg, hwnd);
                assert_eq!(msg.hwnd, hwnd);
                proc(hwnd, msg.message, msg.wParam, msg.lParam);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                assert!(p.finished);
                assert_eq!(p.area, (id == SCREEN_KEY).then_some(p.bounds()));
            }
            let keys = PickerKeys::register(CaptureMode::Ocr);
            assert!(keys.cancel && !keys.screen);
            DestroyWindow(hwnd).unwrap();
        }
    }

    #[test]
    fn full_selection_reuses_the_frozen_frame() {
        let mut p = picker();
        let original = p.frame.bytes.as_ptr();
        p.area = Some(p.bounds());
        assert_eq!(p.into_selection().unwrap().bytes.as_ptr(), original);
        let mut p = picker();
        p.area = Some(p.windows[0]);
        assert_eq!(p.into_selection().unwrap().dimensions(), (200, 100));
        assert!(picker().into_selection().is_none());
    }
    #[test]
    fn desktop_and_maximized_hover_keep_the_mask_until_dragging() {
        let mut p = picker();
        assert!(p.brighten(p.windows[0]));
        assert!(!p.brighten(p.bounds()));
        assert!(!p.brighten(RECT {
            left: 0,
            top: 0,
            right: 800,
            bottom: 470
        }));
        p.origin = Some(POINT { x: 0, y: 0 });
        for d in 0..4 {
            let r = p.at(POINT { x: d, y: d }).unwrap();
            assert_eq!(r, p.bounds());
            assert!(!p.brighten(r), "press or jitter must not flash the desktop");
        }
        let dragged = p.at(POINT { x: 4, y: 1 }).unwrap();
        assert!(p.brighten(dragged));
        assert_eq!(p.at(POINT::default()).unwrap(), RECT { left: 0, top: 0, right: 1, bottom: 1 });
        assert_eq!(p.at(POINT { x: 1200, y: 900 }), Some(p.bounds()));
        assert!(p.brighten(p.bounds()));
    }
    #[test]
    fn ocr_waits_for_a_drag_over_windows_and_desktop() {
        let mut p = picker();
        p.mode = CaptureMode::Ocr;
        for point in [POINT { x: 150, y: 150 }, POINT { x: 600, y: 40 }] {
            assert_eq!(p.at(point), None);
            p.origin = Some(point);
            assert_eq!(p.at(point), None);
            assert_eq!(p.at(POINT { x: point.x + 3, y: point.y - 2 }), None);
            p.origin = None;
        }
        p.origin = Some(POINT { x: 150, y: 150 });
        assert_eq!(p.at(POINT { x: 130, y: 140 }),
            Some(RECT { left: 130, top: 140, right: 151, bottom: 151 }));
    }
    #[test]
    fn pixelperch_click_drag_edges_and_size_label_rules() {
        let mut p = picker();
        assert_eq!(p.at(POINT { x: 150, y: 150 }), Some(p.windows[0]));
        assert_eq!(p.at(POINT { x: 600, y: 40 }), Some(p.bounds()));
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
            let r = label_place(part, (120, 24), 8, p.bounds());
            assert!(r.left >= 0 && r.right <= 800 && r.top >= 0 && r.bottom <= 500);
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
    #[ignore = "offscreen Direct2D surfaces with two simulated monitors"]
    fn simulated_picker_switches_scale_and_locks_the_start_screen() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut p = picker();
        let main = p.bounds();
        let left = RECT { left: -600, top: -50, right: 0, bottom: 350 };
        let mut bounds = main;
        let a = POINT { x: 25, y: 60 };
        let b = POINT { x: -60, y: 70 };
        p.mode = CaptureMode::Ocr;
        assert_eq!(p.follow_with(&mut bounds, a, || panic!("same screen")), Some(false));
        assert_eq!(p.follow_with(&mut bounds, b, || {
            Some((left, Picker::new(Frame::new(600, 400)?, vec![], 1.5)))
        }), Some(true));
        assert_eq!((bounds, p.scale, p.area), (left, 1.5, None));
        assert!(p.mode == CaptureMode::Ocr);
        p.origin = Some(local_point(b, bounds));
        assert_eq!(p.follow_with(&mut bounds, a, || panic!("drag in progress")), Some(false));
        assert_eq!(p.at(local_point(a, bounds)), Some(RECT { left: 540, top: 110, right: 600, bottom: 121 }));
        p.origin = None;
        assert_eq!(p.follow_with(&mut bounds, a, || Some((main, picker()))), Some(true));
        assert_eq!((bounds, p.scale, p.dragging), (main, 1., false));
        drop(p);
        unsafe { CoUninitialize() };
    }
    #[test]
    #[ignore = "reads two physical displays in memory; synthetic cursor positions, no clipboard writes"]
    fn native_picker_follows_displays_until_selection_starts() {
        use windows::Win32::UI::HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let monitors = sys::monitor_list();
            assert!(monitors.len() >= 2, "requires two displays");
            let (a, b) = (&monitors[0], &monitors[1]);
            let mut bounds = a.rect;
            let mut p = screen_picker(a, CaptureMode::Region).unwrap();
            let pt_a = POINT { x: a.rect.left + 20, y: a.rect.top + 30 };
            let pt_b = POINT { x: b.rect.left + 60, y: b.rect.top + 70 };
            assert_eq!(p.follow_cursor(&mut bounds, pt_a), Some(false));
            assert_eq!(p.follow_cursor(&mut bounds, pt_b), Some(true));
            assert_eq!(bounds, b.rect);
            assert_eq!(p.scale, b.scale);
            assert_eq!(p.frame.w, b.rect.right - b.rect.left);
            assert_eq!(p.frame.h, b.rect.bottom - b.rect.top);
            assert_eq!(local_point(pt_b, bounds), POINT { x: 60, y: 70 });
            assert!(p.area.is_some());
            p.origin = Some(local_point(pt_b, bounds));
            assert_eq!(p.follow_cursor(&mut bounds, pt_a), Some(false));
            assert_eq!(bounds, b.rect);
            let r = p.at(local_point(pt_a, bounds)).unwrap();
            assert_eq!(bounded(r, p.bounds()), Some(r));
            p.origin = None;
            assert_eq!(p.follow_cursor(&mut bounds, pt_a), Some(true));
            assert_eq!(bounds, a.rect);
            assert_eq!(p.scale, a.scale);
            assert!(!p.dragging);
            drop(p);
            let _ = SetThreadDpiAwarenessContext(previous);
            CoUninitialize();
        }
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
            p.area = p.at(POINT { x: 150, y: 150 });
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
            p.draw(dc).unwrap();
            let _ = GdiFlush();
            let before = GetGuiResources(process, GR_GDIOBJECTS);
            for _ in 0..20 {
                p.draw(dc).unwrap();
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
                p.bounds(),
                RECT {
                    left: 0,
                    top: 0,
                    right: 800,
                    bottom: 470,
                },
            ] {
                p.area = Some(hovered);
                p.draw(dc).unwrap();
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
            // Verify the actual pixels before pressing, on press, and after dragging.
            p.windows = vec![p.area.unwrap()];
            p.origin = Some(POINT { x: 10, y: 10 });
            p.area = p.at(POINT { x: 11, y: 12 });
            p.draw(dc).unwrap();
            let _ = GdiFlush();
            let preview = std::slice::from_raw_parts(bits.cast::<u8>(), 800 * 500 * 4);
            assert!(preview[(150 * 800 + 150) * 4] < 120, "press erased the mask");
            p.area = p.at(POINT { x: 260, y: 260 });
            p.draw(dc).unwrap();
            let _ = GdiFlush();
            let preview = std::slice::from_raw_parts(bits.cast::<u8>(), 800 * 500 * 4);
            assert_eq!(
                &preview[(150 * 800 + 150) * 4..(150 * 800 + 150) * 4 + 3],
                &[160, 180, 200]
            );
            assert!(preview[(350 * 800 + 400) * 4] < 120, "drag erased the surrounding mask");
            p.origin = None;
            p.dragging = false;
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut p as *mut _ as isize);
            proc(hwnd, WM_LBUTTONUP, WPARAM(0), LPARAM(0));
            assert!(!p.finished); // Ignore an opening click's release.
            p.mode = CaptureMode::Ocr;
            let previous = p.area;
            proc(hwnd, WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0));
            assert!(!p.finished);
            assert_eq!(p.area, previous);
            let point = |x: isize, y: isize| LPARAM(x | (y << 16));
            for pos in [point(50, 50), point(400, 350)] {
                proc(hwnd, WM_LBUTTONDOWN, WPARAM(0), pos);
                proc(hwnd, WM_LBUTTONUP, WPARAM(0), pos);
                assert!(!p.finished && p.area.is_none() && p.origin.is_none());
            }
            proc(hwnd, WM_LBUTTONDOWN, WPARAM(0), point(50, 50));
            proc(hwnd, WM_LBUTTONUP, WPARAM(0), point(100, 90));
            assert!(p.finished);
            assert_eq!(p.area, Some(RECT { left: 50, top: 50, right: 101, bottom: 91 }));
            p.finished = false;
            p.dragging = false;
            p.mode = CaptureMode::Region;
            proc(hwnd, WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(0));
            assert!(p.finished);
            assert_eq!(p.area, Some(p.bounds()));
            for (message, key) in [
                (WM_KEYDOWN, VK_ESCAPE.0 as usize),
                (WM_KILLFOCUS, 0),
                (WM_DISPLAYCHANGE, 0),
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
