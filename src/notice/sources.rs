//! Event-only system notice sources. Callbacks own no App reference and post
//! one coalesced wake-up; COM rebinding and UI work happen on the UI thread.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::*;
use windows::Win32::System::SystemServices::GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL, VK_NUMLOCK, VK_SCROLL};
use super::indicators::Locks;
use super::Key;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_NOTICE: u32 = WM_APP + 46;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Volume(u8, bool, u64),
    Microphone(bool, u64),
    Rebind,
}
impl Event {
    fn same(self, other: Self) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }
}

#[derive(Default)]
struct Pending {
    events: Vec<Event>,
    posted: bool,
}
pub struct Inbox {
    hwnd: isize,
    pending: Mutex<Pending>,
    epoch: AtomicU64,
}
impl Inbox {
    pub fn new(hwnd: HWND) -> Arc<Self> {
        Arc::new(Self {
            hwnd: hwnd.0 as isize,
            pending: Mutex::new(Pending::default()),
            epoch: AtomicU64::new(0),
        })
    }
    fn post(&self, event: Event) {
        let Ok(mut p) = self.pending.lock() else {
            return;
        };
        match event {
            Event::Volume(_, _, epoch) | Event::Microphone(_, epoch)
                if epoch != self.epoch.load(Ordering::Acquire) =>
            {
                return
            }
            Event::Rebind => {
                self.epoch.fetch_add(1, Ordering::AcqRel);
                p.events.clear();
            }
            _ => {}
        }
        if let Some(slot) = p.events.iter_mut().find(|e| e.same(event)) {
            *slot = event;
        } else {
            p.events.push(event);
        }
        if !p.posted {
            p.posted = unsafe {
                PostMessageW(
                    Some(HWND(self.hwnd as *mut _)),
                    WM_NOTICE,
                    WPARAM(0),
                    LPARAM(0),
                )
                .is_ok()
            };
        }
    }
    pub fn take(&self) -> Vec<Event> {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.posted = false;
        let epoch = self.epoch.load(Ordering::Acquire);
        std::mem::take(&mut p.events)
            .into_iter()
            .filter(|event| match event {
                Event::Volume(_, _, e) | Event::Microphone(_, e) => *e == epoch,
                _ => true,
            })
            .collect()
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct EndpointCallback {
    inbox: Arc<Inbox>,
    capture: bool,
    previous: Mutex<(u8, bool)>,
    epoch: u64,
}
impl IAudioEndpointVolumeCallback_Impl for EndpointCallback_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        let Some(data) = (unsafe { data.as_ref() }) else {
            return Ok(());
        };
        let value = (
            ((data.fMasterVolume.clamp(0., 1.) * 100.).round() as u8),
            data.bMuted.as_bool(),
        );
        let mut previous = self.previous.lock().unwrap_or_else(|e| e.into_inner());
        let changed = if self.capture {
            previous.1 != value.1
        } else {
            *previous != value
        };
        *previous = value;
        if changed {
            self.inbox.post(if self.capture {
                Event::Microphone(value.1, self.epoch)
            } else {
                Event::Volume(value.0, value.1, self.epoch)
            });
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceEvents {
    inbox: Arc<Inbox>,
}
impl IMMNotificationClient_Impl for DeviceEvents_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        Ok(())
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _: &PCWSTR) -> Result<()> {
        if (flow == eRender && role == eMultimedia) || (flow == eCapture && role == eConsole) {
            self.inbox.post(Event::Rebind);
        }
        Ok(())
    }
}
struct Binding {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}
impl Drop for Binding {
    fn drop(&mut self) {
        unsafe {
            let _ = self.endpoint.UnregisterControlChangeNotify(&self.callback);
        }
    }
}
struct AudioEvents {
    enumerator: IMMDeviceEnumerator,
    callback: IMMNotificationClient,
    bindings: Vec<Binding>,
}
impl AudioEvents {
    fn new(inbox: Arc<Inbox>, settings: super::Settings) -> Result<Self> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
        let callback: IMMNotificationClient = DeviceEvents {
            inbox: inbox.clone(),
        }
        .into();
        unsafe {
            enumerator.RegisterEndpointNotificationCallback(&callback)?;
        }
        let mut audio = Self {
            enumerator,
            callback,
            bindings: Vec::new(),
        };
        audio.bind(inbox, settings);
        Ok(audio)
    }
    fn bind(&mut self, inbox: Arc<Inbox>, settings: super::Settings) {
        let epoch = inbox.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.bindings.clear();
        for (capture, enabled, flow) in [
            (false, settings.volume, eRender),
            (true, settings.microphone, eCapture),
        ] {
            if !enabled {
                continue;
            }
            let made = (|| -> Result<Binding> {
                unsafe {
                    // Match sys::get_volume and sys::mic_muted even if roles differ.
                    let role = if capture { eConsole } else { eMultimedia };
                    let device = self.enumerator.GetDefaultAudioEndpoint(flow, role)?;
                    let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
                    // Seed before registering: merely opening the app is not a change.
                    let previous = Mutex::new((
                        (endpoint.GetMasterVolumeLevelScalar()?.clamp(0., 1.) * 100.).round() as u8,
                        endpoint.GetMute()?.as_bool(),
                    ));
                    let callback: IAudioEndpointVolumeCallback = EndpointCallback {
                        inbox: inbox.clone(),
                        capture,
                        previous,
                        epoch,
                    }
                    .into();
                    endpoint.RegisterControlChangeNotify(&callback)?;
                    Ok(Binding { endpoint, callback })
                }
            })();
            if let Ok(binding) = made {
                self.bindings.push(binding);
            }
        }
    }
}
impl Drop for AudioEvents {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.callback);
        }
    }
}

pub fn keyboard(hwnd: HWND, on: bool) -> bool {
    let device = RAWINPUTDEVICE {
        usUsagePage: 1,
        usUsage: 6,
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd } else { HWND::default() },
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32).is_ok() }
}

impl Locks {
    fn read() -> Self {
        unsafe {
            Self {
                caps: GetKeyState(VK_CAPITAL.0 as i32) & 1 != 0,
                num: GetKeyState(VK_NUMLOCK.0 as i32) & 1 != 0,
                scroll: GetKeyState(VK_SCROLL.0 as i32) & 1 != 0,
            }
        }
    }
}

pub struct Sources {
    pub inbox: Arc<Inbox>,
    settings: super::Settings,
    audio: Option<AudioEvents>,
    power: Option<HPOWERNOTIFY>,
    hwnd: HWND,
    pub(crate) locks: Option<Locks>,
    brightness: Option<u8>,
}
impl Sources {
    pub fn new(hwnd: HWND, mut settings: super::Settings) -> Self {
        // Subscribe to the union. App still gates notifications separately.
        let pinned = settings.pinned;
        settings.volume |= pinned.speaker_muted;
        settings.microphone |= pinned.mic_muted || pinned.recording;
        let watch_keys = settings.caps_lock || settings.num_lock || settings.scroll_lock
            || pinned.caps || pinned.num_off || pinned.scroll;
        let inbox = Inbox::new(hwnd);
        let audio = if settings.volume || settings.microphone {
            AudioEvents::new(inbox.clone(), settings).ok()
        } else {
            None
        };
        let power = if settings.brightness {
            unsafe {
                RegisterPowerSettingNotification(
                    HANDLE(hwnd.0),
                    &GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                )
                .ok()
            }
        } else {
            None
        };
        let locks = (watch_keys && keyboard(hwnd, true)).then(Locks::read);
        Self {
            inbox,
            settings,
            audio,
            power,
            hwnd,
            locks,
            brightness: None,
        }
    }
    pub fn rebind(&mut self) {
        if let Some(audio) = &mut self.audio {
            audio.bind(self.inbox.clone(), self.settings);
        } else if self.settings.volume || self.settings.microphone {
            self.audio = AudioEvents::new(self.inbox.clone(), self.settings).ok();
        }
    }
    pub fn restore_keyboard(&self) {
        if self.locks.is_some() {
            keyboard(self.hwnd, true);
        }
    }
    pub fn resume(&mut self) {
        self.brightness = None;
        if self.locks.is_some() {
            self.locks = Some(Locks::read());
        }
        self.rebind();
    }
    pub fn lock_input(&mut self, lp: LPARAM) -> Option<(Key, bool)> {
        let locks = self.locks.as_mut()?;
        let mut raw = RAWINPUT::default();
        let mut count = size_of::<RAWINPUT>() as u32;
        let read = unsafe {
            GetRawInputData(
                HRAWINPUT(lp.0 as _),
                RID_INPUT,
                Some((&mut raw as *mut RAWINPUT).cast()),
                &mut count,
                size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if read == u32::MAX
            || read < size_of::<RAWINPUTHEADER>() as u32
            || raw.header.dwType != RIM_TYPEKEYBOARD.0
        {
            return None;
        }
        let key = unsafe { raw.data.keyboard };
        if key.Flags & 1 == 0 {
            return None;
        }
        let (kind, state) = match key.VKey {
            vk if vk == VK_CAPITAL.0 => (Key::CapsLock, &mut locks.caps),
            vk if vk == VK_NUMLOCK.0 => (Key::NumLock, &mut locks.num),
            vk if vk == VK_SCROLL.0 => (Key::ScrollLock, &mut locks.scroll),
            _ => return None,
        };
        let after = unsafe { GetKeyState(key.VKey as i32) & 1 != 0 };
        (std::mem::replace(state, after) != after).then_some((kind, after))
    }
    pub fn power_event(&mut self, wp: WPARAM, lp: LPARAM) -> Option<u8> {
        if !self.settings.brightness || wp.0 != PBT_POWERSETTINGCHANGE as usize || lp.0 == 0 {
            return None;
        }
        let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
        if setting.PowerSetting != GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS || setting.DataLength != 4
        {
            return None;
        }
        let value = unsafe { std::ptr::read_unaligned(setting.Data.as_ptr().cast::<u32>()) };
        if value > 100 {
            return None;
        }
        let changed = self
            .brightness
            .replace(value as u8)
            .is_some_and(|old| old != value as u8);
        changed.then_some(value as u8)
    }
}
impl Drop for Sources {
    fn drop(&mut self) {
        if let Some(power) = self.power.take() {
            unsafe {
                let _ = UnregisterPowerSettingNotification(power);
            }
        }
        if self.locks.is_some() {
            keyboard(self.hwnd, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_mailbox_coalesces_events_and_stays_bounded() {
        let inbox = Inbox::new(HWND::default());
        for i in 0..100 {
            inbox.post(Event::Volume(i, false, 0));
        }
        inbox.post(Event::Microphone(true, 0));
        assert_eq!(
            inbox.take(),
            vec![Event::Volume(99, false, 0), Event::Microphone(true, 0)]
        );
        assert!(inbox.take().is_empty());
    }
    #[test]
    fn default_device_change_rejects_late_callbacks_from_old_endpoints() {
        let inbox = Inbox::new(HWND::default());
        inbox.post(Event::Volume(20, false, 0));
        inbox.post(Event::Rebind);
        inbox.post(Event::Volume(30, false, 0));
        assert_eq!(inbox.take(), vec![Event::Rebind]);
        inbox.post(Event::Volume(70, false, 1));
        inbox.post(Event::Volume(10, false, 0));
        assert_eq!(inbox.take(), vec![Event::Volume(70, false, 1)]);
    }
    #[test]
    fn audio_callbacks_ignore_initial_state_and_mic_gain_changes() {
        let inbox = Inbox::new(HWND::default());
        let mic: IAudioEndpointVolumeCallback = EndpointCallback {
            inbox: inbox.clone(),
            capture: true,
            previous: Mutex::new((50, false)),
            epoch: 0,
        }
        .into();
        let volume: IAudioEndpointVolumeCallback = EndpointCallback {
            inbox: inbox.clone(),
            capture: false,
            previous: Mutex::new((50, false)),
            epoch: 0,
        }
        .into();
        let mut data = AUDIO_VOLUME_NOTIFICATION_DATA {
            fMasterVolume: 0.5,
            ..Default::default()
        };
        unsafe {
            mic.OnNotify(&mut data).unwrap();
            volume.OnNotify(&mut data).unwrap();
        }
        assert!(inbox.take().is_empty());
        data.fMasterVolume = 0.7;
        unsafe {
            mic.OnNotify(&mut data).unwrap();
            volume.OnNotify(&mut data).unwrap();
        }
        assert_eq!(inbox.take(), vec![Event::Volume(70, false, 0)]);
        data.bMuted = BOOL(1);
        unsafe {
            mic.OnNotify(&mut data).unwrap();
        }
        assert_eq!(inbox.take(), vec![Event::Microphone(true, 0)]);
    }
    #[test]
    #[ignore = "reads Windows endpoint capabilities and registers a hidden input target; never changes volume or mute"]
    fn native_watchers_register_and_release_without_changing_audio_state() {
        use windows::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
        };
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        struct Com;
        impl Drop for Com {
            fn drop(&mut self) {
                unsafe {
                    CoUninitialize();
                }
            }
        }
        let _com = Com;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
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
            .unwrap()
        };
        struct Window(HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        let _window = Window(hwnd);
        let mut sources = Sources::new(hwnd, super::super::Settings::default());
        let snapshots = |sources: &Sources| -> Vec<(f32, bool)> {
            sources
                .audio
                .as_ref()
                .map(|a| {
                    a.bindings
                        .iter()
                        .map(|b| unsafe {
                            (
                                b.endpoint.GetMasterVolumeLevelScalar().unwrap(),
                                b.endpoint.GetMute().unwrap().as_bool(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let before = snapshots(&sources);
        sources.rebind();
        assert_eq!(snapshots(&sources), before);
        eprintln!("read-only source registration: {} audio endpoints; brightness notifications={}; raw lock keys={}",before.len(),sources.power.is_some(),sources.locks.is_some());
        assert!(
            sources.locks.is_some(),
            "raw keyboard registration should work on the hidden target"
        );
    }
}
