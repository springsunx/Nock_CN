//! Try a Wi-Fi profile in memory. A failed join must never edit saved profiles.
use std::{ptr, slice, time::Duration};
use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::{Foundation::HANDLE, NetworkManagement::WiFi::*};

#[derive(Debug, PartialEq)]
pub(super) enum Join {
    Failed,
    Connected,
    NotSaved,
}

struct Client(HANDLE);
impl Drop for Client {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}

// All variable-length buffers returned by the WLAN service use WlanFreeMemory.
struct Buffer<T>(*mut T);
impl<T> Drop for Buffer<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WlanFreeMemory(self.0.cast());
            }
        }
    }
}

fn matches_ssid(actual: &DOT11_SSID, expected: &str) -> bool {
    actual.ucSSID.get(..actual.uSSIDLength as usize) == Some(expected.as_bytes())
}

impl Client {
    fn open() -> Option<Self> {
        let mut handle = HANDLE::default();
        let mut version = 0;
        let status = unsafe { WlanOpenHandle(2, None, &mut version, &mut handle) };
        (status == 0).then(|| Self(handle))
    }

    fn adapter(&self, ssid: &str, secure: bool) -> Option<GUID> {
        unsafe {
            let mut list = Buffer(ptr::null_mut());
            if WlanEnumInterfaces(self.0, None, &mut list.0) != 0 || list.0.is_null() {
                return None;
            }
            // The SDK declares a one-element tail. The service supplies the actual count.
            let adapters = slice::from_raw_parts(
                ptr::addr_of!((*list.0).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(),
                (*list.0).dwNumberOfItems as usize,
            );
            for adapter in adapters {
                let id = adapter.InterfaceGuid;
                let mut nets = Buffer(ptr::null_mut());
                if WlanGetAvailableNetworkList(self.0, &id, 0, None, &mut nets.0) != 0 || nets.0.is_null() {
                    continue;
                }
                let networks = slice::from_raw_parts(
                    ptr::addr_of!((*nets.0).Network).cast::<WLAN_AVAILABLE_NETWORK>(),
                    (*nets.0).dwNumberOfItems as usize,
                );
                if networks.iter().any(|net| {
                    net.bNetworkConnectable.as_bool()
                        && net.bSecurityEnabled.as_bool() == secure
                        && net.dot11BssType == dot11_BSS_type_infrastructure
                        && matches_ssid(&net.dot11Ssid, ssid)
                }) {
                    return Some(id);
                }
            }
        }
        None
    }

    fn connected(&self, id: &GUID, ssid: &str) -> bool {
        unsafe {
            let mut data = Buffer(ptr::null_mut());
            let mut size = 0;
            if WlanQueryInterface(
                self.0,
                id,
                wlan_intf_opcode_current_connection,
                None,
                &mut size,
                &mut data.0,
                None,
            ) != 0
                || data.0.is_null()
                || (size as usize) < size_of::<WLAN_CONNECTION_ATTRIBUTES>()
            {
                return false;
            }
            let state = &*data.0.cast::<WLAN_CONNECTION_ATTRIBUTES>();
            state.isState == wlan_interface_state_connected
                && state.wlanConnectionMode == wlan_connection_mode_temporary_profile
                && matches_ssid(&state.wlanAssociationAttributes.dot11Ssid, ssid)
        }
    }
}

fn finish(started: bool, mut wait_connected: impl FnMut() -> bool, save: impl FnOnce() -> bool) -> Join {
    if !started || !(0..10).any(|_| wait_connected()) {
        return Join::Failed;
    }
    if save() {
        Join::Connected
    } else {
        Join::NotSaved
    }
}

pub(super) fn join(ssid: &str, auth: &str, key: Option<&str>) -> Join {
    if ssid.is_empty() || ssid.len() > 32 || ssid.chars().any(char::is_control) {
        return Join::Failed;
    }
    let Some(client) = Client::open() else {
        return Join::Failed;
    };
    let Some(id) = client.adapter(ssid, key.is_some()) else {
        return Join::Failed;
    };
    let xml = HSTRING::from(super::wifi_profile_xml(ssid, auth, key));
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_temporary_profile,
        strProfile: PCWSTR(xml.as_ptr()),
        dot11BssType: dot11_BSS_type_infrastructure,
        ..Default::default()
    };
    let started = unsafe { WlanConnect(client.0, &id, &params, None) == 0 };
    finish(
        started,
        || {
            std::thread::sleep(Duration::from_secs(1));
            client.connected(&id, ssid)
        },
        || unsafe {
            // The profile may already exist, or have appeared during the join.
            WlanSaveTemporaryProfile(
                client.0,
                &id,
                &HSTRING::from(ssid),
                PCWSTR::null(),
                WLAN_PROFILE_USER | WLAN_PROFILE_CONNECTION_MODE_AUTO,
                false,
                None,
            ) == 0
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_or_timed_out_join_never_saves() {
        assert_eq!(finish(false, || panic!("not started"), || panic!("save")), Join::Failed);
        assert_eq!(finish(true, || false, || panic!("save")), Join::Failed);
        assert_eq!(finish(true, || true, || false), Join::NotSaved);
        let mut polls = 0;
        assert_eq!(
            finish(
                true,
                || {
                    polls += 1;
                    polls == 3
                },
                || true
            ),
            Join::Connected
        );
        assert_eq!(polls, 3);
    }

    #[test]
    fn network_names_are_literal_and_xml_escaped() {
        let name = "测试*?&\"";
        let mut ssid = DOT11_SSID {
            uSSIDLength: name.len() as u32,
            ..Default::default()
        };
        ssid.ucSSID[..name.len()].copy_from_slice(name.as_bytes());
        assert!(matches_ssid(&ssid, name));
        assert!(!matches_ssid(&ssid, "测试"));
        let xml = super::super::wifi_profile_xml(name, "WPA2-Personal", Some("test&<key>"));
        assert!(xml.contains("<hex>E6B58BE8AF952A3F2622</hex>"));
        assert!(xml.contains("测试*?&amp;&quot;"));
        assert!(xml.contains("test&amp;&lt;key&gt;"));
    }
}
