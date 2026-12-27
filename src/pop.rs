//! Dropdown panels under the top-bar icons (Wi-Fi, Bluetooth, volume, battery,
//! calendar). One small layered window that is
//! shown only while a dropdown is open. Closes when the pointer leaves it, when
//! you click into another window, or when you click its icon again.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::bar::{theme, BarAct, BAR_H};
use crate::gfx::*;
use crate::sys;
use crate::text_input;

const POP_W: f32 = 300.0;
pub(crate) const PANEL_TIP_HEIGHT: f32 = 26.0;
const POP_MAX_H: f32 = 340.0;
const GAP: f32 = 4.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
pub const T_POPLEAVE: usize = 7;
/// Connecting animation tick (only runs while a Wi-Fi / Bluetooth attempt is in progress).
pub const T_LINK: usize = 11;
/// Hover delay before the Wi-Fi / Bluetooth tooltip appears.
pub const T_TIP: usize = 12;
/// Clears the "Connected / Couldn't connect" message after a few seconds.
pub const T_LINKMSG: usize = 13;
const TIP_W: f32 = 250.0;

const GREEN: Color = Color(0.45, 0.85, 0.5, 1.0);
const RED: Color = Color(1.0, 0.45, 0.4, 1.0);

/// A Wi-Fi password being typed into the dropdown.
#[derive(Clone)]
pub struct PwEntry {
    pub ssid: String,
    pub auth: String,
    pub buf: Vec<u16>,
    pub show: bool,
    pub cursor: Option<usize>,
}

impl PwEntry {
    /// Caret index in `buf` (UTF-16 units); None keeps it at the end.
    pub(crate) fn cursor(&self) -> usize {
        self.cursor.unwrap_or(self.buf.len()).min(self.buf.len())
    }
}

/// Eight dots chasing each other, the usual "working" indicator.
fn spinner(g: &Gfx, cx: f32, cy: f32, phase: u32, c: Color) {
    for i in 0..8u32 {
        let a = i as f32 * std::f32::consts::TAU / 8.0;
        let behind = (phase + 8 - i % 8) % 8;
        let k = 1.0 - behind as f32 / 8.0;
        g.fill_circle(
            cx + 6.5 * a.cos(),
            cy + 6.5 * a.sin(),
            1.8,
            Color(c.0, c.1, c.2, c.3 * (0.2 + 0.8 * k)),
        );
    }
}

#[derive(Clone, Copy)]
enum PopAct {
    Toggle(u8), // 0 = Wi-Fi, 1 = Bluetooth
    Mute,
    Vol(Rect),
    Bri(Rect),
    Wifi(usize),
    Bt(usize),
    Link(&'static str),
    CalMonth(i32),
    CalToday,
    PwField,
    PwShow,
    PwJoin,
    PwCancel,
}

pub struct Pop {
    pub hwnd: HWND,
    gfx: Gfx,
    pub kind: Option<BarAct>,
    /// Showing the small hover tooltip instead of the full dropdown.
    pub tip: bool,
    pub(crate) panel_tip: bool,
    anchor_px: i32,
    hits: Vec<(Rect, PopAct)>,
    hot: Option<usize>,
    tracking: bool,
    drag: Option<Rect>,
    h: f32,
}

impl Pop {
    #[cfg(test)]
    pub(crate) fn demo_caret_rect(&self) -> Option<Rect> {
        self.gfx.caret_rect()
    }

    /// (width, height, stride in px, pixels) of the last drawn dropdown, for the demo assets.
    #[cfg(test)]
    pub fn demo_snapshot(&self, scale: f32) -> (i32, i32, i32, Vec<u8>) {
        let (bw, _bh, buf) = self.gfx.snapshot();
        ((POP_W * scale).round() as i32, (self.h * scale).round() as i32, bw, buf)
    }

    pub fn new(hwnd: HWND, scale: f32) -> Option<Pop> {
        let gfx = Gfx::new(
            ((POP_W.max(400.0) + 2.0) * scale).ceil() as i32,
            ((POP_MAX_H + 2.0) * scale).ceil() as i32,
            scale,
        )
        .ok()?;
        Some(Pop {
            hwnd,
            gfx,
            kind: None,
            tip: false,
            panel_tip: false,
            anchor_px: 0,
            hits: Vec::new(),
            hot: None,
            tracking: false,
            drag: None,
            h: 100.0,
        })
    }
}

impl App {
    pub fn is_pop(&self, h: HWND) -> bool {
        self.pop.as_ref().map(|p| p.hwnd == h).unwrap_or(false)
    }

    pub fn rebuild_pop(&mut self) {
        let Some(old) = self.pop.take() else { return };
        let hwnd = old.hwnd;
        self.ime.clear(hwnd);
        self.pop = Pop::new(hwnd, self.scale);
        if let Some(p) = self.pop.as_mut() {
            p.kind = None;
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub fn pop_kind(&self) -> Option<BarAct> {
        self.pop.as_ref().and_then(|p| p.kind)
    }

    /// Open the dropdown for `kind` under `anchor_px` (screen x of the icon's centre);
    /// opening the one that is already open closes it.
    pub fn open_pop(&mut self, kind: BarAct, anchor_px: i32) {
        if self.launcher_open() {
            self.close_launcher();
        }
        self.kill_timer(T_TIP);
        if self.pop_kind() == Some(kind) && !self.pop_is_tip() {
            self.close_pop();
            return;
        }
        if self.expanded && !self.pinned {
            self.set_expanded(false);
        }
        match kind {
            BarAct::Wifi => sys::wifi_scan_async(self.hwnd.0 as isize),
            BarAct::Bluetooth => {
                let _ = self.radio.tx.send(crate::radio::Req::Devices);
            }
            BarAct::Volume => self.read_volume(),
            BarAct::Brightness => sys::brightness_load(self.hwnd.0 as isize),
            BarAct::Battery | BarAct::Clock => {}
        }
        let _ = self.radio.tx.send(crate::radio::Req::Refresh);
        let Some(p) = self.pop.as_mut() else { return };
        p.kind = Some(kind);
        self.cal_off = 0;
        let Some(p) = self.pop.as_mut() else { return };
        p.tip = false;
        p.panel_tip = false;
        p.anchor_px = anchor_px;
        p.hot = None;
        p.drag = None;
        self.render_pop();
        unsafe {
            if let Some(p) = &self.pop {
                let _ = ShowWindow(p.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.raise_windows();
        self.set_timer(T_POPLEAVE, 2500);
        self.render_bar();
    }

    pub fn close_pop(&mut self) {
        if self.pw.is_some() {
            self.end_pw(false);
        }
        let Some(p) = self.pop.as_mut() else { return };
        if p.kind.is_none() && !p.panel_tip {
            return;
        }
        let redraw_bar = p.kind.is_some();
        p.kind = None;
        p.tip = false;
        p.panel_tip = false;
        p.drag = None;
        unsafe {
            if GetCapture() == p.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = ShowWindow(p.hwnd, SW_HIDE);
        }
        self.kill_timer(T_POPLEAVE);
        if redraw_bar {
            self.render_bar();
        }
    }

    /// Data for the open dropdown changed (Wi-Fi name, device list, radio state).
    pub fn on_pop_data(&mut self) {
        let res = sys::WIFI.lock().unwrap().last.take();
        if let Some((t, ok)) = res {
            self.notify_result(BarAct::Wifi, t, ok);
        }
        self.sync_link_timer();
        if self.pop_kind().is_some() {
            self.render_pop();
        }
    }

    pub fn pop_is_tip(&self) -> bool {
        self.pop.as_ref().map(|p| p.tip && p.kind.is_some()).unwrap_or(false)
    }

    // ------------------------------------------- connecting / results / tooltip --

    /// Start or stop the connecting animation to match what is in progress.
    pub fn sync_link_timer(&mut self) {
        let busy = self.bt_busy.is_some()
            || sys::WIFI.lock().map(|w| w.busy.is_some()).unwrap_or(false);
        if busy {
            if self.link_phase == 0 {
                self.link_phase = 1;
                self.render_bar();
            }
            self.set_timer(T_LINK, 100);
        } else if self.link_phase != 0 {
            self.kill_timer(T_LINK);
            self.link_phase = 0;
            self.render_bar();
        }
    }

    pub fn on_link_tick(&mut self) {
        self.link_phase = self.link_phase.wrapping_add(1).max(1);
        self.render_bar();
        if matches!(self.pop_kind(), Some(BarAct::Wifi) | Some(BarAct::Bluetooth)) {
            self.render_pop();
        }
    }

    /// Remember the outcome and show it: inside an open dropdown, otherwise as a
    /// small tooltip under the icon for a few seconds.
    pub fn notify_result(&mut self, kind: BarAct, text: String, ok: bool) {
        self.link_msg = Some((kind, text, ok));
        self.buddy_event(crate::buddy::BuddyEv::Result(ok));
        self.set_timer(T_LINKMSG, 4000);
        let full_open = self.pop_kind().is_some() && !self.pop_is_tip();
        if !full_open {
            if let Some(a) = self.bar_anchor(kind) {
                self.show_tip(kind, a);
            }
        }
    }

    pub fn on_linkmsg_timer(&mut self) {
        self.kill_timer(T_LINKMSG);
        self.link_msg = None;
        if self.pop_is_tip() {
            let hovering = self.bar.as_ref().and_then(|b| b.hot) == self.pop_kind();
            if hovering {
                self.render_pop();
            } else {
                self.close_pop();
            }
        } else if self.pop_kind().is_some() {
            self.render_pop();
        }
    }

    /// A Bluetooth connect/disconnect attempt finished.
    pub fn on_bt_done(&mut self, ok: bool) {
        let Some((_, on, name)) = self.bt_busy.take() else { return };
        let text = match (ok, on) {
            (true, true) => format!("已连接到 {name}"),
            (true, false) => format!("已断开与 {name} 的连接"),
            (false, true) => format!("无法连接到 {name}"),
            (false, false) => format!("无法断开与 {name} 的连接"),
        };
        self.notify_result(BarAct::Bluetooth, text, ok);
        self.sync_link_timer();
        self.render_bar();
        if self.pop_kind().is_some() {
            self.render_pop();
        }
    }

    /// The pointer moved onto / off a bar item.
    pub fn bar_hover_changed(&mut self, hot: Option<BarAct>) {
        let full_open = self.pop_kind().is_some() && !self.pop_is_tip();
        match hot {
            Some(BarAct::Wifi | BarAct::Bluetooth | BarAct::Clock) if !full_open => {
                self.set_timer(T_TIP, 350);
            }
            _ => {
                self.kill_timer(T_TIP);
                if self.pop_is_tip() {
                    self.set_timer(T_POPLEAVE, 250);
                }
            }
        }
    }

    pub fn on_tip_timer(&mut self) {
        self.kill_timer(T_TIP);
        if self.pop_kind().is_some() && !self.pop_is_tip() {
            return;
        }
        let hot = self.bar.as_ref().and_then(|b| b.hot);
        if let Some(k @ (BarAct::Wifi | BarAct::Bluetooth | BarAct::Clock)) = hot {
            if let Some(a) = self.bar_anchor(k) {
                self.show_tip(k, a);
            }
        }
    }

    /// Small read-only box under an icon: what is connected right now.
    fn show_tip(&mut self, kind: BarAct, anchor_px: i32) {
        match kind {
            BarAct::Clock => {},
            BarAct::Wifi => sys::wifi_status_async(self.hwnd.0 as isize),
            BarAct::Bluetooth => {
                let _ = self.radio.tx.send(crate::radio::Req::Devices);
            }
            _ => return,
        }
        let Some(p) = self.pop.as_mut() else { return };
        p.kind = Some(kind);
        p.tip = true;
        p.panel_tip = false;
        p.anchor_px = anchor_px;
        p.hot = None;
        p.drag = None;
        self.kill_timer(T_POPLEAVE);
        self.render_pop();
        unsafe {
            if let Some(p) = &self.pop {
                let _ = ShowWindow(p.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        self.raise_windows();
    }

    pub(crate) fn show_panel_tip(&mut self, label: &str, anchor: i32, top: i32) {
        let Some(p) = self.pop.as_mut() else { return };
        if p.kind.is_some() {
            return;
        }
        let g = &p.gfx;
        let (w, h) = ((g.text_width(label, &g.fonts.small).ceil() + 20.0).min(400.0), PANEL_TIP_HEIGHT);
        let (pw, ph) = ((w * self.scale).round() as i32, (h * self.scale).round() as i32);
        if g.begin(pw, ph).is_err() {
            return;
        }
        let box_rect = Rect::new(0.5, 0.5, w - 1.0, h - 1.0);
        g.fill_rrect(box_rect, 8.0, Color(0.11, 0.11, 0.12, 0.96));
        g.stroke_rrect(box_rect, 8.0, Color::white(0.15), 1.0);
        g.text(label, box_rect, &g.fonts.small, Color::white(0.96), Align::Center);
        let _ = g.end();
        let x = (anchor - pw / 2).clamp(self.mon.left, (self.mon.right - pw).max(self.mon.left));
        let y = top.clamp(self.mon.top, (self.mon.bottom - ph).max(self.mon.top));
        let _ = g.present(p.hwnd, x, y, pw, ph);
        p.panel_tip = true;
        unsafe { let _ = ShowWindow(p.hwnd, SW_SHOWNOACTIVATE); }
        self.raise_windows();
    }

    // ------------------------------------------------------ Wi-Fi password --

    fn pop_activatable(&self, on: bool) {
        if let Some(p) = &self.pop {
            unsafe {
                let ex = GetWindowLongPtrW(p.hwnd, GWL_EXSTYLE);
                let flag = WS_EX_NOACTIVATE.0 as isize;
                let new = if on { ex & !flag } else { ex | flag };
                SetWindowLongPtrW(p.hwnd, GWL_EXSTYLE, new);
            }
        }
    }

    fn start_pw(&mut self, ssid: String, auth: String) {
        unsafe {
            self.pw_prev_fg = GetForegroundWindow();
        }
        self.pw = Some(PwEntry {
            ssid,
            auth,
            buf: Vec::new(),
            show: false,
            cursor: None,
        });
        self.pop_activatable(true);
        self.kill_timer(T_POPLEAVE);
        if let Some(p) = &self.pop {
            unsafe {
                let _ = SetForegroundWindow(p.hwnd);
            }
        }
        self.render_pop();
    }

    /// Stop typing a password. `refocus` hands the keyboard back to the previous window.
    pub fn end_pw(&mut self, refocus: bool) {
        if self.pw.take().is_none() {
            return;
        }
        if let Some(p) = &self.pop {
            self.ime.clear(p.hwnd);
        }
        self.pop_activatable(false);
        if refocus && !self.pw_prev_fg.0.is_null() {
            unsafe {
                let _ = SetForegroundWindow(self.pw_prev_fg);
            }
        }
        self.pw_prev_fg = HWND::default();
    }

    fn pw_join(&mut self) {
        let Some(pw) = self.pw.as_ref() else { return };
        let key = String::from_utf16_lossy(&pw.buf);
        let (ssid, auth) = (pw.ssid.clone(), pw.auth.clone());
        if key.chars().count() < 8 {
            self.link_msg = Some((
                BarAct::Wifi,
                "密码至少需要 8 个字符".into(),
                false,
            ));
            self.set_timer(T_LINKMSG, 4000);
            self.render_pop();
            return;
        }
        self.end_pw(true);
        sys::wifi_join_new_async(self.hwnd.0 as isize, ssid, auth, Some(key));
        self.sync_link_timer();
        self.render_bar();
        self.render_pop();
    }

    pub fn on_pop_leave_timer(&mut self) {
        self.kill_timer(T_POPLEAVE);
        if text_input::menu_open() { return; }
        let Some(p) = self.pop.as_ref() else { return };
        if p.kind.is_none() || p.drag.is_some() {
            return;
        }
        let inside = unsafe {
            let mut pt = POINT::default();
            let mut r = RECT::default();
            GetCursorPos(&mut pt).is_ok()
                && GetWindowRect(p.hwnd, &mut r).is_ok()
                && pt.x >= r.left
                && pt.x < r.right
                && pt.y >= r.top
                && pt.y < r.bottom
        };
        let hovering_icon = p.tip && self.bar.as_ref().and_then(|b| b.hot) == p.kind;
        if !inside && !hovering_icon {
            self.close_pop();
        }
    }

    // ------------------------------------------------------------ drawing --

    pub fn render_pop(&mut self) {
        let scale = self.scale;
        let light = self.bar.as_ref().map(|b| b.light).unwrap_or(false);
        let th = theme(light);
        let kind = match self.pop_kind() {
            Some(k) => k,
            None => return,
        };
        let tip_mode = self.pop_is_tip() && matches!(kind, BarAct::Wifi | BarAct::Bluetooth | BarAct::Clock);
        let phase = self.link_phase;
        let link_msg = self.link_msg.clone();
        let bt_busy = self.bt_busy.clone();
        let pw = self.pw.clone();
        let radios = self.radios;
        let wifi = sys::WIFI.lock().unwrap().clone();
        let devices = self.radio.devices.lock().unwrap().clone();
        let (vol, muted) = (self.volume, self.muted);
        let bri = self.brightness;
        let accent = self.bar_accent();
        let binfo = sys::battery_info();
        let (year, month, day, wday, hh, mm, ..) = sys::local_time();
        let clock24 = self.cfg.clock_24h;
        let cal_off = self.cal_off;
        let mon = self.mon;
        let Some(p) = self.pop.as_mut() else { return };
        let g = &p.gfx;
        let w = if tip_mode { TIP_W } else { POP_W };
        let surf = if light {
            Color(0.97, 0.97, 0.98, 0.95)
        } else {
            Color(0.11, 0.11, 0.12, 0.94)
        };
        let mut hits: Vec<(Rect, PopAct)> = Vec::new();

        // Rows are laid out first so the window height can match the content.
        let mut ops: Vec<Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)>> = Vec::new();
        let mut y = 14.0f32;

        let title = |t: &'static str, y: f32| -> Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)> {
            Box::new(move |g, _h, _| {
                g.text(t, Rect::new(16.0, y, 200.0, 24.0), &g.fonts.menu, th.t1, Align::Left);
            })
        };
        let line = |y: f32| -> Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)> {
            Box::new(move |g, _h, _| {
                g.fill_rrect(Rect::new(16.0, y, w - 32.0, 1.0), 0.0, th.line);
            })
        };
        let note = |t: String, y: f32, c: Color| -> Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)> {
            Box::new(move |g, _h, _| {
                g.text(&t, Rect::new(16.0, y, w - 32.0, 22.0), &g.fonts.small, c, Align::Left);
            })
        };
        let link = |t: &'static str, url: &'static str, y: f32| -> Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)> {
            Box::new(move |g, h, hot| {
                let r = Rect::new(8.0, y, w - 16.0, 30.0);
                let idx = h.len();
                if hot == Some(idx) {
                    g.fill_rrect(r, 7.0, th.hover);
                }
                g.text(t, Rect::new(16.0, y, w - 32.0, 30.0), &g.fonts.small, th.t1, Align::Left);
                h.push((r, PopAct::Link(url)));
            })
        };
        let switch = |on: bool, which: u8, y: f32| -> Box<dyn Fn(&Gfx, &mut Vec<(Rect, PopAct)>, Option<usize>)> {
            Box::new(move |g, h, _| {
                let r = Rect::new(w - 16.0 - 40.0, y + 1.0, 40.0, 22.0);
                let track = if on { accent } else { th.hover };
                g.fill_rrect(r, 11.0, track);
                let kx = if on { r.x + r.w - 11.0 } else { r.x + 11.0 };
                g.fill_circle(kx, r.cy(), 9.0, Color::white(1.0));
                h.push((Rect::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0), PopAct::Toggle(which)));
            })
        };

        match kind {
            BarAct::Clock if tip_mode => {
                let (year,m,d,wd,..)=sys::local_time();
                for pattern in ["yyyy年M月d日 dddd", "周数  农历  节日"] {
                    ops.push(note(crate::datetime::format(pattern,year,m,d,wd),y,th.t1));
                    y+=25.;
                }
            }
            BarAct::Wifi if tip_mode => {
                ops.push(title("Wi-Fi", y));
                y += 28.0;
                let msg = match &link_msg {
                    Some((BarAct::Wifi, t, ok)) => Some((t.clone(), if *ok { GREEN } else { RED })),
                    _ => None,
                };
                let (txt, col) = if let Some(m) = msg {
                    m
                } else if let Some(n) = &wifi.busy {
                    (format!("正在连接 {}…", n), th.t2)
                } else {
                    match (radios.wifi, &wifi.connected) {
                        (None, _) => ("不可用".to_string(), th.t2),
                        (Some(false), _) => ("已关闭".to_string(), th.t2),
                        (Some(true), Some(n)) => (format!("已连接到 {}", n), th.t1),
                        (Some(true), None) => ("未连接".to_string(), th.t2),
                    }
                };
                ops.push(note(txt, y, col));
                y += 26.0;
                if wifi.busy.is_none() {
                    if let Some(c) = &wifi.connected {
                        if let Some(n) = wifi.nets.iter().find(|n| &n.ssid == c) {
                            ops.push(note(format!("信号强度 {}%", n.signal), y, th.t2));
                            y += 24.0;
                        }
                    }
                }
                y += 6.0;
            }
            BarAct::Bluetooth if tip_mode => {
                ops.push(title("蓝牙", y));
                y += 28.0;
                let msg = match &link_msg {
                    Some((BarAct::Bluetooth, t, ok)) => Some((t.clone(), if *ok { GREEN } else { RED })),
                    _ => None,
                };
                if let Some((t, c)) = msg {
                    ops.push(note(t, y, c));
                    y += 26.0;
                } else if let Some((_, on, name)) = &bt_busy {
                    let v = if *on { "正在连接" } else { "正在断开" };
                    ops.push(note(format!("{} {}\u{2026}", v, name), y, th.t2));
                    y += 26.0;
                }
                if radios.bluetooth != Some(true) {
                    let t = if radios.bluetooth.is_none() { "不可用" } else { "已关闭" };
                    ops.push(note(t.into(), y, th.t2));
                    y += 26.0;
                } else {
                    let conn: Vec<String> = devices
                        .iter()
                        .filter(|d| d.connected)
                        .map(|d| d.name.clone())
                        .collect();
                    if conn.is_empty() {
                        ops.push(note("未连接设备".into(), y, th.t2));
                        y += 26.0;
                    }
                    for name in conn {
                        let yy = y;
                        ops.push(Box::new(move |g, _h, _| {
                            g.fill_circle(22.0, yy + 11.0, 3.5, accent);
                            g.text(&name, Rect::new(34.0, yy, w - 50.0, 22.0), &g.fonts.small, th.t1, Align::Left);
                        }));
                        y += 24.0;
                    }
                }
                y += 6.0;
            }
            BarAct::Wifi => {
                ops.push(title("Wi-Fi", y));
                ops.push(switch(radios.wifi == Some(true), 0, y));
                y += 36.0;
                let status = match radios.wifi {
                    None => "此电脑无法使用 Wi-Fi".to_string(),
                    Some(false) => "已关闭".to_string(),
                    Some(true) => match (&wifi.busy, &wifi.connected) {
                        (Some(n), _) => format!("正在连接 {}…", n),
                        (None, Some(n)) => format!("已连接到 {}", n),
                        (None, None) => "未连接".to_string(),
                    },
                };
                ops.push(note(status, y, th.t2));
                y += 26.0;
                if let Some((BarAct::Wifi, t, ok)) = &link_msg {
                    ops.push(note(t.clone(), y, if *ok { GREEN } else { RED }));
                    y += 26.0;
                }
                y += 4.0;
                if radios.wifi == Some(true) {
                    if let Some(entry) = &pw {
                        // password form
                        let ssid = entry.ssid.clone();
                        ops.push(note(format!("{} 的密码", ssid), y, th.t1));
                        y += 26.0;
                        let password = String::from_utf16_lossy(&entry.buf);
                        let shown = if entry.show {
                            password.clone()
                        } else {
                            "\u{2022}".repeat(password.chars().count())
                        };
                        let caret = if entry.show {
                            entry.cursor()
                        } else {
                            let cur = entry.cursor().min(entry.buf.len());
                            String::from_utf16_lossy(&entry.buf[..cur]).chars().count()
                        };
                        let empty = entry.buf.is_empty();
                        let field = Rect::new(16.0, y, w - 32.0, 32.0);
                        ops.push(Box::new(move |g, hits, _| {
                            hits.push((field, PopAct::PwField));
                            g.fill_rrect(field, 8.0, th.hover);
                            g.stroke_rrect(field, 8.0, accent, 1.5);
                            let input = Rect::new(field.x + 10.0, field.y, field.w - 20.0, field.h);
                            if empty {
                                let hint = Rect::new(input.x + 6.0, input.y, input.w - 6.0, input.h);
                                g.text("输入密码", hint, &g.fonts.small, th.t2, Align::Left);
                            }
                            g.edit_text_at(&shown, "", input, &g.fonts.small, th.t1, Some(caret));
                        }));
                        y += 42.0;
                        let ready = entry.buf.len() >= 8;
                        let show_label = if entry.show { "隐藏" } else { "显示" };
                        let by = y;
                        ops.push(Box::new(move |g, h, hot| {
                            let sr = Rect::new(12.0, by, 56.0, 28.0);
                            let i = h.len();
                            if hot == Some(i) {
                                g.fill_rrect(sr, 7.0, th.hover);
                            }
                            g.text(show_label, sr, &g.fonts.small, th.t2, Align::Center);
                            h.push((sr, PopAct::PwShow));
                            let cr = Rect::new(w - 16.0 - 80.0 - 8.0 - 72.0, by, 72.0, 28.0);
                            let i = h.len();
                            if hot == Some(i) {
                                g.fill_rrect(cr, 7.0, th.hover);
                            }
                            g.text("取消", cr, &g.fonts.small, th.t1, Align::Center);
                            h.push((cr, PopAct::PwCancel));
                            let jr = Rect::new(w - 16.0 - 80.0, by, 80.0, 28.0);
                            let bg = if ready { accent } else { th.hover };
                            g.fill_rrect(jr, 7.0, bg);
                            let tc = if ready { Color::white(1.0) } else { th.t2 };
                            g.text("连接", jr, &g.fonts.small, tc, Align::Center);
                            h.push((jr, PopAct::PwJoin));
                        }));
                        y += 36.0;
                    } else {
                        if wifi.nets.is_empty() {
                            ops.push(note("正在搜索网络…".into(), y, th.t2));
                            y += 28.0;
                        }
                        let busy_ssid = wifi.busy.clone();
                        for (i, n) in wifi.nets.iter().enumerate() {
                            let is_conn = wifi.connected.as_deref() == Some(n.ssid.as_str());
                            let is_busy = busy_ssid.as_deref() == Some(n.ssid.as_str());
                            let dim = busy_ssid.is_some() && !is_busy;
                            let (name, secure, signal) = (n.ssid.clone(), n.secure, n.signal);
                            let yy = y;
                            ops.push(Box::new(move |g, h, hot| {
                                let r = Rect::new(8.0, yy, w - 16.0, 28.0);
                                let idx = h.len();
                                if hot == Some(idx) && !dim {
                                    g.fill_rrect(r, 7.0, th.hover);
                                }
                                if is_conn && !is_busy {
                                    g.fill_circle(22.0, yy + 14.0, 3.5, accent);
                                }
                                let nc = if dim { th.t2 } else { th.t1 };
                                g.text(&name, Rect::new(34.0, yy, w - 120.0, 28.0), &g.fonts.small, nc, Align::Left);
                                if is_busy {
                                    spinner(g, w - 30.0, yy + 14.0, phase, accent);
                                } else {
                                    if secure {
                                        g.icon('\u{E72E}', Rect::new(w - 84.0, yy, 20.0, 28.0), &g.fonts.icon14, th.t2);
                                    }
                                    g.text(&format!("{}%", signal), Rect::new(w - 62.0, yy, 46.0, 28.0), &g.fonts.tiny, th.t2, Align::Right);
                                }
                                if !dim && !is_busy {
                                    h.push((r, PopAct::Wifi(i)));
                                }
                            }));
                            y += 28.0;
                        }
                    }
                    y += 2.0;
                }
                ops.push(line(y));
                y += 6.0;
                ops.push(link("Wi-Fi 设置…", "ms-settings:network-wifi", y));
                y += 36.0;
            }
            BarAct::Bluetooth => {
                ops.push(title("蓝牙", y));
                ops.push(switch(radios.bluetooth == Some(true), 1, y));
                y += 36.0;
                if let Some((BarAct::Bluetooth, t, ok)) = &link_msg {
                    ops.push(note(t.clone(), y - 4.0, if *ok { GREEN } else { RED }));
                    y += 22.0;
                }
                if radios.bluetooth == Some(true) {
                    if devices.is_empty() {
                        ops.push(note("无已配对设备".into(), y, th.t2));
                        y += 28.0;
                    }
                    let busy_addr = bt_busy.as_ref().map(|b| (b.0, b.1));
                    for (i, d) in devices.iter().enumerate() {
                        let (name, connected, addr) = (d.name.clone(), d.connected, d.address);
                        let is_busy = busy_addr.map(|b| b.0) == Some(addr);
                        let connecting = busy_addr.map(|b| b.1).unwrap_or(true);
                        let dim = busy_addr.is_some() && !is_busy;
                        let yy = y;
                        ops.push(Box::new(move |g, h, hot| {
                            let r = Rect::new(8.0, yy, w - 16.0, 28.0);
                            let idx = h.len();
                            let hovered = hot == Some(idx) && !dim;
                            if hovered {
                                g.fill_rrect(r, 7.0, th.hover);
                            }
                            if connected && !is_busy {
                                g.fill_circle(22.0, yy + 14.0, 3.5, accent);
                            }
                            let nc = if dim { th.t2 } else { th.t1 };
                            g.text(&name, Rect::new(34.0, yy, w - 150.0, 28.0), &g.fonts.small, nc, Align::Left);
                            if is_busy {
                                let t = if connecting { "正在连接…" } else { "正在断开…" };
                                g.text(t, Rect::new(w - 150.0, yy, 100.0, 28.0), &g.fonts.tiny, th.t2, Align::Right);
                                spinner(g, w - 30.0, yy + 14.0, phase, accent);
                            } else {
                                let label = match (connected, hovered) {
                                    (true, true) => "断开",
                                    (true, false) => "已连接",
                                    (false, true) => "连接",
                                    (false, false) => "",
                                };
                                let c = if connected && !hovered { accent } else { th.t2 };
                                g.text(label, Rect::new(w - 106.0, yy, 90.0, 28.0), &g.fonts.tiny, c, Align::Right);
                            }
                            if !dim && !is_busy {
                                h.push((r, PopAct::Bt(i)));
                            }
                        }));
                        y += 28.0;
                    }
                    y += 2.0;
                } else {
                    let t = if radios.bluetooth.is_none() { "此电脑无法使用蓝牙" } else { "已关闭" };
                    ops.push(note(t.into(), y, th.t2));
                    y += 28.0;
                }
                ops.push(line(y));
                y += 6.0;
                ops.push(link("蓝牙设置…", "ms-settings:bluetooth", y));
                y += 36.0;
            }
            BarAct::Volume => {
                ops.push(title("声音", y));
                let mr = Rect::new(w - 16.0 - 28.0, y - 2.0, 28.0, 28.0);
                ops.push(Box::new(move |g, h, hot| {
                    let idx = h.len();
                    if hot == Some(idx) {
                        g.fill_rrect(mr, 7.0, th.hover);
                    }
                    let glyph = if muted { '\u{E74F}' } else { '\u{E767}' };
                    g.icon(glyph, mr, &g.fonts.icon14, th.t1);
                    h.push((mr, PopAct::Mute));
                }));
                y += 40.0;
                let sr = Rect::new(20.0, y, w - 40.0, 24.0);
                let frac = if muted { 0.0 } else { vol };
                ops.push(Box::new(move |g, h, hot| {
                    let track = Rect::new(sr.x, sr.cy() - 3.0, sr.w, 6.0);
                    g.fill_rrect(track, 3.0, th.hover);
                    let fw = (sr.w * frac.clamp(0.0, 1.0)).max(0.0);
                    if fw > 0.5 {
                        g.fill_rrect(Rect::new(sr.x, track.y, fw, 6.0), 3.0, accent);
                    }
                    let idx = h.len();
                    g.fill_circle(sr.x + fw, sr.cy(), if hot == Some(idx) { 8.0 } else { 7.0 }, Color::white(1.0));
                    h.push((Rect::new(sr.x - 8.0, sr.y, sr.w + 16.0, sr.h), PopAct::Vol(sr)));
                }));
                y += 36.0;
                ops.push(note(format!("{}%", (frac * 100.0).round() as i32), y - 4.0, th.t2));
                y += 22.0;
            }
            BarAct::Brightness => {
                ops.push(title("显示", y));
                y += 40.0;
                let sr = Rect::new(20.0, y, w - 40.0, 24.0);
                let frac = bri.map(|b| b as f32 / 100.0).unwrap_or(0.5);
                let ok = true;
                ops.push(Box::new(move |g, h, hot| {
                    let track = Rect::new(sr.x, sr.cy() - 3.0, sr.w, 6.0);
                    g.fill_rrect(track, 3.0, th.hover);
                    let fw = (sr.w * frac.clamp(0.0, 1.0)).max(0.0);
                    if ok {
                        if fw > 0.5 {
                            g.fill_rrect(Rect::new(sr.x, track.y, fw, 6.0), 3.0, accent);
                        }
                        let idx = h.len();
                        g.fill_circle(sr.x + fw, sr.cy(), if hot == Some(idx) { 8.0 } else { 7.0 }, Color::white(1.0));
                        h.push((Rect::new(sr.x - 8.0, sr.y, sr.w + 16.0, sr.h), PopAct::Bri(sr)));
                    }
                }));
                y += 36.0;
                let t = match bri {
                    Some(b) => format!("亮度 {}%", b),
                    None => "拖动以调节亮度".to_string(),
                };
                ops.push(note(t, y - 4.0, th.t2));
                y += 22.0;
            }
            BarAct::Battery => {
                ops.push(title("电池", y));
                y += 34.0;
                match binfo {
                    Some(b) => {
                        ops.push(Box::new({
                            let pct = b.percent;
                            move |g, _h, _| {
                                g.text(&format!("{}%", pct), Rect::new(16.0, y, 120.0, 44.0), &g.fonts.big, th.t1, Align::Left);
                            }
                        }));
                        let status = if b.charging {
                            "正在充电"
                        } else if b.plugged {
                            "已接通电源，未充电"
                        } else {
                            "使用电池"
                        };
                        let mut st = status.to_string();
                        if let (false, Some(s)) = (b.plugged, b.secs_left) {
                            let (h, m) = (s / 3600, (s % 3600) / 60);
                            st = if h > 0 {
                                format!("{} · 剩余 {} 小时 {} 分钟", status, h, m)
                            } else {
                                format!("{} · 剩余 {} 分钟", status, m)
                            };
                        }
                        if b.saver {
                            st.push_str(" · 节电模式已开启");
                        }
                        ops.push(note(st, y + 46.0, th.t2));
                        let frac = b.percent as f32 / 100.0;
                        let by = y + 74.0;
                        let col = if b.charging || b.plugged {
                            Color(0.45, 0.85, 0.5, 1.0)
                        } else if b.percent <= 20 {
                            Color(1.0, 0.45, 0.4, 1.0)
                        } else {
                            accent
                        };
                        ops.push(Box::new(move |g, _h, _| {
                            g.fill_rrect(Rect::new(16.0, by, w - 32.0, 6.0), 3.0, th.hover);
                            g.fill_rrect(Rect::new(16.0, by, (w - 32.0) * frac, 6.0), 3.0, col);
                        }));
                        y += 92.0;
                    }
                    None => {
                        ops.push(note("未检测到电池".into(), y, th.t2));
                        y += 30.0;
                    }
                }
                ops.push(line(y));
                y += 6.0;
                ops.push(link("电池设置…", "ms-settings:batterysaver", y));
                y += 36.0;
            }
            BarAct::Clock => {
                ops.push(Box::new({
                    let t = crate::cal::date_text(month, day, wday);
                    move |g, _h, _| {
                        g.text(&t, Rect::new(16.0, 14.0, w - 32.0, 24.0), &g.fonts.menu, th.t1, Align::Left);
                    }
                }));
                let tm = crate::cal::clock_text(hh, mm, clock24);
                ops.push(Box::new(move |g, _h, _| {
                    g.text(&tm, Rect::new(w - 116.0, 14.0, 100.0, 24.0), &g.fonts.small, th.t2, Align::Right);
                }));
                y += 40.0;
                // the month on show: today's, or moved by the arrows / mouse wheel
                let total = year * 12 + (month.max(1) as i32 - 1) + cal_off;
                let (dy, dm) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
                let first = crate::ui::first_of_month(dy, dm);
                let dim = crate::ui::days_in_month(dy, dm);
                let rows = (first + dim + 6) / 7;
                let cw = (w - 32.0) / 7.0;
                let top = y;
                ops.push(Box::new(move |g, h, hot| {
                    g.text(
                        &format!("{dy}年{dm}月"),
                        Rect::new(16.0, top, w - 32.0, 20.0),
                        &g.fonts.small,
                        th.t1,
                        Align::Left,
                    );
                    // previous / next month, and a way back to today
                    let btn = |r: Rect, glyph: Option<char>, label: &str, act: PopAct, g: &Gfx, h: &mut Vec<(Rect, PopAct)>| {
                        // always a visible chip; brighter under the pointer
                        g.fill_rrect(r, 8.0, if hot == Some(h.len()) { th.hover } else { th.hover.fade(0.55) });
                        match glyph {
                            Some(c) => g.icon(c, r, &g.fonts.icon14, th.t1),
                            None => g.text(label, r, &g.fonts.small, th.t1, Align::Center),
                        }
                        h.push((r, act));
                    };
                    btn(Rect::new(w - 16.0 - 32.0, top - 2.0, 32.0, 24.0), Some('\u{E76C}'), "", PopAct::CalMonth(1), g, h);
                    btn(Rect::new(w - 16.0 - 68.0, top - 2.0, 32.0, 24.0), Some('\u{E76B}'), "", PopAct::CalMonth(-1), g, h);
                    if cal_off != 0 {
                        btn(Rect::new(w - 16.0 - 132.0, top - 2.0, 58.0, 24.0), None, "今天", PopAct::CalToday, g, h);
                    }
                    for (i, d) in crate::cal::WEEKDAY_INITIALS.iter().enumerate() {
                        g.text(d, Rect::new(16.0 + i as f32 * cw, top + 22.0, cw, 18.0), &g.fonts.tiny, th.t2, Align::Center);
                    }
                    for d in 1..=dim {
                        let slot = first + d - 1;
                        let (c, r) = (slot % 7, slot / 7);
                        let cell = Rect::new(16.0 + c as f32 * cw, top + 42.0 + r as f32 * 28.0, cw, 28.0);
                        if cal_off == 0 && d == day {
                            g.fill_circle(cell.cx(), cell.cy(), 12.0, accent);
                            g.text(&d.to_string(), cell, &g.fonts.small, Color(0.0, 0.0, 0.0, 1.0), Align::Center);
                        } else {
                            g.text(&d.to_string(), cell, &g.fonts.small, th.t1, Align::Center);
                        }
                    }
                }));
                y += 46.0 + rows as f32 * 28.0 + 4.0;
                ops.push(line(y));
                y += 6.0;
                ops.push(link("日期和时间设置…", "ms-settings:dateandtime", y));
                y += 36.0;
            }
        }
        let h = (y + 4.0).min(POP_MAX_H);
        p.h = h;

        let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
        if g.begin(pw, ph).is_err() {
            return;
        }
        g.fill_rrect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), 12.0, surf);
        g.stroke_rrect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), 12.0, th.line, 1.0);
        let hot = p.hot;
        for op in &ops {
            op(g, &mut hits, hot);
        }
        let _ = g.end();
        p.hits = hits;

        let half = pw / 2;
        let x = (p.anchor_px - half).clamp(mon.left + 8, (mon.right - pw - 8).max(mon.left + 8));
        let yy = mon.top + ((BAR_H + GAP) * scale).round() as i32;
        let _ = g.present(p.hwnd, x, yy, pw, ph);
        let caret = g.caret_rect();
        self.ime.sync(p.hwnd, caret, scale);
    }

    // -------------------------------------------------------------- input --

    pub(crate) fn wifi_password_menu_point(&self, hwnd: HWND, mouse: Option<POINT>) -> Option<POINT> {
        let _entry = self.pw.as_ref()?;
        let pop = self.pop.as_ref().filter(|pop| pop.hwnd == hwnd)?;
        let (field, _) = pop.hits.iter().find(|(_, act)| matches!(act, PopAct::PwField))?;
        text_input::menu_position(hwnd, *field, self.scale, mouse)
    }

    pub fn pop_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if self.pop.as_ref().is_some_and(|p| p.panel_tip) {
            return if msg == WM_NCHITTEST {
                LRESULT(HTTRANSPARENT as isize)
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            };
        }
        let lox = (lp.0 & 0xffff) as i16 as i32;
        let hix = ((lp.0 >> 16) & 0xffff) as i16 as i32;
        let s = self.scale;
        let (x, y) = (lox as f32 / s, hix as f32 / s);
        match msg {
            WM_MOUSEWHEEL if self.pop_kind() == Some(BarAct::Volume) => {
                let mut cursor = POINT { x: lox, y: hix };
                let delta = ((wp.0 >> 16) as i16) as i32;
                if delta != 0 && unsafe { ScreenToClient(hwnd, &mut cursor) }.as_bool()
                    && self.pop.as_ref().is_some_and(|p| {
                        p.drag.is_none() && p.hits.iter().any(|(r, act)| {
                            matches!(act, PopAct::Vol(_)) && r.contains(cursor.x as f32 / s, cursor.y as f32 / s)
                        })
                    })
                {
                    self.read_volume();
                    let next = wheel_volume(self.volume, delta);
                    if self.has_volume && next != self.volume {
                        self.set_system_volume(next);
                        self.render_pop();
                        self.render_bar();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                self.kill_timer(T_POPLEAVE);
                let mut redraw = false;
                let mut vol_drag = None;
                if let Some(p) = self.pop.as_mut() {
                    if !p.tracking {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe {
                            if TrackMouseEvent(&mut t).is_ok() {
                                p.tracking = true;
                            }
                        }
                    }
                    if let Some(r) = p.drag {
                        vol_drag = Some(r);
                    } else {
                        let hot = p.hits.iter().position(|(r, _)| r.contains(x, y));
                        if hot != p.hot {
                            p.hot = hot;
                            redraw = true;
                        }
                    }
                }
                if let Some(r) = vol_drag {
                    if self.pop_kind() == Some(BarAct::Brightness) {
                        let v = ((x - r.x) / r.w).clamp(0.0, 1.0);
                        let pct = (v * 100.0).round() as u32;
                        self.brightness = Some(pct);
                        sys::brightness_set(pct); // coalesced, so cheap to call per move
                    } else {
                        self.set_vol_from(r, x);
                    }
                    redraw = true;
                }
                if redraw {
                    self.render_pop();
                }
                LRESULT(0)
            }
            m if m == WM_MOUSELEAVE => {
                if let Some(p) = self.pop.as_mut() {
                    p.tracking = false;
                    p.hot = None;
                }
                let dragging = self.pop.as_ref().map(|p| p.drag.is_some()).unwrap_or(false);
                if !dragging && !text_input::menu_open() {
                    self.set_timer(T_POPLEAVE, 500);
                    self.render_pop();
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if self.launcher_open() {
                    self.close_launcher();
                }
                let act = self
                    .pop
                    .as_ref()
                    .and_then(|p| p.hits.iter().find(|(r, _)| r.contains(x, y)).map(|h| h.1));
                if let Some(PopAct::PwField) = act {
                    let field = self.pop.as_ref().and_then(|p| {
                        p.hits.iter().find(|(_, a)| matches!(a, PopAct::PwField)).map(|(r, _)| *r)
                    });
                    let new_cursor = field.and_then(|field| {
                        let pw = self.pw.as_ref()?;
                        let input = Rect::new(field.x + 10.0, field.y, field.w - 20.0, field.h);
                        let password = String::from_utf16_lossy(&pw.buf);
                        let shown = if pw.show {
                            password.clone()
                        } else {
                            "\u{2022}".repeat(password.chars().count())
                        };
                        let cur = if pw.show {
                            pw.cursor()
                        } else {
                            String::from_utf16_lossy(&pw.buf[..pw.cursor()]).chars().count()
                        };
                        let hit = self.gfx.text_index_at(&shown, input, &self.gfx.fonts.small, x, cur);
                        Some(if pw.show {
                            hit
                        } else {
                            password.chars().take(hit).map(char::len_utf16).sum::<usize>().min(pw.buf.len())
                        })
                    });
                    if let (Some(pw), Some(at)) = (self.pw.as_mut(), new_cursor) {
                        pw.cursor = Some(at);
                        self.render_pop();
                    }
                    return LRESULT(0);
                }
                if let Some(PopAct::Vol(r)) | Some(PopAct::Bri(r)) = act {
                    if let Some(p) = self.pop.as_mut() {
                        p.drag = Some(r);
                    }
                    unsafe {
                        SetCapture(hwnd);
                    }
                    if matches!(act, Some(PopAct::Bri(_))) {
                        let v = ((x - r.x) / r.w).clamp(0.0, 1.0);
                        self.brightness = Some((v * 100.0).round() as u32);
                    } else {
                        self.set_vol_from(r, x);
                    }
                    self.render_pop();
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let dragging = self.pop.as_ref().map(|p| p.drag.is_some()).unwrap_or(false);
                if dragging {
                    if let Some(p) = self.pop.as_mut() {
                        p.drag = None;
                    }
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    if self.pop_kind() == Some(BarAct::Brightness) {
                        if let Some(b) = self.brightness {
                            sys::brightness_set(b); // slow call, so only on release
                        }
                    }
                    self.render_bar();
                    return LRESULT(0);
                }
                let act = self
                    .pop
                    .as_ref()
                    .and_then(|p| p.hits.iter().find(|(r, _)| r.contains(x, y)).map(|h| h.1));
                match act {
                    Some(PopAct::Toggle(i)) => {
                        self.do_act(Act::Quick(i), 0.0);
                        self.render_pop();
                    }
                    Some(PopAct::Mute) => {
                        self.muted = !self.muted;
                        sys::set_mute(self.muted);
                        self.render_pop();
                        self.render_bar();
                    }
                    Some(PopAct::Wifi(i)) => {
                        let net = sys::WIFI.lock().unwrap().nets.get(i).cloned();
                        let cur = sys::WIFI.lock().unwrap().connected.clone();
                        if let Some(n) = net {
                            let hw = self.hwnd.0 as isize;
                            if cur.as_deref() == Some(n.ssid.as_str()) {
                                sys::wifi_connect_async(hw, None);
                            } else if n.saved {
                                sys::wifi_connect_async(hw, Some(n.ssid));
                            } else if !n.secure {
                                sys::wifi_join_new_async(hw, n.ssid, n.auth, None);
                            } else if sys::wifi_auth_supported(&n.auth) {
                                self.start_pw(n.ssid, n.auth);
                                return LRESULT(0);
                            } else {
                                // enterprise etc.: let Windows handle it
                                sys::open("ms-settings:network-wifi", "");
                                self.close_pop();
                                return LRESULT(0);
                            }
                            self.sync_link_timer();
                            self.render_bar();
                            self.render_pop();
                        }
                    }
                    Some(PopAct::Bt(i)) => {
                        let dev = self.radio.devices.lock().unwrap().get(i).cloned();
                        if let Some(d) = dev {
                            if d.address != 0 && self.bt_busy.is_none() {
                                let _ = self
                                    .radio
                                    .tx
                                    .send(crate::radio::Req::BtConnect(d.address, !d.connected));
                                self.bt_busy = Some((d.address, !d.connected, d.name.clone()));
                                self.sync_link_timer();
                                self.render_bar();
                                self.render_pop();
                            }
                        }
                    }
                    Some(PopAct::PwShow) => {
                        if let Some(pw) = self.pw.as_mut() {
                            pw.show = !pw.show;
                        }
                        self.render_pop();
                    }
                    Some(PopAct::PwJoin) => self.pw_join(),
                    Some(PopAct::PwCancel) => {
                        self.end_pw(true);
                        self.render_pop();
                    }
                    Some(PopAct::Link(url)) => {
                        sys::open(url, "");
                        self.close_pop();
                    }
                    Some(PopAct::CalMonth(d)) => {
                        self.cal_off = (self.cal_off + d).clamp(-1200, 1200);
                        self.render_pop();
                    }
                    Some(PopAct::CalToday) => {
                        self.cal_off = 0;
                        self.render_pop();
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => {
                let r = if self.pw.is_some() { MA_ACTIVATE } else { MA_NOACTIVATE };
                LRESULT(r as isize)
            }
            WM_KEYDOWN if self.pw.is_some() => {
                self.pw_key(wp.0 as u16);
                LRESULT(0)
            }
            WM_CHAR => {
                if self.pw.is_some() {
                    let c = wp.0 as u16;
                    if c == text_input::PASTE_CHAR {
                        self.paste_editor(hwnd);
                        return LRESULT(0);
                    }
                    match c {
                        0x0D => self.pw_join(),
                        0x1B => {
                            self.end_pw(true);
                        }
                        0x08 => {
                            if let Some(pw) = self.pw.as_mut() {
                                let cur = pw.cursor();
                                pw.cursor = Some(text_input::delete_before(&mut pw.buf, cur));
                            }
                        }
                        0x7F => {
                            if let Some(pw) = self.pw.as_mut() {
                                let cur = pw.cursor();
                                pw.cursor = Some(text_input::delete_word_before(&mut pw.buf, cur));
                            }
                        }
                        c if (0xD800..=0xDBFF).contains(&c) && self.pw.as_ref().is_some_and(|pw| pw.buf.len() + 2 > 63) => {}
                        c if c >= 0x20 => {
                            if let Some(pw) = self.pw.as_mut() {
                                if pw.buf.len() < 63 {
                                    let cur = pw.cursor();
                                    pw.buf.insert(cur, c);
                                    pw.cursor = Some(cur + 1);
                                }
                            }
                        }
                        _ => {}
                    }
                    self.render_pop();
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                if self.pw.is_some() && !text_input::menu_open() {
                    self.end_pw(false);
                    self.render_pop();
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    fn pw_key(&mut self, vk: u16) -> bool {
        let is_move = vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_HOME.0 || vk == VK_END.0;
        if !is_move && vk != VK_DELETE.0 {
            return false;
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let changed = {
            let Some(pw) = self.pw.as_mut() else { return false };
            let cur = pw.cursor();
            if vk == VK_DELETE.0 {
                let at = text_input::delete_after(&mut pw.buf, cur);
                pw.cursor = Some(at);
                true
            } else {
                let next = if vk == VK_LEFT.0 {
                    if ctrl { text_input::prev_word(&pw.buf, cur) } else { text_input::prev_char(&pw.buf, cur) }
                } else if vk == VK_RIGHT.0 {
                    if ctrl { text_input::next_word(&pw.buf, cur) } else { text_input::next_char(&pw.buf, cur) }
                } else if vk == VK_HOME.0 {
                    0
                } else {
                    pw.buf.len()
                };
                if next != cur {
                    pw.cursor = Some(next);
                    true
                } else {
                    false
                }
            }
        };
        if changed {
            self.render_pop();
        }
        true
    }

    fn set_vol_from(&mut self, r: Rect, x: f32) {
        self.set_system_volume(((x - r.x) / r.w).clamp(0.0, 1.0));
    }

    fn set_system_volume(&mut self, v: f32) {
        self.volume = v;
        if self.muted {
            self.muted = false;
            sys::set_mute(false);
        }
        sys::set_volume(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::w;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    #[test]
    #[ignore = "requires an isolated APPDATA and briefly changes the default output volume"]
    fn popup_volume_wheel_uses_screen_coordinates() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA").as_ref(), Some(&profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let (start, muted) = sys::get_volume().unwrap();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW, w!("Static"), w!(""), WS_POPUP,
                123, 67, 300, 140, None, None, None, None,
            ).unwrap()
        };
        struct Restore(HWND, f32, bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                sys::set_volume(self.1);
                sys::set_mute(self.2);
                unsafe { let _ = DestroyWindow(self.0); }
            }
        }
        let _restore = Restore(hwnd, start, muted);
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        let mut pop = Pop::new(hwnd, app.scale).unwrap();
        pop.kind = Some(BarAct::Volume);
        let slider = Rect::new(20.0, 60.0, 260.0, 24.0);
        pop.hits.push((slider, PopAct::Vol(slider)));
        app.pop = Some(pop);
        let delta = if start >= 0.5 { -(WHEEL_DELTA as i32) } else { WHEEL_DELTA as i32 };
        let send_wheel = |app: &mut App, y| {
            let mut pt = POINT { x: slider.cx() as i32, y };
            assert!(unsafe { ClientToScreen(hwnd, &mut pt) }.as_bool());
            let coords = (pt.x as u16 as u32) | ((pt.y as u16 as u32) << 16);
            app.pop_msg(hwnd, WM_MOUSEWHEEL, WPARAM((delta as u16 as usize) << 16), LPARAM(coords as isize));
        };
        send_wheel(&mut app, 10);
        assert_eq!(sys::get_volume(), Some((start, muted)));
        send_wheel(&mut app, slider.cy() as i32);
        assert!((sys::get_volume().unwrap().0 - wheel_volume(start, delta)).abs() < 0.015);
    }
}
