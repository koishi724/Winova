//! Paired Classic + BLE Bluetooth device discovery for `winova-bt.exe --list-devices`
//! and the Settings UI.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use windows::Devices::Bluetooth::GenericAttributeProfile::GattCommunicationStatus;
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
};
use windows::Devices::Enumeration::DeviceInformation;

use crate::ancs::UUID_ANCS_SERVICE;

const RFCOMM_UUID_HFP_AG: u16 = 0x111F;
const RFCOMM_UUID_MAP_MAS: u16 = 0x1132;
const RFCOMM_UUID_PBAP_PSE: u16 = 0x112F;

/// Metadata for a paired Classic or BLE Bluetooth device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedBtDevice {
    pub address: u64,
    pub address_hex: String,
    pub name: String,
    pub connected: bool,
    pub has_hfp: bool,
    pub has_map: bool,
    pub has_pbap: bool,
    pub has_ble: bool,
    pub has_ancs: bool,
}

impl PairedBtDevice {
    fn is_phone_capable(&self) -> bool {
        self.has_hfp || self.has_map || self.has_ancs
    }
}

/// Formats a 48-bit Bluetooth address as `AA:BB:CC:DD:EE:FF`.
#[must_use]
pub fn format_bt_address(addr: u64) -> String {
    let b = addr.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    )
}

/// Parses a Bluetooth address from `"02:11:22:33:44:55"`, `"021122334455"`,
/// or a decimal `u64` string.
#[must_use]
pub fn parse_bt_address(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(':') || trimmed.contains('-') {
        let hex: String = trimmed
            .chars()
            .filter(|c| *c != ':' && *c != '-')
            .collect();
        if hex.len() != 12 {
            return None;
        }
        return u64::from_str_radix(&hex, 16).ok();
    }
    if trimmed.len() == 12 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return u64::from_str_radix(trimmed, 16).ok();
    }
    trimmed.parse::<u64>().ok()
}

/// Enumerates paired Classic and BLE Bluetooth devices, merges by Bluetooth
/// address, queries cached profile capabilities, and sorts phone-capable
/// devices first.
#[must_use]
pub fn list_paired_devices() -> Vec<PairedBtDevice> {
    let mut by_addr: BTreeMap<u64, PairedBtDevice> = BTreeMap::new();

    if let Ok(selector) = BluetoothDevice::GetDeviceSelectorFromPairingState(true)
        && let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        && let Ok(infos) = op.join()
        && let Ok(count) = infos.Size()
    {
        for i in 0..count {
            let Ok(info) = infos.GetAt(i) else {
                continue;
            };
            let Ok(id) = info.Id() else {
                continue;
            };
            let Ok(op) = BluetoothDevice::FromIdAsync(&id) else {
                continue;
            };
            let Ok(dev) = op.join() else {
                continue;
            };
            let Ok(address) = dev.BluetoothAddress() else {
                continue;
            };
            let name = dev
                .Name()
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| info.Name().ok().map(|s| s.to_string()))
                .unwrap_or_else(|| format_bt_address(address));
            let connected = dev.ConnectionStatus().ok()
                == Some(BluetoothConnectionStatus::Connected);

            let (mut has_hfp, mut has_map, mut has_pbap) = (false, false, false);
            if let Ok(rf_op) = dev.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Cached)
                && let Ok(rf_res) = rf_op.join()
                && let Ok(services) = rf_res.Services()
                && let Ok(svc_count) = services.Size()
            {
                for j in 0..svc_count {
                    if let Ok(svc) = services.GetAt(j)
                        && let Ok(svc_id) = svc.ServiceId()
                        && let Ok(uuid) = svc_id.Uuid()
                    {
                        let short = (uuid.data1 & 0xFFFF) as u16;
                        match short {
                            RFCOMM_UUID_HFP_AG => has_hfp = true,
                            RFCOMM_UUID_MAP_MAS => has_map = true,
                            RFCOMM_UUID_PBAP_PSE => has_pbap = true,
                            _ => {}
                        }
                    }
                }
            }

            let entry = by_addr.entry(address).or_insert_with(|| PairedBtDevice {
                address,
                address_hex: format_bt_address(address),
                name: name.clone(),
                connected: false,
                has_hfp: false,
                has_map: false,
                has_pbap: false,
                has_ble: false,
                has_ancs: false,
            });
            if entry.name.is_empty() || entry.name == entry.address_hex {
                entry.name = name;
            }
            entry.connected |= connected;
            entry.has_hfp |= has_hfp;
            entry.has_map |= has_map;
            entry.has_pbap |= has_pbap;
        }
    }

    if let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        && let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        && let Ok(infos) = op.join()
        && let Ok(count) = infos.Size()
    {
        for i in 0..count {
            let Ok(info) = infos.GetAt(i) else {
                continue;
            };
            let Ok(id) = info.Id() else {
                continue;
            };
            let Ok(op) = BluetoothLEDevice::FromIdAsync(&id) else {
                continue;
            };
            let Ok(dev) = op.join() else {
                continue;
            };
            let Ok(address) = dev.BluetoothAddress() else {
                continue;
            };
            let name = dev
                .Name()
                .ok()
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
                .or_else(|| info.Name().ok().map(|s| s.to_string()))
                .unwrap_or_else(|| format_bt_address(address));
            let connected = dev.ConnectionStatus().ok()
                == Some(BluetoothConnectionStatus::Connected);

            let has_ancs = dev
                .GetGattServicesForUuidWithCacheModeAsync(
                    UUID_ANCS_SERVICE,
                    BluetoothCacheMode::Cached,
                )
                .ok()
                .and_then(|op| op.join().ok())
                .is_some_and(|res| {
                    res.Status().ok() == Some(GattCommunicationStatus::Success)
                        && res
                            .Services()
                            .ok()
                            .and_then(|svcs| svcs.Size().ok())
                            .is_some_and(|n| n > 0)
                });

            let entry = by_addr.entry(address).or_insert_with(|| PairedBtDevice {
                address,
                address_hex: format_bt_address(address),
                name: name.clone(),
                connected: false,
                has_hfp: false,
                has_map: false,
                has_pbap: false,
                has_ble: false,
                has_ancs: false,
            });
            if entry.name.is_empty() || entry.name == entry.address_hex {
                entry.name = name;
            }
            entry.connected |= connected;
            entry.has_ble = true;
            entry.has_ancs |= has_ancs;
        }
    }

    let mut devices: Vec<PairedBtDevice> = by_addr.into_values().collect();
    sort_paired_devices(&mut devices);
    devices
}

fn sort_paired_devices(devices: &mut [PairedBtDevice]) {
    devices.sort_by(|a, b| {
        b.is_phone_capable()
            .cmp(&a.is_phone_capable())
            .then_with(|| b.connected.cmp(&a.connected))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_parses_bt_addresses() {
        let addr = 0x02_11_22_33_44_55u64;
        assert_eq!(format_bt_address(addr), "02:11:22:33:44:55");
        assert_eq!(parse_bt_address("02:11:22:33:44:55"), Some(addr));
        assert_eq!(parse_bt_address("02-11-22-33-44-55"), Some(addr));
        assert_eq!(parse_bt_address("021122334455"), Some(addr));
        assert_eq!(parse_bt_address(&addr.to_string()), Some(addr));
        assert_eq!(parse_bt_address(""), None);
        assert_eq!(parse_bt_address("ZZ:ZZ:ZZ:ZZ:ZZ:ZZ"), None);
    }

    #[test]
    fn sorts_phone_capable_devices_first() {
        let mut list = vec![
            PairedBtDevice {
                address: 1,
                address_hex: format_bt_address(1),
                name: "Mouse".to_owned(),
                connected: true,
                has_hfp: false,
                has_map: false,
                has_pbap: false,
                has_ble: true,
                has_ancs: false,
            },
            PairedBtDevice {
                address: 2,
                address_hex: format_bt_address(2),
                name: "iPhone".to_owned(),
                connected: false,
                has_hfp: false,
                has_map: false,
                has_pbap: false,
                has_ble: true,
                has_ancs: true,
            },
            PairedBtDevice {
                address: 3,
                address_hex: format_bt_address(3),
                name: "Android Phone".to_owned(),
                connected: true,
                has_hfp: true,
                has_map: true,
                has_pbap: false,
                has_ble: false,
                has_ancs: false,
            },
            PairedBtDevice {
                address: 4,
                address_hex: format_bt_address(4),
                name: "Keyboard".to_owned(),
                connected: false,
                has_hfp: false,
                has_map: false,
                has_pbap: false,
                has_ble: true,
                has_ancs: false,
            },
        ];

        sort_paired_devices(&mut list);
        let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, vec!["Android Phone", "iPhone", "Mouse", "Keyboard"]);
    }
}
