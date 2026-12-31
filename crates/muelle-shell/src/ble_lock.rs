//! Event-driven Bluetooth LE proximity auto-lock powered by WinRT
//! `BluetoothLEAdvertisementWatcher`.
//!
//! Zero background CPU / zero threads when `BleLockWatcher` is not started.
//! Uses exponential moving average (EMA, alpha = 0.35) smoothing on RSSI so a
//! single noisy packet never causes a false lock.

use std::collections::HashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Foundation::TypedEventHandler;

const EMA_ALPHA: f64 = 0.35;
const HYSTERESIS_DB: i16 = 4;
const COUNTDOWN_WINDOW_SECS: u32 = 5;

/// Discovered nearby Bluetooth LE device.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BleDevice {
    pub address: u64,
    pub address_hex: String,
    pub name: String,
    pub rssi: i16,
}

/// Formats a 48-bit Bluetooth MAC address as `AA:BB:CC:DD:EE:FF`.
#[must_use]
pub fn format_ble_address(addr: u64) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        (addr >> 40) & 0xFF,
        (addr >> 32) & 0xFF,
        (addr >> 24) & 0xFF,
        (addr >> 16) & 0xFF,
        (addr >> 8) & 0xFF,
        addr & 0xFF
    )
}

/// Performs a bounded passive/active BLE scan for `duration_ms` and returns
/// discovered devices sorted by strongest RSSI first.
#[must_use]
pub fn scan_nearby(duration_ms: u64) -> Vec<BleDevice> {
    let devices: Arc<Mutex<HashMap<u64, BleDevice>>> = Arc::new(Mutex::new(HashMap::new()));
    let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
        return Vec::new();
    };
    let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Active);

    let devices_cb = Arc::clone(&devices);
    let handler = TypedEventHandler::<
        BluetoothLEAdvertisementWatcher,
        BluetoothLEAdvertisementReceivedEventArgs,
    >::new(move |_, args| {
        let Some(args) = args.as_ref() else {
            return Ok(());
        };
        let address = args.BluetoothAddress().unwrap_or(0);
        let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
        let name = args
            .Advertisement()
            .ok()
            .and_then(|adv| adv.LocalName().ok())
            .map(|h| h.to_string_lossy())
            .unwrap_or_default();

        if let Ok(mut map) = devices_cb.lock() {
            map.entry(address)
                .and_modify(|d| {
                    if !name.is_empty() && d.name.is_empty() {
                        d.name = name.clone();
                    }
                    if rssi > d.rssi {
                        d.rssi = rssi;
                    }
                })
                .or_insert_with(|| BleDevice {
                    address,
                    address_hex: format_ble_address(address),
                    name,
                    rssi,
                });
        }
        Ok(())
    });

    let Ok(token) = watcher.Received(&handler) else {
        return Vec::new();
    };
    if watcher.Start().is_err() {
        let _ = watcher.RemoveReceived(token);
        return Vec::new();
    }

    thread::sleep(Duration::from_millis(duration_ms.clamp(200, 30_000)));
    let _ = watcher.Stop();
    let _ = watcher.RemoveReceived(token);

    let mut list: Vec<BleDevice> = devices
        .lock()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    list.sort_by(|a, b| b.rssi.cmp(&a.rssi).then_with(|| a.name.cmp(&b.name)));
    list
}

/// Action emitted by the pure [`ProximityStateMachine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProximityAction {
    None,
    /// `1..=5` seconds left before locking, or `0` to cancel/clear an active countdown.
    Countdown(u32),
    /// Trigger workstation lock now.
    Lock,
}

/// Pure, clock-injectable EMA + state machine for BLE proximity auto-lock.
#[derive(Clone, Debug)]
pub struct ProximityStateMachine {
    rssi_threshold: i16,
    away_seconds: u32,
    smoothed_rssi: Option<f64>,
    last_seen_near: Instant,
    countdown_active: bool,
    last_countdown_emitted: Option<u32>,
    locked_cooldown: bool,
    suppressed_until_return: bool,
}

impl ProximityStateMachine {
    #[must_use]
    pub fn new(rssi_threshold: i16, away_seconds: u32, now: Instant) -> Self {
        Self {
            rssi_threshold,
            away_seconds: away_seconds.max(1),
            smoothed_rssi: None,
            last_seen_near: now,
            countdown_active: false,
            last_countdown_emitted: None,
            locked_cooldown: false,
            suppressed_until_return: false,
        }
    }

    #[must_use]
    pub fn smoothed_rssi(&self) -> Option<f64> {
        self.smoothed_rssi
    }

    pub fn on_rssi(&mut self, rssi: i16, now: Instant) -> ProximityAction {
        let val = f64::from(rssi);
        let smoothed = match self.smoothed_rssi {
            None => val,
            Some(prev) => EMA_ALPHA * val + (1.0 - EMA_ALPHA) * prev,
        };
        self.smoothed_rssi = Some(smoothed);

        if self.locked_cooldown || self.suppressed_until_return {
            if smoothed >= f64::from(self.rssi_threshold.saturating_add(HYSTERESIS_DB)) {
                self.locked_cooldown = false;
                self.suppressed_until_return = false;
                self.last_seen_near = now;
            }
            return ProximityAction::None;
        }

        if smoothed >= f64::from(self.rssi_threshold) {
            self.last_seen_near = now;
            if self.countdown_active {
                self.countdown_active = false;
                self.last_countdown_emitted = None;
                return ProximityAction::Countdown(0);
            }
        }
        ProximityAction::None
    }

    pub fn tick(&mut self, now: Instant) -> ProximityAction {
        if self.locked_cooldown || self.suppressed_until_return {
            return ProximityAction::None;
        }
        let elapsed = now.saturating_duration_since(self.last_seen_near).as_secs() as u32;
        if elapsed >= self.away_seconds {
            self.countdown_active = false;
            self.last_countdown_emitted = None;
            self.locked_cooldown = true;
            return ProximityAction::Lock;
        }
        let warn_start = self.away_seconds.saturating_sub(COUNTDOWN_WINDOW_SECS);
        if elapsed >= warn_start {
            let left = self.away_seconds - elapsed;
            self.countdown_active = true;
            if self.last_countdown_emitted != Some(left) {
                self.last_countdown_emitted = Some(left);
                return ProximityAction::Countdown(left);
            }
        }
        ProximityAction::None
    }

    pub fn cancel_current(&mut self) -> ProximityAction {
        self.suppressed_until_return = true;
        if self.countdown_active {
            self.countdown_active = false;
            self.last_countdown_emitted = None;
            return ProximityAction::Countdown(0);
        }
        ProximityAction::None
    }
}

/// Active event-driven BLE proximity auto-lock watcher.
/// Dropping this handle cleanly stops the WinRT watcher and worker thread.
pub struct BleLockWatcher {
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<ProximityStateMachine>>,
    device_name: String,
    on_countdown: Arc<dyn Fn(u32, &str) + Send + Sync + 'static>,
    watcher: BluetoothLEAdvertisementWatcher,
    token: i64,
    worker: Option<JoinHandle<()>>,
}

impl BleLockWatcher {
    pub fn start(
        target_address: u64,
        device_name: String,
        rssi_threshold: i16,
        away_seconds: u32,
        on_countdown: impl Fn(u32, &str) + Send + Sync + 'static,
        on_lock: impl Fn() + Send + Sync + 'static,
    ) -> anyhow::Result<Self> {
        let watcher = BluetoothLEAdvertisementWatcher::new()?;
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);

        let state = Arc::new(Mutex::new(ProximityStateMachine::new(
            rssi_threshold,
            away_seconds,
            Instant::now(),
        )));
        let stop = Arc::new(AtomicBool::new(false));
        let on_countdown: Arc<dyn Fn(u32, &str) + Send + Sync + 'static> = Arc::new(on_countdown);
        let on_lock: Arc<dyn Fn() + Send + Sync + 'static> = Arc::new(on_lock);

        let state_cb = Arc::clone(&state);
        let name_cb = device_name.clone();
        let cd_cb = Arc::clone(&on_countdown);
        let handler = TypedEventHandler::<
            BluetoothLEAdvertisementWatcher,
            BluetoothLEAdvertisementReceivedEventArgs,
        >::new(move |_, args| {
            let Some(args) = args.as_ref() else {
                return Ok(());
            };
            if args.BluetoothAddress().unwrap_or(0) != target_address {
                return Ok(());
            }
            let rssi = args.RawSignalStrengthInDBm().unwrap_or(-127);
            let action = state_cb
                .lock()
                .ok()
                .map(|mut s| s.on_rssi(rssi, Instant::now()))
                .unwrap_or(ProximityAction::None);
            if let ProximityAction::Countdown(secs) = action {
                cd_cb(secs, &name_cb);
            }
            Ok(())
        });

        let token = watcher.Received(&handler)?;
        if let Err(e) = watcher.Start() {
            let _ = watcher.RemoveReceived(token);
            return Err(e.into());
        }

        let stop_wk = Arc::clone(&stop);
        let state_wk = Arc::clone(&state);
        let name_wk = device_name.clone();
        let cd_wk = Arc::clone(&on_countdown);
        let lock_wk = Arc::clone(&on_lock);
        let worker = thread::Builder::new()
            .name("winova-ble-lock".into())
            .spawn(move || {
                while !stop_wk.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_secs(1));
                    if stop_wk.load(Ordering::Acquire) {
                        break;
                    }
                    let action = state_wk
                        .lock()
                        .ok()
                        .map(|mut s| s.tick(Instant::now()))
                        .unwrap_or(ProximityAction::None);
                    match action {
                        ProximityAction::None => {}
                        ProximityAction::Countdown(secs) => cd_wk(secs, &name_wk),
                        ProximityAction::Lock => lock_wk(),
                    }
                }
            })?;

        Ok(Self {
            stop,
            state,
            device_name,
            on_countdown,
            watcher,
            token,
            worker: Some(worker),
        })
    }

    /// Cancels the active countdown until the device returns strongly and leaves again.
    pub fn cancel_current(&self) {
        let action = self
            .state
            .lock()
            .ok()
            .map(|mut s| s.cancel_current())
            .unwrap_or(ProximityAction::None);
        if let ProximityAction::Countdown(secs) = action {
            (self.on_countdown)(secs, &self.device_name);
        }
    }
}

impl Drop for BleLockWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.watcher.Stop();
        let _ = self.watcher.RemoveReceived(self.token);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noisy_rssi_spike_does_not_trigger_lock() {
        let t0 = Instant::now();
        let mut sm = ProximityStateMachine::new(-75, 10, t0);

        // User is near.
        assert_eq!(sm.on_rssi(-60, t0), ProximityAction::None);
        // Single noisy drop to -95: EMA = 0.35 * -95 + 0.65 * -60 = -72.25 >= -75.
        assert_eq!(
            sm.on_rssi(-95, t0 + Duration::from_secs(2)),
            ProximityAction::None
        );
        assert!(sm.smoothed_rssi().unwrap() >= -75.0);
        // Check well after t0+10? No, near was refreshed at t0+2, so at t0+4 nothing happens.
        assert_eq!(sm.tick(t0 + Duration::from_secs(4)), ProximityAction::None);
        // Even at t0+11 it's only 9s since last near (still inside countdown, NOT locked).
        assert_eq!(
            sm.tick(t0 + Duration::from_secs(11)),
            ProximityAction::Countdown(1)
        );
    }

    #[test]
    fn sustained_weak_signal_triggers_5_to_1_countdown_then_lock() {
        let t0 = Instant::now();
        let mut sm = ProximityStateMachine::new(-75, 10, t0);
        sm.on_rssi(-60, t0);

        // Sustained away packets drag smoothed RSSI below threshold.
        for s in 1..=4 {
            sm.on_rssi(-92, t0 + Duration::from_secs(s));
        }
        assert!(sm.smoothed_rssi().unwrap() < -75.0);
        // `last_seen_near` was refreshed at t0+1 when EMA was still -71.2 >= -75.
        let base = t0 + Duration::from_secs(1);

        assert_eq!(sm.tick(base + Duration::from_secs(4)), ProximityAction::None);
        assert_eq!(
            sm.tick(base + Duration::from_secs(5)),
            ProximityAction::Countdown(5)
        );
        // Duplicate tick at same second emits None.
        assert_eq!(sm.tick(base + Duration::from_secs(5)), ProximityAction::None);
        assert_eq!(
            sm.tick(base + Duration::from_secs(6)),
            ProximityAction::Countdown(4)
        );
        assert_eq!(
            sm.tick(base + Duration::from_secs(7)),
            ProximityAction::Countdown(3)
        );
        assert_eq!(
            sm.tick(base + Duration::from_secs(8)),
            ProximityAction::Countdown(2)
        );
        assert_eq!(
            sm.tick(base + Duration::from_secs(9)),
            ProximityAction::Countdown(1)
        );
        assert_eq!(sm.tick(base + Duration::from_secs(10)), ProximityAction::Lock);
        // Cooldown prevents lock spam.
        assert_eq!(sm.tick(base + Duration::from_secs(15)), ProximityAction::None);

        // Hysteresis: -74 is below threshold+4 (-71), stays in cooldown.
        for s in 16..=22 {
            sm.on_rssi(-74, base + Duration::from_secs(s));
        }
        assert_eq!(sm.tick(base + Duration::from_secs(30)), ProximityAction::None);

        // Strong return clears cooldown.
        for s in 31..=36 {
            sm.on_rssi(-55, base + Duration::from_secs(s));
        }
        assert_eq!(
            sm.tick(base + Duration::from_secs(46)),
            ProximityAction::Lock
        );
    }

    #[test]
    fn return_during_countdown_cancels_cleanly() {
        let t0 = Instant::now();
        let mut sm = ProximityStateMachine::new(-75, 10, t0);
        sm.on_rssi(-60, t0);

        assert_eq!(
            sm.tick(t0 + Duration::from_secs(7)),
            ProximityAction::Countdown(3)
        );
        // User returns with strong signal.
        assert_eq!(
            sm.on_rssi(-55, t0 + Duration::from_secs(8)),
            ProximityAction::Countdown(0)
        );
        assert_eq!(sm.tick(t0 + Duration::from_secs(10)), ProximityAction::None);
    }

    #[test]
    fn cancel_current_suppresses_until_return_and_leave() {
        let t0 = Instant::now();
        let mut sm = ProximityStateMachine::new(-75, 10, t0);
        sm.on_rssi(-60, t0);
        // Drive EMA below threshold with weak packets so user is genuinely away.
        for s in 1..=5 {
            sm.on_rssi(-92, t0 + Duration::from_secs(s));
        }
        assert!(sm.smoothed_rssi().unwrap() < -75.0);
        let base = t0 + Duration::from_secs(1);

        assert_eq!(
            sm.tick(base + Duration::from_secs(8)),
            ProximityAction::Countdown(2)
        );
        assert_eq!(sm.cancel_current(), ProximityAction::Countdown(0));
        // Even well past away_seconds, it stays suppressed.
        assert_eq!(sm.tick(base + Duration::from_secs(30)), ProximityAction::None);
        // Weak signal below hysteresis (-71) does not clear suppression.
        for s in 31..=35 {
            sm.on_rssi(-73, base + Duration::from_secs(s));
        }
        assert_eq!(sm.tick(base + Duration::from_secs(50)), ProximityAction::None);
        // Strong return clears suppression; leaving again triggers lock.
        for s in 51..=55 {
            sm.on_rssi(-55, base + Duration::from_secs(s));
        }
        assert_eq!(
            sm.tick(base + Duration::from_secs(65)),
            ProximityAction::Lock
        );
    }

    #[test]
    fn format_ble_address_outputs_colon_hex() {
        assert_eq!(format_ble_address(0xAABB_CCDD_EEFF), "AA:BB:CC:DD:EE:FF");
    }
}
