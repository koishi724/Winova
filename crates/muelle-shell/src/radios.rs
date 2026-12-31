//! The two radios the control centre switches, and the Wi-Fi networks the
//! machine can see.
//!
//! State comes from `Windows.Devices.Radios`, which is also what the Settings
//! app uses: it reports On, Off and the third state a software switch cannot
//! leave — Disabled, where the hardware or a policy has taken the radio away
//! and only the Settings app (or a function key) can give it back.
//!
//! The network list is the WLAN API, not `NetworkInformation`: the profile
//! name, the signal quality and "this one has a profile so it can be joined
//! without a password prompt" all come from there, and a connection needs a
//! profile name anyway.

use windows::{
    Devices::Radios::{Radio, RadioKind, RadioState},
    Networking::Connectivity::NetworkInformation,
    Win32::{
        Foundation::HANDLE,
        NetworkManagement::WiFi::{
            DOT11_BSS_TYPE, WLAN_AVAILABLE_NETWORK, WLAN_AVAILABLE_NETWORK_CONNECTED,
            WLAN_AVAILABLE_NETWORK_HAS_PROFILE, WLAN_AVAILABLE_NETWORK_LIST,
            WLAN_CONNECTION_PARAMETERS, WLAN_CONNECTION_MODE, WLAN_INTERFACE_INFO_LIST,
            WlanCloseHandle, WlanConnect, WlanEnumInterfaces, WlanFreeMemory,
            WlanGetAvailableNetworkList, WlanOpenHandle, WlanQueryInterface,
        },
    },
    core::{GUID, PCWSTR},
};
use windows_future::IAsyncOperation;

/// One radio's position, with Disabled kept apart from Off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioPower {
    On,
    Off,
    /// A hardware or policy switch took it: only Settings can put it back.
    Disabled,
    /// The machine has no such radio at all.
    Absent,
}

impl RadioPower {
    #[must_use]
    pub fn is_on(self) -> bool {
        self == Self::On
    }
}

/// Both radios in one read, so the panel never shows one of them newer than
/// the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Radios {
    pub wifi: RadioPower,
    pub bluetooth: RadioPower,
}

impl Default for Radios {
    fn default() -> Self {
        Self {
            wifi: RadioPower::Absent,
            bluetooth: RadioPower::Absent,
        }
    }
}

/// Reads the radios. Blocking: the WinRT call is completed on a thread pool
/// and the wait is bounded, so this belongs on a worker rather than the UI
/// thread when it can be avoided — the control centre asks for it when it
/// opens and keeps the answer.
#[must_use]
pub fn state() -> Option<Radios> {
    let operation = Radio::GetRadiosAsync().ok()?;
    let list = complete(operation)?;
    let mut radios = Radios::default();
    for radio in list {
        let kind = radio.Kind().ok()?;
        let state = match radio.State().ok()? {
            RadioState::On => RadioPower::On,
            RadioState::Off => RadioPower::Off,
            RadioState::Disabled => RadioPower::Disabled,
            _ => RadioPower::Absent,
        };
        match kind {
            RadioKind::WiFi => radios.wifi = state,
            RadioKind::Bluetooth => radios.bluetooth = state,
            _ => {}
        }
    }
    Some(radios)
}

/// Turns one radio on or off. `false` means the request could not be made —
/// a Disabled radio needs the Settings app, and the caller is expected to open
/// it rather than insist.
#[must_use]
pub fn set(kind: RadioKind, on: bool) -> bool {
    let Some(operation) = Radio::GetRadiosAsync().ok() else {
        return false;
    };
    let Some(radios) = complete(operation) else {
        return false;
    };
    for radio in radios {
        if radio.Kind().ok() != Some(kind) {
            continue;
        }
        let Ok(operation) = radio.SetStateAsync(if on {
            RadioState::On
        } else {
            RadioState::Off
        }) else {
            return false;
        };
        return complete(operation).is_some_and(|status| {
            // `RadioAccessStatus::Allowed` is the only success.
            status == windows::Devices::Radios::RadioAccessStatus::Allowed
        });
    }
    false
}

fn complete<T: windows::core::RuntimeType>(operation: IAsyncOperation<T>) -> Option<T> {
    operation.join().ok()
}

/// The name of the network Windows is using, when it is a Wi-Fi one.
#[must_use]
pub fn connected_name() -> Option<String> {
    let profile = NetworkInformation::GetInternetConnectionProfile().ok()?;
    if !profile.IsWlanConnectionProfile().unwrap_or(false) {
        return None;
    }
    let name = profile.ProfileName().ok()?;
    let name = name.to_string();
    (!name.is_empty()).then_some(name)
}

/// One network the WLAN service listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    pub ssid: String,
    /// 0 to 100, the driver's own figure.
    pub quality: u8,
    pub secure: bool,
    pub connected: bool,
    /// The saved profile's name. Without one, joining needs a password and the
    /// panel hands the user to Settings.
    pub profile: Option<String>,
}

/// A network list read plus the name we are on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Networks {
    pub connected: Option<String>,
    pub list: Vec<Network>,
}

/// Lists what the adapter can see, strongest first, with the current network at
/// the top. Blocking and cheap (a few milliseconds), but still called from the
/// worker that also reads the radios.
#[must_use]
pub fn networks() -> Networks {
    let mut handle = HANDLE::default();
    let mut version = 0u32;
    // SAFETY: The handle is an output of this call and is closed below on
    // every path that has one.
    if unsafe { WlanOpenHandle(2, None, &raw mut version, &raw mut handle) } != 0 {
        return Networks::default();
    }
    let mut result = Networks::default();
    if let Some(list) = interface_info(handle) {
        let guid = list[0].InterfaceGuid;
        result.connected = current_ssid(handle, &guid);
        result.list = available(handle, &guid);
    }
    // SAFETY: Opened above and not used afterwards.
    unsafe {
        let _ = WlanCloseHandle(handle, None);
    }
    result
}

/// Joins a network that already has a profile. Returns false when Windows
/// refused, which the caller answers by opening the Wi-Fi page.
#[must_use]
pub fn connect(profile: &str) -> bool {
    let mut handle = HANDLE::default();
    let mut version = 0u32;
    // SAFETY: As in `networks`.
    if unsafe { WlanOpenHandle(2, None, &raw mut version, &raw mut handle) } != 0 {
        return false;
    }
    let mut joined = false;
    if let Some(list) = interface_info(handle) {
        let guid = list[0].InterfaceGuid;
        let name: Vec<u16> = profile.encode_utf16().chain(std::iter::once(0)).collect();
        let parameters = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: WLAN_CONNECTION_MODE(0),
            strProfile: PCWSTR(name.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: DOT11_BSS_TYPE(1),
            dwFlags: 0,
        };
        // SAFETY: The GUID and profile string outlive the call; the parameter
        // block is a plain struct.
        joined = unsafe { WlanConnect(handle, &guid, &parameters, None) } == 0;
    }
    // SAFETY: Opened in this function.
    unsafe {
        let _ = WlanCloseHandle(handle, None);
    }
    joined
}

/// The interface list, freed with the WLAN allocator. Only the first interface
/// is used: the shell is a per-user desktop surface and a second adapter is
/// vanishingly rare.
fn interface_info(handle: HANDLE) -> Option<Vec<windows::Win32::NetworkManagement::WiFi::WLAN_INTERFACE_INFO>> {
    let mut raw: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    // SAFETY: The list is an output; it is copied out and freed here.
    unsafe {
        if WlanEnumInterfaces(handle, None, &raw mut raw) != 0 || raw.is_null() {
            return None;
        }
        let count = (*raw).dwNumberOfItems as usize;
        let list = std::slice::from_raw_parts((*raw).InterfaceInfo.as_ptr(), count).to_vec();
        WlanFreeMemory(raw.cast());
        Some(list)
    }
}

fn current_ssid(
    handle: HANDLE,
    guid: &GUID,
) -> Option<String> {
    use windows::Win32::NetworkManagement::WiFi::{
        WLAN_CONNECTION_ATTRIBUTES, wlan_intf_opcode_current_connection,
    };
    let mut size = 0u32;
    let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut kind = windows::Win32::NetworkManagement::WiFi::WLAN_OPCODE_VALUE_TYPE(0);
    // SAFETY: The opcode's buffer is allocated by the WLAN service and freed
    // with `WlanFreeMemory` right below.
    unsafe {
        if WlanQueryInterface(
            handle,
            guid,
            wlan_intf_opcode_current_connection,
            None,
            &raw mut size,
            &raw mut data,
            Some(&raw mut kind),
        ) != 0
            || data.is_null()
        {
            return None;
        }
        let attributes = &*(data.cast::<WLAN_CONNECTION_ATTRIBUTES>());
        let ssid = ssid_text(&attributes.wlanAssociationAttributes.dot11Ssid);
        WlanFreeMemory(data);
        Some(ssid)
    }
}

fn available(handle: HANDLE, guid: &GUID) -> Vec<Network> {
    let mut raw: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
    // SAFETY: Output list, copied out and freed here.
    unsafe {
        if WlanGetAvailableNetworkList(handle, guid, 0, None, &raw mut raw) != 0 || raw.is_null() {
            return Vec::new();
        }
        let count = (*raw).dwNumberOfItems as usize;
        let list = std::slice::from_raw_parts((*raw).Network.as_ptr(), count);
        let mut out: Vec<Network> = list.iter().filter_map(network_of).collect();
        WlanFreeMemory(raw.cast());
        // Strongest first, and the one we are on at the very top.
        out.sort_by(|a, b| b.quality.cmp(&a.quality));
        out.sort_by_key(|network| !network.connected);
        out.dedup_by(|a, b| a.ssid == b.ssid);
        out
    }
}

fn network_of(entry: &WLAN_AVAILABLE_NETWORK) -> Option<Network> {
    let ssid = ssid_text(&entry.dot11Ssid);
    if ssid.is_empty() {
        return None;
    }
    let connected = entry.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
    let has_profile = entry.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0;
    let profile = profile_name(&entry.strProfileName).filter(|name| !name.is_empty());
    Some(Network {
        ssid,
        quality: entry.wlanSignalQuality.min(100) as u8,
        secure: entry.bSecurityEnabled.as_bool(),
        connected,
        profile: has_profile.then_some(profile).flatten(),
    })
}

fn ssid_text(ssid: &windows::Win32::NetworkManagement::WiFi::DOT11_SSID) -> String {
    let bytes = &ssid.ucSSID[..(ssid.uSSIDLength as usize).min(ssid.ucSSID.len())];
    String::from_utf8_lossy(bytes).into_owned()
}

fn profile_name(raw: &[u16; 256]) -> Option<String> {
    let end = raw.iter().position(|unit| *unit == 0).unwrap_or(raw.len());
    Some(String::from_utf16_lossy(&raw[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_radio_that_is_disabled_is_not_off() {
        assert!(!RadioPower::Disabled.is_on());
        assert!(RadioPower::On.is_on());
        assert_ne!(RadioPower::Disabled, RadioPower::Off);
    }

    #[test]
    fn missing_radios_read_as_absent() {
        let radios = Radios::default();
        assert_eq!(radios.wifi, RadioPower::Absent);
        assert_eq!(radios.bluetooth, RadioPower::Absent);
    }

    #[test]
    fn profile_names_stop_at_the_nul() {
        let mut raw = [0u16; 256];
        for (slot, unit) in raw.iter_mut().zip("Casa 5G".encode_utf16()) {
            *slot = unit;
        }
        assert_eq!(profile_name(&raw).as_deref(), Some("Casa 5G"));
    }
}
