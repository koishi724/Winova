//! iOS Apple Notification Center Service (ANCS) BLE GATT client.
//!
//! References:
//! - Apple ANCS specification (UUIDs, 8-byte Notification Source frame,
//!   CommandIDGetNotificationAttributes, CommandIDPerformNotificationAction,
//!   and Data Source TLV reassembly)
//! - `ianmarmour/ancs` (MIT) protocol reference
//! - `zheznanohana/nekolink` (MIT) Windows WinRT BLE GATT subscription flow

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context, anyhow};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattClientCharacteristicConfigurationDescriptorValue,
    GattCommunicationStatus, GattProtectionLevel, GattValueChangedEventArgs, GattWriteOption,
};
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
};
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows::core::{GUID, Ref};
use winova_island_ipc::{CallState, IslandEvent, ToastKind, copy_text_to_clipboard};
use winova_sms_otp::extract_otp;

/// Apple Notification Center Service primary GATT service UUID.
pub const UUID_ANCS_SERVICE: GUID = GUID::from_u128(0x7905f431_b5ce_4e99_a40f_4b1e122d00d0);
/// ANCS Notification Source characteristic UUID (notify).
pub const UUID_NOTIFICATION_SOURCE: GUID = GUID::from_u128(0x9fbf120d_6301_42d9_8c58_25e699a21dbd);
/// ANCS Control Point characteristic UUID (write with response).
pub const UUID_CONTROL_POINT: GUID = GUID::from_u128(0x69d1d8f3_45e1_49a8_9821_9bbdfdaad9d9);
/// ANCS Data Source characteristic UUID (notify).
pub const UUID_DATA_SOURCE: GUID = GUID::from_u128(0x22eac6e9_29d6_45df_9314_86c1aa790abb);

/// ANCS EventFlag bitmasks.
pub const FLAG_SILENT: u8 = 1 << 0;
pub const FLAG_IMPORTANT: u8 = 1 << 1;
pub const FLAG_PRE_EXISTING: u8 = 1 << 2;
pub const FLAG_POSITIVE_ACTION: u8 = 1 << 3;
pub const FLAG_NEGATIVE_ACTION: u8 = 1 << 4;

const CMD_GET_NOTIFICATION_ATTRIBUTES: u8 = 0;
const CMD_PERFORM_NOTIFICATION_ACTION: u8 = 2;

const ATTR_APP_IDENTIFIER: u8 = 0;
const ATTR_TITLE: u8 = 1;
const ATTR_SUBTITLE: u8 = 2;
const ATTR_MESSAGE: u8 = 3;

const ACTION_POSITIVE: u8 = 0;
const ACTION_NEGATIVE: u8 = 1;

const MAX_DATA_SOURCE_BUF: usize = 4096;
const DEFAULT_EXPECTED_ATTRS: usize = 4;

const TITLE_MAX_LEN: u16 = 64;
const SUBTITLE_MAX_LEN: u16 = 64;
const MESSAGE_MAX_LEN: u16 = 256;

/// ANCS Notification Source `EventID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AncsEventId {
    Added = 0,
    Modified = 1,
    Removed = 2,
}

impl AncsEventId {
    fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Added),
            1 => Some(Self::Modified),
            2 => Some(Self::Removed),
            _ => None,
        }
    }
}

/// ANCS Notification Source `CategoryID`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AncsCategoryId {
    Other = 0,
    IncomingCall = 1,
    MissedCall = 2,
    Voicemail = 3,
    Social = 4,
    Schedule = 5,
    Email = 6,
    News = 7,
    HealthAndFitness = 8,
    BusinessAndFinance = 9,
    Location = 10,
    Entertainment = 11,
}

impl AncsCategoryId {
    fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::IncomingCall,
            2 => Self::MissedCall,
            3 => Self::Voicemail,
            4 => Self::Social,
            5 => Self::Schedule,
            6 => Self::Email,
            7 => Self::News,
            8 => Self::HealthAndFitness,
            9 => Self::BusinessAndFinance,
            10 => Self::Location,
            11 => Self::Entertainment,
            _ => Self::Other,
        }
    }
}

/// Parsed 8-byte ANCS Notification Source event frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AncsNotificationEvent {
    pub event_id: AncsEventId,
    pub event_flags: u8,
    pub category_id: AncsCategoryId,
    pub category_count: u8,
    pub uid: u32,
}

/// Parses an 8-byte little-endian ANCS Notification Source frame:
/// `[event_id, event_flags, category_id, category_count, uid_le0..3]`.
#[must_use]
pub fn parse_notification_source(bytes: &[u8]) -> Option<AncsNotificationEvent> {
    if bytes.len() < 8 {
        return None;
    }
    let event_id = AncsEventId::from_u8(bytes[0])?;
    let event_flags = bytes[1];
    let category_id = AncsCategoryId::from_u8(bytes[2]);
    let category_count = bytes[3];
    let uid = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    Some(AncsNotificationEvent {
        event_id,
        event_flags,
        category_id,
        category_count,
        uid,
    })
}

/// Builds an ANCS `GetNotificationAttributes` command requesting:
/// - `AppIdentifier` (attr 0, no max length)
/// - `Title` (attr 1, max length 64)
/// - `Subtitle` (attr 2, max length 64)
/// - `Message` (attr 3, max length 256)
#[must_use]
pub fn build_get_notification_attributes_cmd(uid: u32) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(1 + 4 + 1 + 3 + 3 + 3);
    cmd.push(CMD_GET_NOTIFICATION_ATTRIBUTES);
    cmd.extend_from_slice(&uid.to_le_bytes());
    cmd.push(ATTR_APP_IDENTIFIER);
    cmd.push(ATTR_TITLE);
    cmd.extend_from_slice(&TITLE_MAX_LEN.to_le_bytes());
    cmd.push(ATTR_SUBTITLE);
    cmd.extend_from_slice(&SUBTITLE_MAX_LEN.to_le_bytes());
    cmd.push(ATTR_MESSAGE);
    cmd.extend_from_slice(&MESSAGE_MAX_LEN.to_le_bytes());
    cmd
}

/// Builds an ANCS `PerformNotificationAction` command.
/// `positive == true` sends ActionID `0` (Answer/Positive), `false` sends `1` (Decline/Dismiss).
#[must_use]
pub fn build_perform_action_cmd(uid: u32, positive: bool) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(6);
    cmd.push(CMD_PERFORM_NOTIFICATION_ACTION);
    cmd.extend_from_slice(&uid.to_le_bytes());
    cmd.push(if positive {
        ACTION_POSITIVE
    } else {
        ACTION_NEGATIVE
    });
    cmd
}

/// Reassembled ANCS notification attributes returned by the Data Source characteristic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AncsNotificationDetail {
    pub uid: u32,
    pub app_id: String,
    pub title: String,
    pub subtitle: String,
    pub message: String,
}

/// Stream accumulator that reassembles fragmented BLE GATT Data Source chunks
/// into complete [`AncsNotificationDetail`] records.
pub struct DataSourceAccumulator {
    buf: Vec<u8>,
    expected_attrs: usize,
}

impl Default for DataSourceAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl DataSourceAccumulator {
    /// Creates an accumulator expecting 4 attributes (`AppIdentifier`, `Title`,
    /// `Subtitle`, `Message`).
    #[must_use]
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            expected_attrs: DEFAULT_EXPECTED_ATTRS,
        }
    }

    /// Appends one BLE GATT Data Source notification chunk and returns a complete
    /// [`AncsNotificationDetail`] once all expected TLV attributes have arrived.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Option<AncsNotificationDetail> {
        if chunk.is_empty() {
            return None;
        }
        if self.buf.len().saturating_add(chunk.len()) > MAX_DATA_SOURCE_BUF {
            self.buf.clear();
            return None;
        }
        self.buf.extend_from_slice(chunk);

        if self.buf[0] != CMD_GET_NOTIFICATION_ATTRIBUTES {
            self.buf.clear();
            return None;
        }
        if self.buf.len() < 5 {
            return None;
        }

        let uid = u32::from_le_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]);
        let mut cursor = 5usize;
        let mut app_id = String::new();
        let mut title = String::new();
        let mut subtitle = String::new();
        let mut message = String::new();

        for _ in 0..self.expected_attrs {
            if cursor + 3 > self.buf.len() {
                return None;
            }
            let attr_id = self.buf[cursor];
            let attr_len = u16::from_le_bytes([self.buf[cursor + 1], self.buf[cursor + 2]]) as usize;
            let value_start = cursor + 3;
            let value_end = match value_start.checked_add(attr_len) {
                Some(end) => end,
                None => {
                    self.buf.clear();
                    return None;
                }
            };
            if value_end > self.buf.len() {
                return None;
            }
            let text = String::from_utf8_lossy(&self.buf[value_start..value_end]).into_owned();
            match attr_id {
                ATTR_APP_IDENTIFIER => app_id = text,
                ATTR_TITLE => title = text,
                ATTR_SUBTITLE => subtitle = text,
                ATTR_MESSAGE => message = text,
                _ => {}
            }
            cursor = value_end;
        }

        self.buf.drain(..cursor);
        Some(AncsNotificationDetail {
            uid,
            app_id,
            title,
            subtitle,
            message,
        })
    }
}

/// Maps common iOS bundle identifiers to concise display names.
#[must_use]
pub fn friendly_ios_app_name(app_id: &str) -> &str {
    match app_id {
        "com.apple.MobileSMS" => "信息",
        "com.apple.mobilephone" => "电话",
        "com.tencent.xin" => "微信",
        "com.tencent.mqq" => "QQ",
        "com.apple.mobilemail" => "邮件",
        "com.ss.iphone.ugc.Aweme" => "抖音",
        "com.alibaba.DingTalk" => "钉钉",
        "com.larksuite.Lark" => "飞书",
        _ => app_id.rsplit('.').next().unwrap_or(app_id),
    }
}

struct ActiveAncs {
    control_point: GattCharacteristic,
    active_call_uid: Option<u32>,
}

/// Thread-safe handle allowing the Dynamic Island to answer/reject calls or
/// dismiss notifications on the currently connected iPhone ANCS session.
#[derive(Clone, Default)]
pub struct AncsController {
    inner: Arc<Mutex<Option<ActiveAncs>>>,
}

impl AncsController {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sends a positive action (Answer) for the active incoming call, if any.
    pub fn answer_call(&self) -> bool {
        self.perform_active_call_action(true)
    }

    /// Sends a negative action (Decline) for the active incoming call, if any.
    pub fn reject_call(&self) -> bool {
        self.perform_active_call_action(false)
    }

    /// Sends a negative action (Dismiss) for a specific notification UID.
    pub fn dismiss_notification(&self, uid: u32) -> bool {
        let cp = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().map(|a| a.control_point.clone())
        };
        let Some(cp) = cp else {
            return false;
        };
        let cmd = build_perform_action_cmd(uid, false);
        write_characteristic(&cp, &cmd).is_ok()
    }

    fn perform_active_call_action(&self, positive: bool) -> bool {
        let target = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .and_then(|a| a.active_call_uid.map(|uid| (a.control_point.clone(), uid)))
        };
        let Some((cp, uid)) = target else {
            return false;
        };
        let cmd = build_perform_action_cmd(uid, positive);
        write_characteristic(&cp, &cmd).is_ok()
    }

    fn set_active(&self, control_point: GattCharacteristic) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(ActiveAncs {
            control_point,
            active_call_uid: None,
        });
    }

    fn set_active_call_uid(&self, uid: u32) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.as_mut() {
            active.active_call_uid = Some(uid);
        }
    }

    fn active_call_uid(&self) -> Option<u32> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().and_then(|a| a.active_call_uid)
    }

    fn clear_active_call_if(&self, uid: u32) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = guard.as_mut()
            && active.active_call_uid == Some(uid)
        {
            active.active_call_uid = None;
            return true;
        }
        false
    }

    fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

/// Runs a blocking BLE ANCS session against a paired iPhone until `stop` is
/// raised or the Bluetooth LE device disconnects.
pub fn run_ancs_session(
    bt_addr: u64,
    sms_auto_copy: bool,
    controller: AncsController,
    stop: Arc<AtomicBool>,
    on_event: Arc<dyn Fn(IslandEvent) + Send + Sync>,
) -> anyhow::Result<()> {
    let device = BluetoothLEDevice::FromBluetoothAddressAsync(bt_addr)
        .context("BluetoothLEDevice::FromBluetoothAddressAsync failed")?
        .join()
        .context("Failed to open BluetoothLEDevice")?;

    let service_result = match device
        .GetGattServicesForUuidWithCacheModeAsync(UUID_ANCS_SERVICE, BluetoothCacheMode::Uncached)
        .and_then(|op| op.join())
    {
        Ok(res) if res.Status().ok() == Some(GattCommunicationStatus::Success) => res,
        _ => device
            .GetGattServicesForUuidWithCacheModeAsync(UUID_ANCS_SERVICE, BluetoothCacheMode::Cached)
            .context("GetGattServicesForUuidWithCacheModeAsync (cached) failed")?
            .join()
            .context("Failed to query ANCS GATT service")?,
    };

    if service_result.Status()? != GattCommunicationStatus::Success {
        return Err(anyhow!(
            "ANCS GATT service query returned {:?}",
            service_result.Status()?
        ));
    }
    let services = service_result.Services()?;
    if services.Size()? == 0 {
        return Err(anyhow!("ANCS GATT service not found on device"));
    }
    let ancs_service = services.GetAt(0)?;

    let notification_source = find_characteristic(&ancs_service, UUID_NOTIFICATION_SOURCE)
        .context("ANCS Notification Source characteristic missing")?;
    let control_point = find_characteristic(&ancs_service, UUID_CONTROL_POINT)
        .context("ANCS Control Point characteristic missing")?;
    let data_source = find_characteristic(&ancs_service, UUID_DATA_SOURCE)
        .context("ANCS Data Source characteristic missing")?;

    // Request encrypted link where supported (iOS requires bonding/encryption for ANCS).
    let _ = notification_source.SetProtectionLevel(GattProtectionLevel::EncryptionRequired);
    let _ = control_point.SetProtectionLevel(GattProtectionLevel::EncryptionRequired);
    let _ = data_source.SetProtectionLevel(GattProtectionLevel::EncryptionRequired);

    controller.set_active(control_point.clone());

    let accumulator = Arc::new(Mutex::new(DataSourceAccumulator::new()));
    let ds_controller = controller.clone();
    let ds_on_event = Arc::clone(&on_event);
    let ds_token = data_source.ValueChanged(&TypedEventHandler::<
        GattCharacteristic,
        GattValueChangedEventArgs,
    >::new(move |_sender: Ref<GattCharacteristic>, args: Ref<GattValueChangedEventArgs>| {
        if let Some(args) = args.as_ref()
            && let Ok(buf) = args.CharacteristicValue()
            && let Ok(bytes) = read_buffer_bytes(&buf)
        {
            let detail = {
                let mut acc = accumulator.lock().unwrap_or_else(|e| e.into_inner());
                acc.push_chunk(&bytes)
            };
            if let Some(detail) = detail {
                handle_ancs_detail(detail, sms_auto_copy, &ds_controller, &ds_on_event);
            }
        }
        Ok(())
    }))?;

    let ns_controller = controller.clone();
    let ns_on_event = Arc::clone(&on_event);
    let ns_control_point = control_point;
    let ns_token = notification_source.ValueChanged(&TypedEventHandler::<
        GattCharacteristic,
        GattValueChangedEventArgs,
    >::new(move |_sender: Ref<GattCharacteristic>, args: Ref<GattValueChangedEventArgs>| {
        if let Some(args) = args.as_ref()
            && let Ok(buf) = args.CharacteristicValue()
            && let Ok(bytes) = read_buffer_bytes(&buf)
            && let Some(ev) = parse_notification_source(&bytes)
        {
            handle_notification_source_event(ev, &ns_control_point, &ns_controller, &ns_on_event);
        }
        Ok(())
    }))?;

    // Per Apple ANCS guidelines, subscribe to Data Source FIRST, then Notification Source.
    let sub_result = (|| -> anyhow::Result<()> {
        let ds_status = data_source
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::Notify,
            )?
            .join()?;
        if ds_status != GattCommunicationStatus::Success {
            return Err(anyhow!(
                "Failed to subscribe to ANCS Data Source: {ds_status:?}"
            ));
        }

        let ns_status = notification_source
            .WriteClientCharacteristicConfigurationDescriptorAsync(
                GattClientCharacteristicConfigurationDescriptorValue::Notify,
            )?
            .join()?;
        if ns_status != GattCommunicationStatus::Success {
            return Err(anyhow!(
                "Failed to subscribe to ANCS Notification Source: {ns_status:?}"
            ));
        }
        Ok(())
    })();

    if let Err(err) = sub_result {
        let _ = data_source.RemoveValueChanged(ds_token);
        let _ = notification_source.RemoveValueChanged(ns_token);
        controller.clear();
        return Err(err);
    }

    while !stop.load(Ordering::Acquire) {
        if matches!(
            device.ConnectionStatus(),
            Ok(BluetoothConnectionStatus::Disconnected)
        ) {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }

    let _ = data_source.RemoveValueChanged(ds_token);
    let _ = notification_source.RemoveValueChanged(ns_token);
    controller.clear();
    Ok(())
}

fn find_characteristic(
    service: &windows::Devices::Bluetooth::GenericAttributeProfile::GattDeviceService,
    uuid: GUID,
) -> anyhow::Result<GattCharacteristic> {
    let res = match service
        .GetCharacteristicsForUuidWithCacheModeAsync(uuid, BluetoothCacheMode::Uncached)
        .and_then(|op| op.join())
    {
        Ok(r) if r.Status().ok() == Some(GattCommunicationStatus::Success) => r,
        _ => service
            .GetCharacteristicsForUuidWithCacheModeAsync(uuid, BluetoothCacheMode::Cached)?
            .join()?,
    };
    if res.Status()? != GattCommunicationStatus::Success {
        return Err(anyhow!(
            "Characteristic lookup returned {:?}",
            res.Status()?
        ));
    }
    let chars = res.Characteristics()?;
    if chars.Size()? == 0 {
        return Err(anyhow!("Characteristic not found"));
    }
    Ok(chars.GetAt(0)?)
}

fn read_buffer_bytes(buf: &IBuffer) -> anyhow::Result<Vec<u8>> {
    let reader = DataReader::FromBuffer(buf)?;
    let len = reader.UnconsumedBufferLength()? as usize;
    let mut out = vec![0u8; len];
    if len > 0 {
        reader.ReadBytes(&mut out)?;
    }
    Ok(out)
}

fn write_characteristic(cp: &GattCharacteristic, bytes: &[u8]) -> anyhow::Result<()> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    let buffer = writer.DetachBuffer()?;
    let status = cp
        .WriteValueWithOptionAsync(&buffer, GattWriteOption::WriteWithResponse)?
        .join()?;
    if status != GattCommunicationStatus::Success {
        return Err(anyhow!("GATT write returned {status:?}"));
    }
    Ok(())
}

fn handle_notification_source_event(
    ev: AncsNotificationEvent,
    control_point: &GattCharacteristic,
    controller: &AncsController,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync>,
) {
    if (ev.event_flags & FLAG_PRE_EXISTING) != 0 {
        return;
    }
    match ev.event_id {
        AncsEventId::Added => {
            if ev.category_id == AncsCategoryId::IncomingCall {
                controller.set_active_call_uid(ev.uid);
                on_event(IslandEvent::IncomingCall {
                    caller: "iPhone 来电".to_owned(),
                    number: String::new(),
                    state: CallState::Ringing,
                });
            }
            let cmd = build_get_notification_attributes_cmd(ev.uid);
            let _ = write_characteristic(control_point, &cmd);
        }
        AncsEventId::Removed => {
            if controller.clear_active_call_if(ev.uid) {
                on_event(IslandEvent::IncomingCall {
                    caller: String::new(),
                    number: String::new(),
                    state: CallState::Ended,
                });
            }
        }
        AncsEventId::Modified => {}
    }
}

fn handle_ancs_detail(
    detail: AncsNotificationDetail,
    sms_auto_copy: bool,
    controller: &AncsController,
    on_event: &Arc<dyn Fn(IslandEvent) + Send + Sync>,
) {
    if controller.active_call_uid() == Some(detail.uid) {
        let caller = if detail.title.trim().is_empty() {
            "iPhone 来电".to_owned()
        } else {
            detail.title
        };
        on_event(IslandEvent::IncomingCall {
            caller,
            number: detail.subtitle,
            state: CallState::Ringing,
        });
        return;
    }

    let combined = format!("{} {}", detail.title, detail.message);
    if let Some(otp) = extract_otp(&combined, Some(&detail.title)) {
        let auto_copied = if sms_auto_copy {
            copy_text_to_clipboard(&otp.code, true).is_ok()
        } else {
            false
        };
        on_event(IslandEvent::SmsOtp {
            sender: otp.sender,
            code: otp.code,
            preview: otp.preview,
            auto_copied,
        });
        return;
    }

    let app_name = friendly_ios_app_name(&detail.app_id);
    on_event(IslandEvent::Toast {
        kind: ToastKind::Info,
        title: format!("{app_name} · {}", detail.title),
        subtitle: detail.message,
        duration_ms: 5500,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_notification_source_8byte_frame() {
        let frame = [
            AncsEventId::Added as u8,
            FLAG_IMPORTANT | FLAG_POSITIVE_ACTION | FLAG_NEGATIVE_ACTION,
            AncsCategoryId::IncomingCall as u8,
            1,
            0x78,
            0x56,
            0x34,
            0x12,
        ];
        let parsed = parse_notification_source(&frame).unwrap();
        assert_eq!(parsed.event_id, AncsEventId::Added);
        assert_eq!(
            parsed.event_flags,
            FLAG_IMPORTANT | FLAG_POSITIVE_ACTION | FLAG_NEGATIVE_ACTION
        );
        assert_eq!(parsed.category_id, AncsCategoryId::IncomingCall);
        assert_eq!(parsed.category_count, 1);
        assert_eq!(parsed.uid, 0x1234_5678);

        assert!(parse_notification_source(&frame[..7]).is_none());
        let mut bad_event = frame;
        bad_event[0] = 9;
        assert!(parse_notification_source(&bad_event).is_none());
    }

    #[test]
    fn builds_get_attributes_and_perform_action_commands() {
        let get_cmd = build_get_notification_attributes_cmd(0x0403_0201);
        assert_eq!(
            get_cmd,
            vec![
                0, 0x01, 0x02, 0x03, 0x04, // cmd=0 + uid LE
                0, // AppIdentifier (no max len)
                1, 64, 0, // Title, max 64
                2, 64, 0, // Subtitle, max 64
                3, 0, 1, // Message, max 256
            ]
        );

        let answer = build_perform_action_cmd(0x0A0B_0C0D, true);
        assert_eq!(answer, vec![2, 0x0D, 0x0C, 0x0B, 0x0A, 0]);

        let reject = build_perform_action_cmd(0x0A0B_0C0D, false);
        assert_eq!(reject, vec![2, 0x0D, 0x0C, 0x0B, 0x0A, 1]);
    }

    #[test]
    fn reassembles_fragmented_data_source_packets_with_utf8() {
        let app_id = b"com.apple.MobileSMS";
        let title = "张三".as_bytes();
        let subtitle = "手机".as_bytes();
        let message = "【阿里云】您的验证码是482915，5分钟内有效。".as_bytes();

        let mut raw = Vec::new();
        raw.push(0u8);
        raw.extend_from_slice(&42u32.to_le_bytes());
        for (attr_id, bytes) in [
            (ATTR_APP_IDENTIFIER, app_id.as_slice()),
            (ATTR_TITLE, title),
            (ATTR_SUBTITLE, subtitle),
            (ATTR_MESSAGE, message),
        ] {
            raw.push(attr_id);
            raw.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            raw.extend_from_slice(bytes);
        }

        // Feed fragmented 7-byte chunks so multi-byte UTF-8 characters split across chunks.
        let mut acc = DataSourceAccumulator::new();
        let mut result = None;
        for chunk in raw.chunks(7) {
            if let Some(detail) = acc.push_chunk(chunk) {
                result = Some(detail);
            }
        }
        let detail = result.unwrap();
        assert_eq!(detail.uid, 42);
        assert_eq!(detail.app_id, "com.apple.MobileSMS");
        assert_eq!(detail.title, "张三");
        assert_eq!(detail.subtitle, "手机");
        assert_eq!(detail.message, "【阿里云】您的验证码是482915，5分钟内有效。");

        // Malformed command ID resets accumulator safely.
        assert!(acc.push_chunk(&[9, 1, 2, 3, 4]).is_none());
        assert!(acc.push_chunk(&raw).is_some());
    }

    #[test]
    fn friendly_ios_app_names_map_cleanly() {
        assert_eq!(friendly_ios_app_name("com.apple.MobileSMS"), "信息");
        assert_eq!(friendly_ios_app_name("com.apple.mobilephone"), "电话");
        assert_eq!(friendly_ios_app_name("com.tencent.xin"), "微信");
        assert_eq!(friendly_ios_app_name("com.tencent.mqq"), "QQ");
        assert_eq!(friendly_ios_app_name("com.apple.mobilemail"), "邮件");
        assert_eq!(friendly_ios_app_name("com.ss.iphone.ugc.Aweme"), "抖音");
        assert_eq!(friendly_ios_app_name("com.alibaba.DingTalk"), "钉钉");
        assert_eq!(friendly_ios_app_name("com.larksuite.Lark"), "飞书");
        assert_eq!(friendly_ios_app_name("com.example.CustomApp"), "CustomApp");
        assert_eq!(friendly_ios_app_name("PlainName"), "PlainName");
    }
}
