//! Quick controls. Only cheap window identity reads run on the UI thread;
//! audio COM calls and Shell actions share one serialized background worker.
use super::*;
use windows::Win32::Media::Audio::{Endpoints::IAudioEndpointVolume, *};
use windows::Win32::System::Com::{StructuredStorage::PropVariantToStringAlloc, *};
use windows::Win32::UI::Shell::{IShellDispatch, Shell};

pub(super) const WM_READY: u32 = WM_APP + 54;
pub(crate) const OUTPUT_ROWS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Group {
    Audio,
    Window,
    Settings,
}
pub(crate) struct Definition {
    pub card: ControlCard,
    pub group: Group,
    pub title: &'static str,
    pub glyph: char,
}
use ControlCard as Card;
pub(crate) const CATALOG: [Definition; 12] = [
    Definition {
        card: Card::AudioOutput,
        group: Group::Audio,
        title: "音频输出",
        glyph: '\u{E7F6}',
    },
    Definition {
        card: Card::Microphone,
        group: Group::Audio,
        title: "麦克风",
        glyph: '\u{E720}',
    },
    Definition {
        card: Card::Screenshot,
        group: Group::Window,
        title: "截图",
        glyph: '\u{E722}',
    },
    Definition {
        card: Card::ShowDesktop,
        group: Group::Window,
        title: "显示桌面",
        glyph: '\u{E7F4}',
    },
    Definition {
        card: Card::Topmost,
        group: Group::Window,
        title: "窗口置顶",
        glyph: '\u{E718}',
    },
    Definition {
        card: Card::Desktop,
        group: Group::Window,
        title: "整理桌面图标",
        glyph: '\u{E80A}',
    },
    Definition {
        card: Card::Recycle,
        group: Group::Window,
        title: "清空回收站",
        glyph: '\u{E74D}',
    },
    Definition {
        card: Card::Display,
        group: Group::Settings,
        title: "显示设置",
        glyph: '\u{E7F4}',
    },
    Definition {
        card: Card::Network,
        group: Group::Settings,
        title: "网络设置",
        glyph: '\u{E774}',
    },
    Definition {
        card: Card::Power,
        group: Group::Settings,
        title: "电源设置",
        glyph: '\u{E83F}',
    },
    Definition {
        card: Card::Installed,
        group: Group::Settings,
        title: "安装的应用",
        glyph: '\u{E71D}',
    },
    Definition {
        card: Card::Settings,
        group: Group::Settings,
        title: "全部设置",
        glyph: '\u{E713}',
    },
];
impl ControlCard {
    pub(crate) fn definition(self) -> Option<&'static Definition> {
        CATALOG.iter().find(|d| d.card == self)
    }
    pub(crate) fn group(self) -> Option<Group> {
        self.definition().map(|d| d.group)
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum DeviceKind {
    #[default]
    Output,
    Input,
}
impl DeviceKind {
    fn flow(self) -> EDataFlow {
        if self == Self::Input {
            eCapture
        } else {
            eRender
        }
    }
    fn role(self) -> ERole {
        if self == Self::Input {
            eConsole
        } else {
            eMultimedia
        }
    }
    pub(crate) fn rows(self) -> usize {
        if self == Self::Input {
            4
        } else {
            OUTPUT_ROWS
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) enum MicState {
    #[default]
    Unavailable,
    Live,
    Muted,
    Mixed,
}
impl MicState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "无可用麦克风",
            Self::Live => "未静音",
            Self::Muted => "已静音",
            Self::Mixed => "部分已静音",
        }
    }
    fn from_mutes(values: &[bool]) -> Self {
        if values.is_empty() {
            Self::Unavailable
        } else if values.iter().all(|m| *m) {
            Self::Muted
        } else if values.iter().any(|m| *m) {
            Self::Mixed
        } else {
            Self::Live
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Device {
    pub id: String,
    pub name: String,
    pub selected: bool,
}
#[derive(Default)]
struct AudioState {
    mic: MicState,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Window {
    handle: isize,
    process: u32,
    thread: u32,
    pub title: String,
}
impl Window {
    fn capture(hwnd: HWND, allow_own: bool) -> Option<Self> {
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool()
                || !IsWindowVisible(hwnd).as_bool()
                || GetAncestor(hwnd, GA_ROOT) != hwnd
            {
                return None;
            }
            let mut process = 0;
            let thread = GetWindowThreadProcessId(hwnd, Some(&mut process));
            if process == 0 || (!allow_own && process == std::process::id()) {
                return None;
            }
            let mut class = [0u16; 128];
            let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
            if matches!(
                String::from_utf16_lossy(&class[..n]).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return None;
            }
            if GetWindowLongPtrW(hwnd, GWL_STYLE) as u32 & WS_CHILD.0 != 0 {
                return None;
            }
            let mut title = [0u16; 256];
            let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
            Some(Self {
                handle: hwnd.0 as isize,
                process,
                thread,
                title: if n == 0 {
                    "当前窗口".into()
                } else {
                    String::from_utf16_lossy(&title[..n])
                },
            })
        }
    }
    fn current(&self) -> bool {
        let hwnd = HWND(self.handle as *mut _);
        unsafe {
            let mut process = 0;
            IsWindow(Some(hwnd)).as_bool()
                && IsWindowVisible(hwnd).as_bool()
                && GetWindowThreadProcessId(hwnd, Some(&mut process)) == self.thread
                && process == self.process
        }
    }
    pub(crate) fn topmost(&self) -> Option<bool> {
        self.current().then(|| unsafe {
            GetWindowLongPtrW(HWND(self.handle as *mut _), GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0
                != 0
        })
    }
    fn set_topmost(&self, on: bool) -> std::result::Result<(), String> {
        if !self.current() {
            return Err("目标窗口已关闭，请重新选择窗口".into());
        }
        unsafe {
            SetWindowPos(
                HWND(self.handle as *mut _),
                Some(if on { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            )
            .map_err(|_| "无法改变置顶状态，目标窗口可能需要更高权限".to_string())?;
        }
        let until = Instant::now() + std::time::Duration::from_millis(800);
        loop {
            if self.topmost() == Some(on) {
                return Ok(());
            }
            if !self.current() || Instant::now() >= until {
                return Err("目标窗口未响应置顶操作".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

enum Request {
    Read,
    Microphone,
    Select(DeviceKind, String),
    Topmost(Window, bool),
    Desktop,
}
struct Reply {
    audio: Option<AudioState>,
    feedback: Option<String>,
}
#[derive(Default)]
pub(crate) struct State {
    pub sort: Option<SortPreview>,
    worker: Option<crate::background::Latest<Request, Reply>>,
    pub window: Option<Window>,
    pub mic: MicState,
    pub loaded: bool,
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub kind: DeviceKind,
    pub output_open: bool,
    pub output_scroll: usize,
    pub feedback: String,
    pub last_read: Option<Instant>,
    operation: bool,
}
pub(crate) struct SortPreview {
    pub order: Vec<ControlCard>,
    pub slots: Vec<(ControlCard, Rect)>,
    pub target: Option<ControlCard>,
}
fn reordered(
    order: &[ControlCard],
    card: ControlCard,
    target: ControlCard,
) -> Option<Vec<ControlCard>> {
    let group = card
        .group()
        .filter(|group| Some(*group) == target.group())?;
    let slots: Vec<_> = order
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (c.group() == Some(group)).then_some(i))
        .collect();
    let mut cards: Vec<_> = slots.iter().map(|i| order[*i]).collect();
    let (from, to) = cards
        .iter()
        .position(|c| *c == card)
        .zip(cards.iter().position(|c| *c == target))?;
    move_entry(&mut cards, from, to);
    let mut result = order.to_vec();
    for (slot, card) in slots.into_iter().zip(cards) {
        result[slot] = card;
    }
    Some(result)
}
impl State {
    pub(crate) fn busy(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.pending())
    }
    pub(crate) fn changing(&self) -> bool {
        self.busy() && self.operation
    }
    pub(crate) fn output_name(&self) -> &str {
        self.outputs.iter().find(|o| o.selected).map_or(
            if self.loaded {
                "无默认播放设备"
            } else {
                "正在读取设备"
            },
            |o| o.name.as_str(),
        )
    }
    pub(crate) fn input_name(&self) -> &str {
        self.inputs.iter().find(|d| d.selected).map_or(
            if self.loaded {
                "无默认输入设备"
            } else {
                "正在读取设备"
            },
            |d| d.name.as_str(),
        )
    }
    pub(crate) fn devices(&self) -> &[Device] {
        if self.kind == DeviceKind::Input {
            &self.inputs
        } else {
            &self.outputs
        }
    }
    fn submit(&mut self, hwnd: HWND, request: Request) {
        let reading = matches!(request, Request::Read);
        // A click can supersede an in-flight read; committed actions can never
        // be canceled or replaced by refreshes or repeated clicks.
        if self.busy() && (self.operation || reading) {
            return;
        }
        if self.worker.is_none() {
            self.worker = crate::background::Latest::new(hwnd, WM_READY, execute);
        }
        if let Some(worker) = self.worker.as_mut() {
            if !reading {
                self.feedback.clear();
            }
            self.operation = !reading;
            worker.submit(request);
        } else {
            self.feedback = "无法启动控制任务，请重试".into();
        }
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER) }
}
fn device_id(device: &IMMDevice) -> windows::core::Result<String> {
    unsafe {
        let value = device.GetId()?;
        let text = value.to_string();
        CoTaskMemFree(Some(value.0.cast()));
        Ok(text?)
    }
}
fn device_name(device: &IMMDevice) -> Option<String> {
    const NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
    unsafe {
        let props = device.OpenPropertyStore(STGM_READ).ok()?;
        let value = props.GetValue(&NAME).ok()?;
        let raw = PropVariantToStringAlloc(&value).ok()?;
        let name = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast()));
        name.filter(|n| !n.trim().is_empty())
    }
}
fn microphones(en: &IMMDeviceEnumerator) -> Vec<IAudioEndpointVolume> {
    let mut ids = Vec::new();
    [eConsole, eCommunications]
        .into_iter()
        .filter_map(|role| unsafe {
            let dev = en.GetDefaultAudioEndpoint(eCapture, role).ok()?;
            let id = device_id(&dev).ok()?;
            if ids.contains(&id) {
                return None;
            }
            ids.push(id);
            // An activation/read failure must not be mistaken for an unmuted mic.
            Some(dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None))
        })
        .collect::<windows::core::Result<Vec<_>>>()
        .unwrap_or_default()
}
fn mic_state(endpoints: &[IAudioEndpointVolume]) -> windows::core::Result<MicState> {
    let values = endpoints
        .iter()
        .map(|e| unsafe { e.GetMute().map(|m| m.as_bool()) })
        .collect::<windows::core::Result<Vec<_>>>()?;
    Ok(MicState::from_mutes(&values))
}
fn read_devices(en: &IMMDeviceEnumerator, kind: DeviceKind) -> windows::core::Result<Vec<Device>> {
    unsafe {
        let selected = en
            .GetDefaultAudioEndpoint(kind.flow(), kind.role())
            .ok()
            .and_then(|d| device_id(&d).ok());
        let list = en.EnumAudioEndpoints(kind.flow(), DEVICE_STATE_ACTIVE)?;
        let mut devices = Vec::new();
        for index in 0..list.GetCount()? {
            // A device can vanish between enumeration and property reads.
            let Ok(device) = list.Item(index) else {
                continue;
            };
            let Ok(id) = device_id(&device) else {
                continue;
            };
            devices.push(Device {
                selected: selected.as_ref() == Some(&id),
                id,
                name: device_name(&device).unwrap_or_else(|| "音频设备".into()),
            });
        }
        devices.sort_by(|a, b| {
            b.selected
                .cmp(&a.selected)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(devices)
    }
}
fn read_audio() -> AudioState {
    let Ok(en) = enumerator() else {
        return AudioState {
            error: Some("无法读取音频设备，请在声音设置中检查".into()),
            ..Default::default()
        };
    };
    let mic = mic_state(&microphones(&en)).unwrap_or_default();
    let outputs = read_devices(&en, DeviceKind::Output);
    let inputs = read_devices(&en, DeviceKind::Input);
    let error = (outputs.is_err() || inputs.is_err())
        .then(|| "读取音频设备失败，请刷新或打开设备设置".into());
    AudioState {
        mic,
        outputs: outputs.unwrap_or_default(),
        inputs: inputs.unwrap_or_default(),
        error,
    }
}
fn toggle_microphone() -> std::result::Result<(), String> {
    let en = enumerator().map_err(|_| "无法读取麦克风".to_string())?;
    let endpoints = microphones(&en);
    let state = mic_state(&endpoints).map_err(|_| "无法读取麦克风静音状态".to_string())?;
    if state == MicState::Unavailable {
        return Err("没有可用的默认麦克风".into());
    }
    let on = state != MicState::Muted;
    let mut failed = false;
    for endpoint in &endpoints {
        failed |= unsafe { endpoint.SetMute(on, std::ptr::null()).is_err() };
    }
    if failed
        || mic_state(&endpoints).ok() != Some(if on { MicState::Muted } else { MicState::Live })
    {
        return Err("未能切换全部麦克风，请检查声音设置".into());
    }
    Ok(())
}

// Windows exposes default-device enumeration publicly, but desktop output
// switching uses this compatibility COM interface. No communication role is set.
#[allow(non_snake_case)]
mod policy {
    use super::*;
    pub(super) const PLAYBACK_ROLES: [ERole; 2] = [eConsole, eMultimedia];
    pub(super) fn apply_roles(
        id: &str,
        before: &[Option<String>],
        mut set: impl FnMut(&str, ERole) -> bool,
    ) -> bool {
        for (i, role) in PLAYBACK_ROLES.iter().enumerate() {
            if !set(id, *role) {
                for (j, old) in before.iter().enumerate().take(i) {
                    if let Some(old) = old {
                        set(old, PLAYBACK_ROLES[j]);
                    }
                }
                return false;
            }
        }
        true
    }
    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self) -> HRESULT;
        fn GetDeviceFormat(&self) -> HRESULT;
        fn ResetDeviceFormat(&self) -> HRESULT;
        fn SetDeviceFormat(&self) -> HRESULT;
        fn GetProcessingPeriod(&self) -> HRESULT;
        fn SetProcessingPeriod(&self) -> HRESULT;
        fn GetShareMode(&self) -> HRESULT;
        fn SetShareMode(&self) -> HRESULT;
        fn GetPropertyValue(&self) -> HRESULT;
        fn SetPropertyValue(&self) -> HRESULT;
        fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
    }
    fn config() -> windows::core::Result<IPolicyConfig> {
        unsafe {
            CoCreateInstance(
                &GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9),
                None,
                CLSCTX_ALL,
            )
        }
    }
    #[cfg(test)]
    pub(super) fn available() -> bool {
        config().is_ok()
    }
    pub(super) fn select(kind: DeviceKind, id: &str) -> std::result::Result<(), String> {
        let failure = || "无法切换设备，请刷新或在系统设置中切换".to_string();
        let en = enumerator().map_err(|_| failure())?;
        let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
        unsafe {
            let target = en.GetDevice(PCWSTR(wide.as_ptr())).map_err(|_| failure())?;
            if target.GetState().map_err(|_| failure())? != DEVICE_STATE_ACTIVE {
                return Err("该设备已断开，请刷新".into());
            }
            let endpoint: IMMEndpoint = target.cast().map_err(|_| failure())?;
            if endpoint.GetDataFlow().map_err(|_| failure())? != kind.flow() {
                return Err("设备类型已变化，请刷新".into());
            }
            let config = config().map_err(|_| failure())?;
            let roles = PLAYBACK_ROLES;
            let before: Vec<_> = roles
                .iter()
                .map(|r| {
                    en.GetDefaultAudioEndpoint(kind.flow(), *r)
                        .ok()
                        .and_then(|d| device_id(&d).ok())
                })
                .collect();
            if !apply_roles(id, &before, |id, role| {
                let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
                config.SetDefaultEndpoint(PCWSTR(id.as_ptr()), role).is_ok()
            }) {
                return Err(failure());
            }
            if roles.iter().any(|role| {
                en.GetDefaultAudioEndpoint(kind.flow(), *role)
                    .ok()
                    .and_then(|d| device_id(&d).ok())
                    .as_deref()
                    != Some(id)
            }) {
                return Err("系统尚未确认设备切换，请刷新查看".into());
            }
        }
        Ok(())
    }
}

fn desktop_shell() -> windows::core::Result<IShellDispatch> {
    unsafe { CoCreateInstance(&Shell, None, CLSCTX_ALL) }
}

fn execute(request: Request) -> Reply {
    let (audio, result) = match request {
        Request::Read => {
            return Reply {
                audio: Some(read_audio()),
                feedback: None,
            }
        }
        Request::Microphone => (
            true,
            toggle_microphone().map(|_| "麦克风状态已更新".to_string()),
        ),
        Request::Select(kind, id) => (
            true,
            policy::select(kind, &id).map(|_| {
                if kind == DeviceKind::Input {
                    "默认麦克风已切换"
                } else {
                    "播放输出已切换"
                }
                .to_string()
            }),
        ),
        Request::Topmost(window, on) => (
            false,
            window.set_topmost(on).map(|_| {
                if on {
                    "窗口已置顶".into()
                } else {
                    "已取消窗口置顶".into()
                }
            }),
        ),
        Request::Desktop => (false, unsafe {
            desktop_shell()
                .and_then(|shell| shell.MinimizeAll())
                .map(|_| "已显示桌面".into())
                .map_err(|_| "无法显示桌面，请检查资源管理器是否正常运行".into())
        }),
    };
    Reply {
        audio: audio.then(read_audio),
        feedback: Some(result.unwrap_or_else(|e| e)),
    }
}

impl App {
    pub(super) fn begin_control_sort(&mut self, card: ControlCard, x: f32) {
        let slots = self
            .cfg
            .control_order
            .iter()
            .copied()
            .filter_map(|c| {
                let body = self.rect_of(Act::ControlCard(c))?;
                let grip = self.rect_of(Act::ControlGrip(c))?;
                Some((
                    c,
                    Rect::new(body.x, body.y, grip.x + grip.w - body.x, body.h),
                ))
            })
            .collect();
        self.controls.sort = Some(SortPreview {
            order: self.cfg.control_order.clone(),
            slots,
            target: Some(card),
        });
        self.start_drag(Drag::ControlSort(card), x);
    }
    pub(super) fn preview_control_sort(&mut self, card: ControlCard, x: f32, y: f32) {
        let target = self
            .control_card_at(x, y)
            .filter(|c| c.group() == card.group());
        let order = target
            .and_then(|c| reordered(&self.cfg.control_order, card, c))
            .unwrap_or_else(|| self.cfg.control_order.clone());
        if let Some(sort) = self.controls.sort.as_mut() {
            sort.target = target;
            sort.order = order;
        }
    }
    #[cfg(test)]
    pub(crate) fn reorder_control_group(&mut self, card: ControlCard, target: ControlCard) -> bool {
        let Some(group) = card.group().filter(|group| Some(*group) == target.group()) else {
            return false;
        };
        let slots: Vec<_> = self
            .cfg
            .control_order
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.group() == Some(group)).then_some(i))
            .collect();
        let mut cards: Vec<_> = slots.iter().map(|i| self.cfg.control_order[*i]).collect();
        let Some((from, to)) = cards
            .iter()
            .position(|c| *c == card)
            .zip(cards.iter().position(|c| *c == target))
            .filter(|(a, b)| a != b)
        else {
            return false;
        };
        move_entry(&mut cards, from, to);
        for (slot, card) in slots.into_iter().zip(cards) {
            self.cfg.control_order[slot] = card;
        }
        true
    }
    pub(crate) fn control_shortcut(&self, act: Act) -> Option<String> {
        use crate::shortcuts::Command;
        let command = match act {
            Act::Capture(false) => Command::Region,
            Act::Capture(true) => Command::Screen,
            Act::ExtractText if self.cfg.ocr_ready => Command::Ocr,
            Act::Tab(page) => Command::Tab(page),
            Act::Options => Command::Options,
            Act::Notes => Command::Notes,
            Act::ControlCard(Card::Topmost) if !self.control_options => Command::Topmost,
            Act::ControlCard(Card::Desktop) if !self.control_options => Command::ArrangeDesktop,
            _ => return None,
        };
        let binding = self.cfg.shortcuts.get(command);
        binding.key.as_ref().filter(|_| !binding.inactive()).map(|key| key.label())
    }

    pub(super) fn control_tip(&self, act: Act) -> Option<String> {
        match act {
            Act::ControlCard(Card::Topmost) => self.controls.window.as_ref().map(|w| {
                format!(
                    "{} · {}",
                    w.title,
                    if w.topmost() == Some(true) {
                        "已置顶，再次点击取消"
                    } else {
                        "点击置顶"
                    }
                )
            }),
            Act::ControlCard(Card::Microphone) => Some(format!(
                "{} · {} · 点击选择输入设备",
                self.controls.input_name(),
                self.controls.mic.label()
            )),
            Act::ControlCard(Card::AudioOutput) => Some(format!(
                "{} · 点击选择播放设备",
                self.controls.output_name()
            )),
            Act::OutputPick(i) => self.controls.devices().get(i).map(|d| d.name.clone()),
            _ => None,
        }
    }
    pub(super) fn remember_control_window(&mut self, foreground: HWND) {
        let mut process = 0;
        unsafe {
            GetWindowThreadProcessId(foreground, Some(&mut process));
        }
        // All Nock-owned windows (settings, previews, popup, launcher) preserve
        // the last external target; focusing the desktop clears it.
        if process == std::process::id() || foreground.is_invalid() {
            return;
        }
        self.controls.window = Window::capture(foreground, false);
    }
    pub(super) fn refresh_control_audio(&mut self) {
        self.controls.submit(self.hwnd, Request::Read);
    }
    pub(super) fn toggle_control_microphone(&mut self) {
        self.controls.submit(self.hwnd, Request::Microphone);
    }
    pub(crate) fn shortcut_topmost(&mut self) {
        // A global key can arrive before the foreground-change notification.
        self.remember_control_window(unsafe { GetForegroundWindow() });
        self.toggle_control_topmost();
    }
    pub(super) fn toggle_control_topmost(&mut self) {
        if let Some((window, on)) = self
            .controls
            .window
            .as_ref()
            .and_then(|w| w.topmost().map(|on| (w.clone(), !on)))
        {
            self.controls
                .submit(self.hwnd, Request::Topmost(window, on));
        } else {
            self.controls.feedback = "请先选择需要置顶的工作窗口".into();
        }
    }
    pub(super) fn show_control_desktop(&mut self) {
        self.controls.submit(self.hwnd, Request::Desktop);
    }
    pub(super) fn open_control_outputs(&mut self) {
        self.open_control_devices(DeviceKind::Output);
    }
    pub(super) fn open_control_devices(&mut self, kind: DeviceKind) {
        if !self.controls.changing() {
            self.controls.feedback.clear();
        }
        self.controls.kind = kind;
        self.controls.output_open = true;
        self.controls.output_scroll = 0;
        self.hot = None;
        self.focus_panel();
        self.refresh_control_audio();
        self.sync_timers();
    }
    pub(super) fn pick_control_output(&mut self, index: usize) {
        if !self.controls.output_open {
            return;
        }
        if let Some(output) = self.controls.devices().get(index).filter(|o| !o.selected) {
            let id = output.id.clone();
            if !self.controls.changing() {
                self.controls.output_scroll = 0;
                self.controls
                    .submit(self.hwnd, Request::Select(self.controls.kind, id));
            }
        }
    }
    pub(super) fn scroll_outputs(&mut self, row: usize) {
        self.controls.output_scroll = row.min(
            self.controls
                .devices()
                .len()
                .saturating_sub(self.controls.kind.rows()),
        );
        self.hot = None;
    }
    pub(crate) fn on_controls_ready(&mut self) {
        let Some(reply) = self
            .controls
            .worker
            .as_mut()
            .and_then(|worker| worker.poll())
        else {
            return;
        };
        if let Some(audio) = reply.audio {
            self.controls.mic = audio.mic;
            self.controls.outputs = audio.outputs;
            self.controls.inputs = audio.inputs;
            self.controls.loaded = true;
            self.controls.last_read = Some(Instant::now());
            if let Some(error) = audio.error {
                self.controls.feedback = error;
            }
            self.scroll_outputs(self.controls.output_scroll);
            // The existing microphone hint represents the default console
            // endpoint, not the aggregate of input and communication devices.
            self.update_call();
            self.read_volume();
        }
        if let Some(feedback) = reply.feedback {
            self.controls.feedback = feedback;
        }
        self.render();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    #[ignore = "native drawing with isolated NOCK_TEST_APPDATA; no system actions"]
    fn native_control_drag_previews_across_rows_and_cancels_without_saving() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.page = Page::Controls;
        app.prev_page = Page::Controls;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(TALL_EXP_H);
        app.recycle_available = Some(true);
        app.cfg.control_order = CONTROL_CARDS.to_vec();
        app.render();
        let rect = |a: &App, c| a.rect_of(Act::ControlCard(c)).unwrap();
        assert_eq!(rect(&app, Card::Desktop).w, rect(&app, Card::ShowDesktop).w);
        assert_eq!(rect(&app, Card::Installed).w, rect(&app, Card::Display).w);
        assert!(rect(&app, Card::Desktop).x < rect(&app, Card::ShowDesktop).x);
        assert!(rect(&app, Card::Desktop).y > rect(&app, Card::ShowDesktop).y);
        assert_eq!(rect(&app, Card::Installed).y, rect(&app, Card::Display).y);
        app.control_options = true;
        app.render();
        store::save_config(&app.cfg);
        let start = |a: &mut App, source, target| {
            a.render();
            let grip = a.rect_of(Act::ControlGrip(source)).unwrap();
            let destination = a.rect_of(Act::ControlCard(target)).unwrap();
            a.on_lbutton_down(grip.cx() as i32, grip.cy() as i32);
            a.on_mouse_move(destination.cx() as i32, destination.cy() as i32);
            (destination.cx() as i32, destination.cy() as i32)
        };
        let original = app.cfg.control_order.clone();
        let target = start(&mut app, Card::Desktop, Card::ShowDesktop);
        assert_eq!(app.cfg.control_order, original);
        assert_eq!(store::load_config().control_order, original);
        let preview: Vec<_> = app
            .control_cards()
            .filter(|c| c.group() == Some(Group::Window))
            .collect();
        assert_eq!(
            preview,
            [
                Card::Screenshot,
                Card::Desktop,
                Card::ShowDesktop,
                Card::Topmost,
                Card::Recycle
            ]
        );
        let preview_y = rect(&app, Card::Desktop).y;
        assert_eq!(preview_y, rect(&app, Card::Screenshot).y);
        for _ in 0..3 {
            app.on_mouse_move(target.0, target.1);
            assert_eq!(rect(&app, Card::Desktop).y, preview_y);
        }
        snapshot(&app, "drag-window-preview");
        app.on_lbutton_up(target.0, target.1);
        assert!(app.controls.sort.is_none());
        assert_eq!(
            app.cfg
                .control_order
                .iter()
                .copied()
                .filter(|c| c.group() == Some(Group::Window))
                .collect::<Vec<_>>(),
            preview
        );
        assert_eq!(store::load_config().control_order, app.cfg.control_order);
        let target = start(&mut app, Card::Desktop, Card::Recycle);
        assert!(rect(&app, Card::Desktop).y > preview_y);
        app.on_lbutton_up(target.0, target.1);
        let target = start(&mut app, Card::Installed, Card::Network);
        assert_eq!(
            app.control_cards()
                .filter(|c| c.group() == Some(Group::Settings))
                .collect::<Vec<_>>(),
            [
                Card::Display,
                Card::Installed,
                Card::Network,
                Card::Power,
                Card::Settings
            ]
        );
        snapshot(&app, "drag-settings-preview");
        app.on_lbutton_up(target.0, target.1);
        let saved = app.cfg.control_order.clone();
        start(&mut app, Card::Installed, Card::Settings);
        assert!(rect(&app, Card::Installed).y > rect(&app, Card::Display).y);
        assert!(app.on_shelf_key(VK_ESCAPE.0));
        assert!(app.controls.sort.is_none());
        assert_eq!(app.cfg.control_order, saved);
        assert_eq!(store::load_config().control_order, saved);
        start(&mut app, Card::Installed, Card::Settings);
        app.on_capture_lost();
        assert!(app.controls.sort.is_none());
        assert_eq!(app.cfg.control_order, saved);
        let target = start(&mut app, Card::Desktop, Card::AudioOutput);
        assert_eq!(app.controls.sort.as_ref().unwrap().target, None);
        app.on_lbutton_up(target.0, target.1);
        assert_eq!(app.cfg.control_order, saved);
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }

    fn snapshot(app: &App, name: &str) {
        let Some(dir) = std::env::var_os("NOCK_CONTROL_PREVIEW") else {
            return;
        };
        let (width, height) = (
            (EXP_W * app.scale) as u32,
            (Page::Controls.expanded_height() * app.scale) as u32,
        );
        app.gfx.begin(width as i32, height as i32).unwrap();
        crate::ui::draw(
            app,
            EXP_W,
            Page::Controls.expanded_height(),
            &mut Vec::new(),
        );
        app.gfx.end().unwrap();
        let (stride, _, pixels) = app.gfx.snapshot();
        let size = width * height * 4;
        let mut bmp = Vec::with_capacity(size as usize + 54);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&(size + 54).to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&width.to_le_bytes());
        bmp.extend_from_slice(&(-(height as i32)).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&32u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&size.to_le_bytes());
        bmp.extend_from_slice(&[0; 16]);
        for y in 0..height as usize {
            let start = y * stride as usize * 4;
            bmp.extend_from_slice(&pixels[start..start + width as usize * 4]);
        }
        std::fs::write(PathBuf::from(dir).join(format!("{name}.bmp")), bmp).unwrap();
    }
    #[test]
    fn microphone_missing_and_mixed_states_are_not_reported_as_live_or_muted() {
        for (values, expected) in [
            (vec![], MicState::Unavailable),
            (vec![false], MicState::Live),
            (vec![true], MicState::Muted),
            (vec![false, false], MicState::Live),
            (vec![true, true], MicState::Muted),
            (vec![true, false], MicState::Mixed),
        ] {
            assert_eq!(MicState::from_mutes(&values), expected);
        }
    }
    #[test]
    fn output_roles_preserve_communications_and_roll_back_partial_failure() {
        let before = [Some("speaker".into()), Some("monitor".into())];
        let mut calls = Vec::new();
        assert!(policy::apply_roles("headset", &before, |id, role| {
            assert_ne!(role, eCommunications);
            calls.push((id.to_string(), role));
            true
        }));
        assert_eq!(
            calls,
            [
                ("headset".into(), eConsole),
                ("headset".into(), eMultimedia)
            ]
        );
        calls.clear();
        assert!(!policy::apply_roles("headset", &before, |id, role| {
            calls.push((id.to_string(), role));
            !(id == "headset" && role == eMultimedia)
        }));
        assert_eq!(
            calls,
            [
                ("headset".into(), eConsole),
                ("headset".into(), eMultimedia),
                ("speaker".into(), eConsole)
            ]
        );
    }
    #[test]
    fn slow_reads_can_be_superseded_but_actions_execute_once_and_survive_refresh() {
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let (done, actions) = mpsc::channel();
        let mut state = State {
            worker: crate::background::Latest::new(HWND::default(), WM_READY, move |request| {
                match request {
                    Request::Read => {
                        started.send(()).unwrap();
                        wait.recv_timeout(Duration::from_secs(3)).unwrap();
                    }
                    Request::Microphone => {
                        done.send("mic").unwrap();
                    }
                    _ => panic!("unexpected action"),
                }
                Reply {
                    audio: None,
                    feedback: Some("done".into()),
                }
            }),
            ..Default::default()
        };
        state.submit(HWND::default(), Request::Read);
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let now = Instant::now();
        state.submit(HWND::default(), Request::Microphone);
        state.submit(HWND::default(), Request::Desktop);
        state.submit(HWND::default(), Request::Read);
        assert!(now.elapsed() < Duration::from_millis(100));
        assert!(state.changing());
        release.send(()).unwrap();
        assert_eq!(actions.recv_timeout(Duration::from_secs(3)).unwrap(), "mic");
        let until = Instant::now() + Duration::from_secs(3);
        let reply = loop {
            if let Some(reply) = state.worker.as_mut().unwrap().poll() {
                break reply;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(reply.feedback.as_deref(), Some("done"));
        assert!(!state.busy());
        assert!(actions.try_recv().is_err());
    }

    #[test]
    #[ignore = "uses an isolated offscreen native fixture window only"]
    fn native_topmost_preserves_position_and_focus_and_rejects_stale_targets() {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("Nock control fixture"),
                WS_POPUP,
                -32000,
                -32000,
                180,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let window = Window::capture(hwnd, true).unwrap();
            assert!(Window::capture(hwnd, false).is_none());
            let foreground = GetForegroundWindow();
            let mut before = RECT::default();
            GetWindowRect(hwnd, &mut before).unwrap();
            assert_eq!(window.topmost(), Some(false));
            window.set_topmost(true).unwrap();
            assert_eq!(window.topmost(), Some(true));
            window.set_topmost(false).unwrap();
            assert_eq!(window.topmost(), Some(false));
            let mut after = RECT::default();
            GetWindowRect(hwnd, &mut after).unwrap();
            assert_eq!(before, after);
            assert_eq!(GetForegroundWindow(), foreground);
            let mut wrong_owner = window.clone();
            wrong_owner.process = wrong_owner.process.wrapping_add(1);
            assert!(!wrong_owner.current());
            DestroyWindow(hwnd).unwrap();
            assert!(!window.current());
            assert!(window.set_topmost(true).is_err());
            assert!(Window::capture(GetDesktopWindow(), true).is_none());
        }
    }

    #[test]
    #[ignore = "read-only Windows Core Audio enumeration"]
    fn native_audio_read_returns_consistent_device_ids_and_default() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let state = read_audio();
        assert!(state.error.is_none(), "{:?}", state.error);
        let ids: HashSet<_> = state.outputs.iter().map(|o| &o.id).collect();
        assert_eq!(ids.len(), state.outputs.len());
        assert!(state
            .outputs
            .iter()
            .all(|o| !o.id.is_empty() && !o.name.is_empty()));
        assert!(state.outputs.iter().filter(|o| o.selected).count() <= 1);
        let inputs: HashSet<_> = state.inputs.iter().map(|d| &d.id).collect();
        assert_eq!(inputs.len(), state.inputs.len());
        assert!(state
            .inputs
            .iter()
            .all(|d| !d.id.is_empty() && !d.name.is_empty()));
        assert!(state.inputs.iter().filter(|d| d.selected).count() <= 1);
        println!("{} input device(s)", state.inputs.len());
        println!(
            "{} output device(s), microphone {:?}",
            state.outputs.len(),
            state.mic
        );
        // Instantiate the real action interfaces without minimizing the user's
        // windows or changing any physical audio endpoint.
        assert!(desktop_shell().is_ok());
        println!("direct output switching available: {}", policy::available());
        unsafe {
            CoUninitialize();
        }
    }

    #[test]
    #[ignore = "native drawing with isolated NOCK_TEST_APPDATA; audio operations mocked"]
    fn native_control_cards_and_output_navigation_preserve_user_state() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = App::new(HWND::default(), 1.0).unwrap();
        app.page = Page::Controls;
        app.prev_page = Page::Controls;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(Page::Controls.expanded_height());
        app.controls.loaded = true;
        app.controls.mic = MicState::Live;
        app.controls.outputs = (0..12)
            .map(|n| Device {
                id: format!("device-{n}"),
                name: format!("测试播放设备 {n}"),
                selected: n == 0,
            })
            .collect();
        app.snap_tab();
        app.render();
        snapshot(&app, "controls");
        for card in [
            ControlCard::ShowDesktop,
            ControlCard::Microphone,
            ControlCard::AudioOutput,
        ] {
            assert!(app.rect_of(Act::ControlCard(card)).is_some());
        }
        assert!(app.rect_of(Act::Capture(false)).is_some());
        assert!(app
            .rect_of(Act::ControlCard(ControlCard::Desktop))
            .is_some());
        assert!(app.rect_of(Act::ControlCard(Card::Sound)).is_none());
        let mic = app.rect_of(Act::ControlCard(Card::Microphone)).unwrap();
        let mute = app.rect_of(Act::MicrophoneMute).unwrap();
        assert!(mic.x + mic.w <= mute.x);
        assert_eq!(app.target_size().1, Page::Todo.expanded_height());
        // Use the actual picker route, with a deterministic slow read to verify
        // returning/changing tabs cannot be undone by a late completion.
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        app.controls.worker =
            crate::background::Latest::new(HWND::default(), WM_READY, move |request| {
                assert!(matches!(request, Request::Read));
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
                Reply {
                    audio: Some(AudioState {
                        mic: MicState::Mixed,
                        outputs: vec![],
                        inputs: vec![],
                        error: None,
                    }),
                    feedback: None,
                }
            });
        app.do_act(Act::ControlCard(ControlCard::AudioOutput), 0.);
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        app.render();
        assert!(app.controls.output_open);
        assert!(app.rect_of(Act::OutputBack).is_some());
        assert!(app.rect_of(Act::OutputPick(1)).is_some());
        snapshot(&app, "outputs");
        app.do_act(Act::OutputPage(true), 0.);
        assert_eq!(app.controls.output_scroll, 5);
        app.render();
        assert!(app.rect_of(Act::OutputPick(5)).is_some());
        app.on_wheel(-120, 240, 160);
        assert_eq!(app.controls.output_scroll, 6);
        assert!(app.on_shelf_key(VK_ESCAPE.0));
        assert!(!app.controls.output_open);
        app.select_page(Page::Today);
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while app.controls.busy() {
            app.on_controls_ready();
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.page, Page::Today);
        assert!(!app.controls.output_open);
        assert_eq!(app.controls.mic, MicState::Mixed);
        let (selected, picked) = mpsc::channel();
        app.controls.worker =
            crate::background::Latest::new(HWND::default(), WM_READY, move |request| {
                let Request::Select(DeviceKind::Output, id) = request else {
                    panic!("unexpected output action")
                };
                selected.send(id.clone()).unwrap();
                Reply {
                    audio: Some(AudioState {
                        mic: MicState::Live,
                        outputs: vec![Device {
                            id,
                            name: "耳机".into(),
                            selected: true,
                        }],
                        inputs: vec![],
                        error: None,
                    }),
                    feedback: Some("播放输出已切换".into()),
                }
            });
        app.page = Page::Controls;
        app.controls.output_open = true;
        app.controls.outputs = vec![
            Device {
                id: "speaker".into(),
                name: "扬声器".into(),
                selected: true,
            },
            Device {
                id: "headset".into(),
                name: "耳机".into(),
                selected: false,
            },
        ];
        app.do_act(Act::OutputPick(1), 0.);
        app.do_act(Act::OutputPick(1), 0.); // No duplicate action while switching.
        assert_eq!(
            picked.recv_timeout(Duration::from_secs(3)).unwrap(),
            "headset"
        );
        let until = Instant::now() + Duration::from_secs(3);
        while app.controls.busy() {
            app.on_controls_ready();
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.controls.output_name(), "耳机");
        assert!(picked.try_recv().is_err());
        let (send, events) = mpsc::channel();
        let mut chosen = "input-0".to_string();
        let mut muted = true;
        app.controls.worker =
            crate::background::Latest::new(HWND::default(), WM_READY, move |request| {
                match request {
                    Request::Read => {}
                    Request::Select(DeviceKind::Input, id) => {
                        chosen = id;
                        send.send("select").unwrap();
                    }
                    Request::Microphone => {
                        muted = !muted;
                        send.send("mute").unwrap();
                    }
                    _ => panic!("input picker must never route to output selection"),
                }
                Reply {
                    audio: Some(AudioState {
                        mic: if muted {
                            MicState::Muted
                        } else {
                            MicState::Live
                        },
                        outputs: vec![Device {
                            id: "speaker".into(),
                            name: "扬声器".into(),
                            selected: true,
                        }],
                        inputs: (0..8)
                            .map(|i| {
                                let id = format!("input-{i}");
                                Device {
                                    selected: id == chosen,
                                    id,
                                    name: format!("麦克风 {i}"),
                                }
                            })
                            .collect(),
                        error: None,
                    }),
                    feedback: None,
                }
            });
        let wait = |app: &mut App| {
            let until = Instant::now() + Duration::from_secs(3);
            while app.controls.busy() {
                app.on_controls_ready();
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let click = |app: &mut App, act| {
            app.render();
            let r = app.rect_of(act).unwrap();
            app.on_lbutton_down(r.cx() as i32, r.cy() as i32);
            app.on_lbutton_up(r.cx() as i32, r.cy() as i32);
        };
        app.do_act(Act::OutputBack, 0.);
        click(&mut app, Act::ControlCard(Card::Microphone));
        wait(&mut app);
        assert_eq!(app.controls.kind, DeviceKind::Input);
        assert!(app.controls.output_open);
        assert_eq!(app.controls.mic, MicState::Muted);
        assert!(events.try_recv().is_err());
        snapshot(&app, "inputs");
        click(&mut app, Act::OutputPick(1));
        app.do_act(Act::OutputBack, 0.);
        wait(&mut app);
        assert_eq!(
            events.recv_timeout(Duration::from_secs(1)).unwrap(),
            "select"
        );
        assert_eq!(app.controls.input_name(), "麦克风 1");
        assert_eq!(app.controls.output_name(), "扬声器");
        assert_eq!(app.controls.mic, MicState::Muted); // Selecting never unmutes.
        assert!(!app.controls.output_open); // Late selection cannot reopen it.
        click(&mut app, Act::MicrophoneMute);
        wait(&mut app);
        assert_eq!(events.recv_timeout(Duration::from_secs(1)).unwrap(), "mute");
        assert_eq!(app.controls.mic, MicState::Live);
        assert!(!app.controls.output_open); // Mute never opens the picker.
        assert!(events.try_recv().is_err());
        app.controls.feedback.clear();
        app.controls.output_scroll = 0;
        for scale in [1., 1.5, 2.] {
            app.scale = scale;
            app.gfx = Gfx::new(
                ((EXP_W + MARGIN) * scale) as i32,
                ((TALL_EXP_H + MARGIN) * scale) as i32,
                scale,
            )
            .unwrap();
            app.render();
            assert!(app
                .hits
                .iter()
                .filter(|h| matches!(
                    h.act,
                    Act::ControlCard(_) | Act::Capture(_) | Act::MicrophoneMute
                ))
                .all(|h| h.r.y + h.r.h < TALL_EXP_H));
            snapshot(&app, &format!("controls-{}", (scale * 100.) as u32));
        }
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }
}
