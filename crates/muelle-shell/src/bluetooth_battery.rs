//! Connected Bluetooth device states (and host battery on laptops only).
//!
//! Zero polling for Bluetooth: an asynchronous WinRT `DeviceWatcher` notifies
//! a coalescing worker thread when Bluetooth endpoints connect, disconnect, or
//! change properties, which re-reads PnP state and posts one message to the
//! UI window only when the snapshot actually changes.

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use windows::{
    Devices::Enumeration::{DeviceInformation, DeviceWatcher},
    Foundation::TypedEventHandler,
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA,
                SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
                SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
            },
            Properties::{
                DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
                DEVPROP_TYPE_UINT32, DEVPROPTYPE, DEVPKEY_Device_Class,
                DEVPKEY_Device_ContainerId, DEVPKEY_Device_FriendlyName, DEVPKEY_NAME,
            },
        },
        Foundation::{DEVPROPKEY, HWND, LPARAM, WPARAM},
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
            Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::{GUID, HSTRING},
};

/// `DEVPKEY_Bluetooth_Battery`: battery level percentage (0..=100, BYTE) exposed
/// by Windows on HFP / BLE Battery Service Bluetooth device nodes.
const DEVPKEY_BLUETOOTH_BATTERY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

/// `PKEY_Devices_BatteryPlusCharging` (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 3`):
/// Windows PnP charging indicator exposed by Bluetooth / HID battery drivers.
const DEVPKEY_BLUETOOTH_BATTERY_CHARGING: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 3,
};

/// `PKEY_Devices_BatteryLifeState` (`{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 4`):
/// secondary power/charging state byte/uint32 on newer Windows 11 Bluetooth stacks.
const DEVPKEY_BLUETOOTH_BATTERY_STATE: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 4,
};

/// `DEVPKEY_Device_IsConnected` (`{83DA6326-97A6-4088-9453-A1923F573B29} 15`).
const DEVPKEY_DEVICE_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83DA6326_97A6_4088_9453_A1923F573B29),
    pid: 15,
};

/// AQS filter for Classic Bluetooth and Bluetooth Low Energy endpoints.
const BLUETOOTH_AQS: &str = concat!(
    "System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" ",
    "OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\""
);

/// Debounce window so rapid bursts of PnP sub-node updates turn into one read.
const COALESCE_DELAY: Duration = Duration::from_millis(160);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeviceKind {
    Audio,
    Input,
    Wearable,
    Phone,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostBattery {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub battery: Option<u8>,
    pub charging: bool,
    pub connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub host: Option<HostBattery>,
    pub bluetooth: Vec<BluetoothDevice>,
}

/// Reads the host machine's battery status.
///
/// Returns `None` on desktop PCs (`BATTERY_FLAG_NO_BATTERY`, bit 128) or when no
/// system battery is reported, so desktop machines never show a host battery row.
#[must_use]
pub fn read_host_battery() -> Option<HostBattery> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is valid stack storage.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return None;
    }
    parse_system_power_status(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    )
}

#[must_use]
pub(crate) fn parse_system_power_status(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> Option<HostBattery> {
    // Bit 7 (128): NO_BATTERY; 255: unknown status.
    if (battery_flag & 128) != 0 || battery_flag == 255 {
        return None;
    }
    Some(HostBattery {
        percent: battery_life_percent.min(100),
        charging: ac_line_status == 1 || (battery_flag & 8) != 0,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawPnpNode {
    pub instance_id: String,
    pub name: String,
    pub class_name: String,
    pub container_id: Option<u128>,
    pub connected: bool,
    pub battery: Option<u8>,
    pub charging: bool,
}

fn is_primary_bluetooth_device(instance_id: &str) -> bool {
    let upper = instance_id.to_ascii_uppercase();
    upper.starts_with("BTHENUM\\DEV_") || upper.starts_with("BTHLE\\DEV_")
}

fn infer_kind(name: &str, classes: &[String]) -> DeviceKind {
    let lower_name = name.to_ascii_lowercase();
    let has_class = |needle: &str| {
        classes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(needle) || c.to_ascii_lowercase().contains(needle))
    };
    if has_class("audioendpoint")
        || has_class("media")
        || [
            "airpods",
            "buds",
            "headset",
            "headphone",
            "earphone",
            "speaker",
            "wh-",
            "wf-",
            "qc",
            "hd",
            "beats",
            "耳机",
            "音箱",
        ]
        .iter()
        .any(|kw| lower_name.contains(kw))
    {
        return DeviceKind::Audio;
    }
    if has_class("keyboard")
        || has_class("mouse")
        || has_class("hidclass")
        || has_class("xbox")
        || [
            "mouse",
            "keyboard",
            "keychron",
            "mx ",
            "trackpad",
            "controller",
            "gamepad",
            "鼠标",
            "键盘",
            "手柄",
        ]
        .iter()
        .any(|kw| lower_name.contains(kw))
    {
        return DeviceKind::Input;
    }
    if ["watch", "band", "手环", "手表"]
        .iter()
        .any(|kw| lower_name.contains(kw))
    {
        return DeviceKind::Wearable;
    }
    if ["phone", "iphone", "mate", "pixel", "galaxy", "手机"]
        .iter()
        .any(|kw| lower_name.contains(kw))
    {
        return DeviceKind::Phone;
    }
    DeviceKind::Other
}

#[cfg(test)]
pub(crate) fn merge_pnp_nodes(nodes: &[RawPnpNode]) -> Vec<BluetoothDevice> {
    merge_pnp_nodes_filtered(nodes, true)
}

pub(crate) fn merge_pnp_nodes_filtered(
    nodes: &[RawPnpNode],
    only_connected: bool,
) -> Vec<BluetoothDevice> {
    let mut container_batteries: HashMap<u128, u8> = HashMap::new();
    let mut container_charging: HashMap<u128, bool> = HashMap::new();
    let mut container_classes: HashMap<u128, Vec<String>> = HashMap::new();
    let mut container_connected: HashMap<u128, bool> = HashMap::new();

    for node in nodes {
        let Some(cid) = node.container_id else {
            continue;
        };
        if let Some(level) = node.battery {
            container_batteries
                .entry(cid)
                .and_modify(|existing| *existing = (*existing).max(level))
                .or_insert(level);
        }
        if node.charging {
            container_charging.insert(cid, true);
        }
        if node.connected {
            container_connected.insert(cid, true);
        }
        if !node.class_name.is_empty() {
            container_classes
                .entry(cid)
                .or_default()
                .push(node.class_name.clone());
        }
    }

    let mut seen_containers = HashSet::new();
    let mut seen_names = HashSet::new();
    let mut devices = Vec::new();

    for node in nodes {
        if !is_primary_bluetooth_device(&node.instance_id) {
            continue;
        }
        let connected = node.connected
            || node
                .container_id
                .and_then(|cid| container_connected.get(&cid).copied())
                .unwrap_or(false);
        if only_connected && !connected {
            continue;
        }
        if let Some(cid) = node.container_id
            && !seen_containers.insert(cid)
        {
            continue;
        }
        let name = node.name.trim();
        if name.is_empty() {
            continue;
        }
        let name_key = name.to_ascii_lowercase();
        if !seen_names.insert(name_key) {
            continue;
        }
        let battery = if connected {
            node.battery
                .or_else(|| node.container_id.and_then(|cid| container_batteries.get(&cid).copied()))
        } else {
            None
        };
        let charging = connected
            && (node.charging
                || node
                    .container_id
                    .and_then(|cid| container_charging.get(&cid).copied())
                    .unwrap_or(false));
        let classes = node
            .container_id
            .and_then(|cid| container_classes.get(&cid).map(Vec::as_slice))
            .unwrap_or(&[]);
        let kind = infer_kind(name, classes);
        devices.push(BluetoothDevice {
            id: node.instance_id.clone(),
            name: name.to_owned(),
            kind,
            battery,
            charging,
            connected,
        });
    }

    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.battery.is_some().cmp(&a.battery.is_some()))
            .then_with(|| a.name.cmp(&b.name))
    });
    devices
}

/// Enumerates currently connected Bluetooth devices and resolves their battery
/// and charging states across sibling PnP nodes sharing the same `ContainerId`.
#[must_use]
pub fn read_connected_bluetooth() -> Vec<BluetoothDevice> {
    let nodes = read_pnp_nodes(true);
    merge_pnp_nodes_filtered(&nodes, true)
}

/// Enumerates ALL paired Bluetooth devices (connected pinned first, followed by
/// disconnected paired devices) for the macOS-style Control Center Bluetooth sheet.
#[must_use]
pub fn read_all_paired_bluetooth() -> Vec<BluetoothDevice> {
    let nodes = read_pnp_nodes(false);
    merge_pnp_nodes_filtered(&nodes, false)
}

fn read_pnp_nodes(only_present: bool) -> Vec<RawPnpNode> {
    let flags = if only_present {
        DIGCF_ALLCLASSES | DIGCF_PRESENT
    } else {
        DIGCF_ALLCLASSES
    };
    // SAFETY: Standard SetupAPI enumeration over PnP devices; the handle is
    // freed unconditionally before returning.
    let Ok(dev_info) = (unsafe { SetupDiGetClassDevsW(None, None, None, flags) }) else {
        return Vec::new();
    };
    let _guard = DevInfoGuard(dev_info);

    let mut nodes = Vec::new();
    let mut index = 0u32;
    loop {
        let mut info = SP_DEVINFO_DATA {
            cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `dev_info` is valid for the duration of the loop.
        if unsafe { SetupDiEnumDeviceInfo(dev_info, index, &mut info) }.is_err() {
            break;
        }
        index += 1;

        let Some(instance_id) = device_instance_id(dev_info, &info) else {
            continue;
        };
        let is_bt = instance_id.to_ascii_uppercase().contains("BTH");
        let is_primary = is_bt && is_primary_bluetooth_device(&instance_id);
        let battery = property_battery(dev_info, &info);
        let charging = property_charging(dev_info, &info);
        let container_id = property_guid(dev_info, &info, &DEVPKEY_Device_ContainerId);
        // Only collect nodes that are Bluetooth-related, carry a battery reading,
        // or share a container that might classify a Bluetooth device.
        if !is_bt && battery.is_none() && !charging && container_id.is_none() {
            continue;
        }
        let connected = property_bool(dev_info, &info, &DEVPKEY_DEVICE_IS_CONNECTED).unwrap_or(false);
        if !is_primary && !is_bt && battery.is_none() && !charging && !connected {
            continue;
        }
        let class_name = property_string(dev_info, &info, &DEVPKEY_Device_Class).unwrap_or_default();
        let name = if is_primary {
            property_string(dev_info, &info, &DEVPKEY_Device_FriendlyName)
                .or_else(|| property_string(dev_info, &info, &DEVPKEY_NAME))
                .unwrap_or_default()
        } else {
            String::new()
        };
        nodes.push(RawPnpNode {
            instance_id,
            name,
            class_name,
            container_id,
            connected,
            battery,
            charging,
        });
    }
    nodes
}

struct DevInfoGuard(HDEVINFO);
impl Drop for DevInfoGuard {
    fn drop(&mut self) {
        // SAFETY: Valid HDEVINFO returned by `SetupDiGetClassDevsW`.
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn device_instance_id(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut required = 0u32;
    // SAFETY: Buffer size matches `buf.len()`.
    unsafe {
        SetupDiGetDeviceInstanceIdW(dev_info, info, Some(&mut buf), Some(&mut required)).ok()?;
    }
    let len = buf.iter().position(|&ch| ch == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn property_raw(
    dev_info: HDEVINFO,
    info: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut prop_type = DEVPROPTYPE::default();
    let mut required = 0u32;
    // SAFETY: Query required size first with `None` buffer.
    unsafe {
        let _ = SetupDiGetDevicePropertyW(dev_info, info, key, &mut prop_type, None, Some(&mut required), 0);
    }
    if required == 0 || required > 4096 {
        return None;
    }
    let mut buf = vec![0u8; required as usize];
    // SAFETY: `buf` matches `required` byte count.
    unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            info,
            key,
            &mut prop_type,
            Some(&mut buf),
            Some(&mut required),
            0,
        )
        .ok()?;
    }
    buf.truncate(required as usize);
    Some((prop_type, buf))
}

fn property_battery(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA) -> Option<u8> {
    let (ty, buf) = property_raw(dev_info, info, &DEVPKEY_BLUETOOTH_BATTERY)?;
    if ty == DEVPROP_TYPE_BYTE && !buf.is_empty() {
        Some(buf[0].min(100))
    } else if ty == DEVPROP_TYPE_UINT32 && buf.len() >= 4 {
        let val = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        Some(val.min(100) as u8)
    } else {
        None
    }
}

fn property_charging(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA) -> bool {
    if let Some((ty, buf)) = property_raw(dev_info, info, &DEVPKEY_BLUETOOTH_BATTERY_CHARGING) {
        if (ty == DEVPROP_TYPE_BOOLEAN || ty == DEVPROP_TYPE_BYTE) && !buf.is_empty() {
            if buf[0] != 0 {
                return true;
            }
        } else if ty == DEVPROP_TYPE_UINT32 && buf.len() >= 4 {
            let val = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            if val != 0 {
                return true;
            }
        }
    }
    if let Some((ty, buf)) = property_raw(dev_info, info, &DEVPKEY_BLUETOOTH_BATTERY_STATE) {
        if ty == DEVPROP_TYPE_BYTE && !buf.is_empty() {
            // Bit 0 or value 1/2 indicates active charging on Windows BT/HID drivers.
            if (buf[0] & 0x01) != 0 {
                return true;
            }
        } else if ty == DEVPROP_TYPE_UINT32 && buf.len() >= 4 {
            let val = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
            if (val & 0x01) != 0 {
                return true;
            }
        }
    }
    false
}

fn property_bool(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<bool> {
    let (ty, buf) = property_raw(dev_info, info, key)?;
    (ty == DEVPROP_TYPE_BOOLEAN && !buf.is_empty()).then_some(buf[0] != 0)
}

fn property_guid(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u128> {
    let (ty, buf) = property_raw(dev_info, info, key)?;
    if ty == DEVPROP_TYPE_GUID && buf.len() == 16 {
        let bytes: [u8; 16] = buf.try_into().ok()?;
        Some(u128::from_le_bytes(bytes))
    } else {
        None
    }
}

fn property_string(dev_info: HDEVINFO, info: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = property_raw(dev_info, info, key)?;
    if ty != DEVPROP_TYPE_STRING || buf.len() < 2 {
        return None;
    }
    let words: Vec<u16> = buf
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .take_while(|&w| w != 0)
        .collect();
    let s = String::from_utf16_lossy(&words);
    (!s.is_empty()).then_some(s)
}

enum Signal {
    Initial,
    Refresh,
    Quit,
}

struct WatcherRegistration {
    watcher: DeviceWatcher,
    added: Option<i64>,
    updated: Option<i64>,
    removed: Option<i64>,
}

impl Drop for WatcherRegistration {
    fn drop(&mut self) {
        if let Some(tok) = self.added.take() {
            let _ = self.watcher.RemoveAdded(tok);
        }
        if let Some(tok) = self.updated.take() {
            let _ = self.watcher.RemoveUpdated(tok);
        }
        if let Some(tok) = self.removed.take() {
            let _ = self.watcher.RemoveRemoved(tok);
        }
        let _ = self.watcher.Stop();
    }
}

/// Watches Bluetooth connect/disconnect/battery events via WinRT `DeviceWatcher`
/// without polling and posts `message` to `window` when the list changes.
pub struct Watch {
    state: Arc<Mutex<Vec<BluetoothDevice>>>,
    paired: Arc<Mutex<Vec<BluetoothDevice>>>,
    stop: Arc<AtomicBool>,
    signal: Sender<Signal>,
    watcher: Option<WatcherRegistration>,
    worker: Option<JoinHandle<()>>,
}

impl Watch {
    #[must_use]
    pub fn start(window: HWND, message: u32) -> Option<Self> {
        let hwnd = window.0 as isize;
        // Never block the UI thread with synchronous SetupAPI PnP enumeration;
        // the worker runs the initial scan immediately and notifies the window.
        let state = Arc::new(Mutex::new(Vec::new()));
        let paired = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel::<Signal>();

        let state_bg = Arc::clone(&state);
        let paired_bg = Arc::clone(&paired);
        let stop_bg = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("winova-bt-battery".into())
            .spawn(move || {
                // SAFETY: Worker owns its COM MTA apartment.
                let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                while let Ok(sig) = rx.recv() {
                    if matches!(sig, Signal::Quit) || stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let immediate = matches!(sig, Signal::Initial);
                    if !immediate {
                        // Coalesce rapid PnP/AEP bursts before scanning.
                        thread::sleep(COALESCE_DELAY);
                    }
                    let mut quit = false;
                    while let Ok(extra) = rx.try_recv() {
                        if matches!(extra, Signal::Quit) {
                            quit = true;
                        }
                    }
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let all = read_all_paired_bluetooth();
                    let next: Vec<BluetoothDevice> =
                        all.iter().filter(|d| d.connected).cloned().collect();
                    let mut changed = false;
                    if let Ok(mut guard) = state_bg.lock()
                        && *guard != next
                    {
                        *guard = next;
                        changed = true;
                    }
                    if let Ok(mut guard) = paired_bg.lock()
                        && *guard != all
                    {
                        *guard = all;
                        changed = true;
                    }
                    if changed && hwnd != 0 {
                        // SAFETY: Notification carries no pointers; target ignores if closed.
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(hwnd as *mut c_void)),
                                message,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    if quit {
                        break;
                    }
                }
                if com.is_ok() {
                    // SAFETY: Balances `CoInitializeEx`.
                    unsafe { CoUninitialize() };
                }
            })
            .ok()?;

        let watcher = start_device_watcher(&tx);
        let _ = tx.send(Signal::Initial);
        if watcher.is_none() {
            // Without an active DeviceWatcher, let the worker complete its
            // initial snapshot and exit rather than sitting idle forever.
            let _ = tx.send(Signal::Quit);
        }
        Some(Self {
            state,
            paired,
            stop,
            signal: tx,
            watcher,
            worker: Some(worker),
        })
    }

    #[must_use]
    pub fn devices(&self) -> Vec<BluetoothDevice> {
        self.state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Returns all paired Bluetooth devices (connected first, then offline paired).
    #[must_use]
    pub fn paired_devices(&self) -> Vec<BluetoothDevice> {
        self.paired
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Requests an asynchronous refresh (non-blocking).
    pub fn request_refresh(&self) {
        let _ = self.signal.send(Signal::Refresh);
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Dropping `WatcherRegistration` revokes WinRT event tokens and stops the watcher.
        self.watcher = None;
        let _ = self.signal.send(Signal::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn start_device_watcher(tx: &Sender<Signal>) -> Option<WatcherRegistration> {
    let aqs = HSTRING::from(BLUETOOTH_AQS);
    let watcher = DeviceInformation::CreateWatcherAqsFilter(&aqs).ok()?;
    let tx_add = tx.clone();
    let added = watcher
        .Added(&TypedEventHandler::new(move |_, _| {
            let _ = tx_add.send(Signal::Refresh);
            Ok(())
        }))
        .ok();
    let tx_upd = tx.clone();
    let updated = watcher
        .Updated(&TypedEventHandler::new(move |_, _| {
            let _ = tx_upd.send(Signal::Refresh);
            Ok(())
        }))
        .ok();
    let tx_rem = tx.clone();
    let removed = watcher
        .Removed(&TypedEventHandler::new(move |_, _| {
            let _ = tx_rem.send(Signal::Refresh);
            Ok(())
        }))
        .ok();
    let reg = WatcherRegistration {
        watcher,
        added,
        updated,
        removed,
    };
    reg.watcher.Start().ok()?;
    Some(reg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_pc_with_no_battery_returns_none() {
        assert_eq!(parse_system_power_status(1, 128, 255), None);
        assert_eq!(parse_system_power_status(1, 128, 100), None);
        assert_eq!(parse_system_power_status(255, 255, 255), None);
    }

    #[test]
    fn laptop_battery_parses_percentage_and_charging_state() {
        assert_eq!(
            parse_system_power_status(1, 9, 84),
            Some(HostBattery {
                percent: 84,
                charging: true
            })
        );
        assert_eq!(
            parse_system_power_status(0, 1, 42),
            Some(HostBattery {
                percent: 42,
                charging: false
            })
        );
    }

    #[test]
    fn merges_connected_bluetooth_device_with_child_node_battery() {
        let nodes = vec![
            // Disconnected headset should be ignored.
            RawPnpNode {
                instance_id: r"BTHENUM\DEV_111111111111\8&1&0&BLUETOOTHDEVICE_111111111111".into(),
                name: "Old Headset".into(),
                class_name: "Bluetooth".into(),
                container_id: Some(1),
                connected: false,
                battery: Some(90),
                charging: false,
            },
            // Connected AirPods main device without direct battery key on DEV_ node.
            RawPnpNode {
                instance_id: r"BTHENUM\DEV_222222222222\8&1&0&BLUETOOTHDEVICE_222222222222".into(),
                name: "AirPods Pro".into(),
                class_name: "Bluetooth".into(),
                container_id: Some(2),
                connected: true,
                battery: None,
                charging: false,
            },
            // HFP child node in the same ContainerId holding DEVPKEY_Bluetooth_Battery.
            RawPnpNode {
                instance_id: r"BTHHFENUM\BTHHFPAUDIO\9&ABC&0&1".into(),
                name: String::new(),
                class_name: "MEDIA".into(),
                container_id: Some(2),
                connected: true,
                battery: Some(75),
                charging: true,
            },
            // Service profile node should not duplicate the primary device.
            RawPnpNode {
                instance_id: r"BTHENUM\{0000110C-0000-1000-8000-00805F9B34FB}\8&1&0&222222222222".into(),
                name: "AirPods Pro Avrcp".into(),
                class_name: "Bluetooth".into(),
                container_id: Some(2),
                connected: true,
                battery: None,
                charging: false,
            },
            // Connected BLE mouse without battery exposed.
            RawPnpNode {
                instance_id: r"BTHLE\DEV_333333333333\8&1&0&DEV_333333333333".into(),
                name: "MX Master 3S".into(),
                class_name: "Bluetooth".into(),
                container_id: Some(3),
                connected: true,
                battery: None,
                charging: false,
            },
        ];
        let devices = merge_pnp_nodes(&nodes);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "AirPods Pro");
        assert_eq!(devices[0].battery, Some(75));
        assert!(devices[0].charging);
        assert_eq!(devices[0].kind, DeviceKind::Audio);
        assert_eq!(devices[1].name, "MX Master 3S");
        assert_eq!(devices[1].battery, None);
        assert!(!devices[1].charging);
        assert_eq!(devices[1].kind, DeviceKind::Input);
    }
}
