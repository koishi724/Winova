//! Phase 0 read-only hardware probe for Winova native Bluetooth interop (`winova-bt`).
//! Tests on this Windows 11 machine (unpackaged Win32 exe):
//! 1. Paired Classic Bluetooth devices & WinRT RFCOMM services (HFP 0x111F, MAP 0x1132, PBAP 0x112F)
//! 2. WinRT `RfcommDeviceService::RequestAccessAsync` + `StreamSocket` feasibility
//! 3. Win32 Winsock `AF_BTH` (`BTHPROTO_RFCOMM`) direct connect to HFP 0x111F & MAP 0x1132
//! 4. WinRT `PhoneLineTransportDevice` unpackaged access check
//! 5. Paired BLE devices & `GattDeviceService` enumeration (ANCS 7905F431 readiness)

use std::mem::size_of;

use windows::{
    ApplicationModel::Calls::PhoneLineTransportDevice,
    Devices::{
        Bluetooth::{
            BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice,
            Rfcomm::{RfcommDeviceService, RfcommServiceId},
        },
        Enumeration::DeviceInformation,
    },
    Networking::Sockets::{SocketProtectionLevel, StreamSocket},
    Win32::{
        Devices::Bluetooth::SOCKADDR_BTH,
        Networking::WinSock::{
            SOCK_STREAM as WINSOCK_STREAM, WSACleanup, WSADATA, WSAGetLastError, WSAStartup,
            closesocket, connect, socket,
        },
    },
    core::GUID,
};

const AF_BTH: i32 = 32;
const BTHPROTO_RFCOMM: i32 = 3;

const UUID_HFP_AG: GUID = GUID::from_u128(0x0000111f_0000_1000_8000_00805f9b34fb);
const UUID_MAP_MAS: GUID = GUID::from_u128(0x00001132_0000_1000_8000_00805f9b34fb);
const UUID_PBAP_PSE: GUID = GUID::from_u128(0x0000112f_0000_1000_8000_00805f9b34fb);
const UUID_ANCS: GUID = GUID::from_u128(0x7905f431_b5ce_4e99_a40f_4b1e122d00d0);

fn main() {
    println!("=== Winova Phase 0 Bluetooth Probe (unpackaged Win32) ===");

    probe_phone_line_transport();
    let paired_addrs = probe_classic_rfcomm();
    probe_winsock_bth(&paired_addrs);
    probe_ble_gatt();
}

fn probe_phone_line_transport() {
    println!("\n[1] WinRT PhoneLineTransportDevice (unpackaged check)");
    match PhoneLineTransportDevice::GetDeviceSelector() {
        Ok(sel) => {
            println!("  Selector: {sel}");
            match DeviceInformation::FindAllAsyncAqsFilter(&sel).and_then(|op| op.join()) {
                Ok(list) => {
                    let count = list.Size().unwrap_or(0);
                    println!("  Found {count} PhoneLineTransportDevice(s)");
                    for i in 0..count {
                        if let Ok(di) = list.GetAt(i) {
                            let id = di.Id().unwrap_or_default();
                            let name = di.Name().unwrap_or_default();
                            println!("  - {name} | id={id}");
                            match PhoneLineTransportDevice::FromId(&id) {
                                Ok(dev) => {
                                    let acc = dev
                                        .RequestAccessAsync()
                                        .and_then(|op| op.join())
                                        .map(|s| format!("{s:?}"))
                                        .unwrap_or_else(|e| format!("ERR {e:?}"));
                                    let reg = dev.IsRegistered();
                                    println!("    RequestAccessAsync={acc}, IsRegistered={reg:?}");
                                }
                                Err(e) => println!("    FromId ERR: {e:?}"),
                            }
                        }
                    }
                }
                Err(e) => println!("  FindAllAsync ERR: {e:?}"),
            }
        }
        Err(e) => println!("  GetDeviceSelector ERR: {e:?}"),
    }
}

fn probe_classic_rfcomm() -> Vec<(String, u64)> {
    println!("\n[2] WinRT Classic Bluetooth & RFCOMM Services (HFP 0x111F / MAP 0x1132 / PBAP 0x112F)");
    let mut addrs = Vec::new();
    let Ok(sel) = BluetoothDevice::GetDeviceSelectorFromPairingState(true) else {
        println!("  GetDeviceSelectorFromPairingState failed");
        return addrs;
    };
    let Ok(list) = DeviceInformation::FindAllAsyncAqsFilter(&sel).and_then(|op| op.join()) else {
        println!("  FindAllAsync failed");
        return addrs;
    };
    let count = list.Size().unwrap_or(0);
    println!("  Paired Classic BT devices: {count}");
    for i in 0..count {
        let Ok(di) = list.GetAt(i) else { continue };
        let id = di.Id().unwrap_or_default();
        let Ok(dev) = BluetoothDevice::FromIdAsync(&id).and_then(|op| op.join()) else {
            continue;
        };
        let name = dev.Name().map(|h| h.to_string_lossy()).unwrap_or_default();
        let addr = dev.BluetoothAddress().unwrap_or(0);
        let status = dev.ConnectionStatus().ok();
        println!("  - {name} | addr={addr:012X} | status={status:?}");
        addrs.push((name, addr));

        for (label, uuid) in [
            ("HFP-AG (0x111F)", UUID_HFP_AG),
            ("MAP-MAS (0x1132)", UUID_MAP_MAS),
            ("PBAP-PSE (0x112F)", UUID_PBAP_PSE),
        ] {
            let Ok(svc_id) = RfcommServiceId::FromUuid(uuid) else {
                continue;
            };
            match dev
                .GetRfcommServicesForIdWithCacheModeAsync(&svc_id, BluetoothCacheMode::Cached)
                .and_then(|op| op.join())
            {
                Ok(res) => {
                    let err = res.Error().ok();
                    let svcs = res.Services().ok();
                    let n = svcs.as_ref().and_then(|s| s.Size().ok()).unwrap_or(0);
                    if n > 0 {
                        println!("    [{label}] error={err:?}, count={n}");
                        if let Some(svcs) = svcs
                            && let Ok(svc) = svcs.GetAt(0)
                        {
                            test_rfcomm_service(label, &svc);
                        }
                    }
                }
                Err(e) => println!("    [{label}] query ERR: {e:?}"),
            }
        }
    }
    addrs
}

fn test_rfcomm_service(label: &str, svc: &RfcommDeviceService) {
    let access = svc
        .RequestAccessAsync()
        .and_then(|op| op.join())
        .map(|a| format!("{a:?}"))
        .unwrap_or_else(|e| format!("ERR {e:?}"));
    let host = svc
        .ConnectionHostName()
        .and_then(|h| h.RawName())
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let service_name = svc
        .ConnectionServiceName()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    println!("      WinRT RequestAccess={access} host={host} ch={service_name}");

    // Try non-destructive StreamSocket connect (only reports error code; closes immediately).
    if let (Ok(sock), Ok(hn), Ok(sn)) = (
        StreamSocket::new(),
        svc.ConnectionHostName(),
        svc.ConnectionServiceName(),
    ) {
        let prot = svc
            .ProtectionLevel()
            .unwrap_or(SocketProtectionLevel::BluetoothEncryptionAllowNullAuthentication);
        match sock.ConnectWithProtectionLevelAsync(&hn, &sn, prot).and_then(|op| op.join()) {
            Ok(()) => {
                println!("      WinRT StreamSocket.ConnectAsync({label}) => SUCCESS!");
                let _ = sock.Close();
            }
            Err(e) => {
                println!("      WinRT StreamSocket.ConnectAsync({label}) => ERR {e:?}");
            }
        }
    }
}

fn probe_winsock_bth(addrs: &[(String, u64)]) {
    println!("\n[3] Win32 Winsock AF_BTH (BTHPROTO_RFCOMM) direct connect test");
    unsafe {
        let mut wsa = WSADATA::default();
        if WSAStartup(0x0202, &raw mut wsa) != 0 {
            println!("  WSAStartup failed");
            return;
        }
        for (name, addr) in addrs {
            if !name.contains("Mate") && !name.contains("Phone") && !name.contains("iPhone") {
                continue;
            }
            for (label, uuid) in [
                ("HFP-AG (0x111F)", UUID_HFP_AG),
                ("MAP-MAS (0x1132)", UUID_MAP_MAS),
            ] {
                let Ok(s) = socket(AF_BTH, WINSOCK_STREAM, BTHPROTO_RFCOMM) else {
                    println!("  [{name} {label}] socket() failed: {:?}", WSAGetLastError());
                    continue;
                };
                let sa = SOCKADDR_BTH {
                    addressFamily: AF_BTH as u16,
                    btAddr: *addr,
                    serviceClassId: uuid,
                    port: 0,
                };
                let rc = connect(s, (&raw const sa).cast(), size_of::<SOCKADDR_BTH>() as i32);
                if rc == 0 {
                    println!("  [{name} {label}] Winsock AF_BTH connect => SUCCESS!");
                } else {
                    let err = WSAGetLastError();
                    println!("  [{name} {label}] Winsock AF_BTH connect => WSA error {}", err.0);
                }
                let _ = closesocket(s);
            }
        }
        let _ = WSACleanup();
    }
}

fn probe_ble_gatt() {
    println!("\n[4] WinRT Paired BLE Devices & GATT ANCS check");
    let Ok(sel) = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true) else {
        println!("  BLE selector failed");
        return;
    };
    let Ok(list) = DeviceInformation::FindAllAsyncAqsFilter(&sel).and_then(|op| op.join()) else {
        println!("  BLE FindAllAsync failed");
        return;
    };
    let count = list.Size().unwrap_or(0);
    println!("  Paired BLE devices: {count}");
    for i in 0..count {
        let Ok(di) = list.GetAt(i) else { continue };
        let id = di.Id().unwrap_or_default();
        let Ok(dev) = BluetoothLEDevice::FromIdAsync(&id).and_then(|op| op.join()) else {
            continue;
        };
        let name = dev.Name().map(|h| h.to_string_lossy()).unwrap_or_default();
        let addr = dev.BluetoothAddress().unwrap_or(0);
        let status = dev.ConnectionStatus().ok();
        let ancs = dev
            .GetGattServicesForUuidWithCacheModeAsync(UUID_ANCS, BluetoothCacheMode::Cached)
            .and_then(|op| op.join())
            .ok()
            .and_then(|r| r.Services().ok())
            .and_then(|s| s.Size().ok())
            .unwrap_or(0);
        println!("  - {name} | addr={addr:012X} | status={status:?} | ANCS_services={ancs}");
    }
}
