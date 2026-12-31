//! Connected Bluetooth devices card (plus host battery on laptops only).
//!
//! Uses `muelle_shell::bluetooth_battery`: WinRT `DeviceWatcher` + PnP
//! `ContainerId` aggregation with zero Bluetooth polling, and `GetSystemPowerStatus`
//! so desktop PCs (`BATTERY_FLAG_NO_BATTERY`) omit host battery completely.

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Rect, Weight};
use muelle_shell::bluetooth_battery::{
    BluetoothDevice, DeviceKind, HostBattery, Snapshot, Watch, read_host_battery,
};
use windows::Win32::Foundation::{HWND, WPARAM};

use super::{
    Look,
    card::{self, cjk, rgb, rgba},
};
use crate::strings;

/// Posted by the Bluetooth watcher worker when connected endpoints change.
const BT_CHANGED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 82;
/// Win32 power broadcast message when AC/battery state changes on laptops.
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;

#[derive(Clone, PartialEq, Eq)]
struct Entry {
    name: String,
    percent: Option<u8>,
    charging: bool,
    kind: DeviceKind,
    is_host: bool,
}

pub struct Battery {
    watch: Option<Watch>,
    snapshot: Snapshot,
    entries: Vec<Entry>,
    bt_initialized: bool,
    bt_known_ids: Vec<String>,
}

/// Compares a new connected Bluetooth device list against the previously seen
/// set. The very first snapshot after start-up only records state and never
/// produces a toast (`initialized` flips from false to true).
pub(crate) fn newly_connected_devices(
    initialized: &mut bool,
    known_ids: &mut Vec<String>,
    current: &[BluetoothDevice],
) -> Vec<BluetoothDevice> {
    let prev: std::collections::HashSet<&str> =
        known_ids.iter().map(String::as_str).collect();
    let mut fresh_ids: Vec<String> = current.iter().map(|d| d.id.clone()).collect();
    fresh_ids.sort();
    fresh_ids.dedup();
    let mut added = Vec::new();
    if *initialized {
        for dev in current {
            if !prev.contains(dev.id.as_str())
                && !added.iter().any(|d: &BluetoothDevice| d.id == dev.id)
            {
                added.push(dev.clone());
            }
        }
    }
    *initialized = true;
    *known_ids = fresh_ids;
    added
}

fn localized_connected_label() -> String {
    match strings::language_code() {
        3 => "已连接".to_owned(),
        1 => "Conectado".to_owned(),
        _ => "Connected".to_owned(),
    }
}

fn localized_battery_label(pct: u8) -> String {
    match strings::language_code() {
        3 => format!("已连接 · 电量 {pct}%"),
        1 => format!("Conectado · Batería {pct}%"),
        _ => format!("Connected · Battery {pct}%"),
    }
}

impl Battery {
    pub fn new(hwnd: HWND) -> Self {
        let watch = Watch::start(hwnd, BT_CHANGED);
        let bluetooth = watch.as_ref().map(Watch::devices).unwrap_or_default();
        let snapshot = Snapshot {
            host: read_host_battery(),
            bluetooth,
        };
        let entries = build_entries(&snapshot);
        Self {
            watch,
            snapshot,
            entries,
            bt_initialized: false,
            bt_known_ids: Vec::new(),
        }
    }

    pub fn tick(&mut self) -> bool {
        let host = read_host_battery();
        if host == self.snapshot.host {
            return false;
        }
        self.snapshot.host = host;
        self.entries = build_entries(&self.snapshot);
        true
    }

    pub fn message(&mut self, msg: u32, wparam: WPARAM) -> bool {
        if msg == BT_CHANGED {
            let bluetooth = self.watch.as_ref().map(Watch::devices).unwrap_or_default();
            let connected = newly_connected_devices(
                &mut self.bt_initialized,
                &mut self.bt_known_ids,
                &bluetooth,
            );
            for dev in connected {
                let sub = match dev.battery {
                    Some(pct) => localized_battery_label(pct),
                    None => localized_connected_label(),
                };
                crate::island::push_toast(
                    winova_island_ipc::ToastKind::Bluetooth,
                    dev.name.clone(),
                    sub,
                    2500,
                );
            }
            if bluetooth == self.snapshot.bluetooth {
                return false;
            }
            self.snapshot.bluetooth = bluetooth;
            self.entries = build_entries(&self.snapshot);
            return true;
        }
        if msg == WM_POWERBROADCAST && wparam.0 == PBT_APMPOWERSTATUSCHANGE {
            return self.tick();
        }
        false
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        card::plate(canvas, look)?;
        paint_entries(canvas, 0.0, 0.0, look, &self.entries)
    }
}

/// Renders a static preview for the widget gallery and drag ghost, reusing the
/// same gauge layout formula as the live card.
pub(crate) fn paint_preview(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let sample = [
        Entry {
            name: "Headphones".into(),
            percent: Some(85),
            charging: false,
            kind: DeviceKind::Audio,
            is_host: false,
        },
        Entry {
            name: "Mouse".into(),
            percent: Some(64),
            charging: false,
            kind: DeviceKind::Input,
            is_host: false,
        },
    ];
    paint_entries(canvas, ox, oy, look, &sample)
}

fn build_entries(snapshot: &Snapshot) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(4);
    if let Some(HostBattery { percent, charging }) = snapshot.host {
        entries.push(Entry {
            name: strings::text().battery_this_pc.to_owned(),
            percent: Some(percent),
            charging,
            kind: DeviceKind::Other,
            is_host: true,
        });
    }
    for dev in &snapshot.bluetooth {
        if entries.len() >= 4 {
            break;
        }
        entries.push(Entry {
            name: dev.name.clone(),
            percent: dev.battery,
            charging: false,
            kind: dev.kind,
            is_host: false,
        });
    }
    entries
}

fn ring_colors(percent: Option<u8>, dark: bool) -> (Color, Color) {
    match percent {
        Some(p) if p <= 20 => (
            if dark { rgb(0xFF, 0x45, 0x3A) } else { rgb(0xD9, 0x2B, 0x20) },
            if dark { rgba(0xFF, 0x45, 0x3A, 64) } else { rgba(0xD9, 0x2B, 0x20, 44) },
        ),
        Some(_) => (
            if dark { rgb(0x30, 0xD1, 0x58) } else { rgb(0x28, 0xB4, 0x4B) },
            if dark { rgba(0x30, 0xD1, 0x58, 64) } else { rgba(0x28, 0xB4, 0x4B, 44) },
        ),
        None => (
            if dark { rgb(0x0A, 0x84, 0xFF) } else { rgb(0x00, 0x7A, 0xFF) },
            if dark { rgba(0x0A, 0x84, 0xFF, 58) } else { rgba(0x00, 0x7A, 0xFF, 40) },
        ),
    }
}

fn paint_entries(
    canvas: &D2d,
    ox: f32,
    oy: f32,
    look: &Look,
    entries: &[Entry],
) -> Result<()> {
    let s = look.side;
    if entries.is_empty() {
        return paint_empty(canvas, ox, oy, look);
    }
    if entries.len() == 1 {
        return paint_single(canvas, ox, oy, look, &entries[0]);
    }

    // 2×2 quadrant layout matching 1×1 multi-device cards.
    let pad_x = s * 0.085;
    let pad_y = s * 0.085;
    let cell_w = (s - pad_x * 2.0) / 2.0;
    let cell_h = (s - pad_y * 2.0) / 2.0;
    let ring_r = (cell_w.min(cell_h) * 0.30).max(4.0);
    let ring_w = (s * 0.036).max(2.0);

    for (index, entry) in entries.iter().take(4).enumerate() {
        let col = (index % 2) as f32;
        let row = (index / 2) as f32;
        let qx = ox + pad_x + col * cell_w;
        let qy = oy + pad_y + row * cell_h;
        let cx = qx + cell_w / 2.0;
        let cy = qy + ring_r + s * 0.025;

        let (arc, track) = ring_colors(entry.percent, look.dark);
        let pct_value = entry.percent.map_or(100.0, f32::from);
        card::gauge(canvas, cx, cy, ring_r, ring_w, pct_value, track, arc)?;
        paint_kind_glyph(canvas, cx, cy, ring_r * 0.56, entry, look)?;

        let label = match entry.percent {
            Some(p) if entry.charging => format!("{p}% ⚡"),
            Some(p) => format!("{p}%"),
            None => entry.name.clone(),
        };
        let sub_name = if entry.percent.is_some() {
            Some(short_name(&entry.name, 7))
        } else {
            None
        };
        let text_top = cy + ring_r + s * 0.025;
        canvas.text(
            &label,
            Rect::new(qx + 1.0, text_top, cell_w - 2.0, s * 0.095),
            &cjk(s * 0.072, Weight::Semibold).align(Align::Center),
            &Paint::solid(look.ink()),
        )?;
        if let Some(sub_label) = sub_name {
            canvas.text(
                &sub_label,
                Rect::new(qx + 1.0, text_top + s * 0.088, cell_w - 2.0, s * 0.075),
                &cjk(s * 0.052, Weight::Regular).align(Align::Center),
                &Paint::solid(look.sub()),
            )?;
        }
    }
    Ok(())
}

fn paint_single(
    canvas: &D2d,
    ox: f32,
    oy: f32,
    look: &Look,
    entry: &Entry,
) -> Result<()> {
    let s = look.side;
    let cx = ox + s * 0.5;
    let cy = oy + s * 0.36;
    let ring_r = s * 0.21;
    let ring_w = (s * 0.052).max(2.5);
    let (arc, track) = ring_colors(entry.percent, look.dark);
    let pct_value = entry.percent.map_or(100.0, f32::from);
    card::gauge(canvas, cx, cy, ring_r, ring_w, pct_value, track, arc)?;
    paint_kind_glyph(canvas, cx, cy, ring_r * 0.52, entry, look)?;

    let figure = match entry.percent {
        Some(p) if entry.charging => format!("{p}% ⚡"),
        Some(p) => format!("{p}%"),
        None => strings::text().battery_connected.to_owned(),
    };
    let fig_size = if entry.percent.is_some() {
        s * 0.145
    } else {
        s * 0.095
    };
    card::centered(
        canvas,
        &figure,
        Rect::new(ox + s * 0.08, oy + s * 0.625, s * 0.84, s * 0.16),
        &cjk(fig_size, Weight::Semibold),
        look.ink(),
    )?;
    card::centered(
        canvas,
        &short_name(&entry.name, 14),
        Rect::new(ox + s * 0.08, oy + s * 0.785, s * 0.84, s * 0.11),
        &cjk(s * 0.078, Weight::Regular),
        look.sub(),
    )?;
    Ok(())
}

fn paint_empty(canvas: &D2d, ox: f32, oy: f32, look: &Look) -> Result<()> {
    let s = look.side;
    let cx = ox + s * 0.5;
    let cy = oy + s * 0.38;
    let ring_r = s * 0.20;
    let ring_w = (s * 0.044).max(2.0);
    card::annulus(canvas, cx, cy, ring_r, ring_w, 0.0, card::TAU, look.faint())?;
    paint_bluetooth_rune(canvas, cx, cy, ring_r * 0.55, look.sub(), (s * 0.015).max(1.2))?;

    card::centered(
        canvas,
        strings::text().battery_title,
        Rect::new(ox + s * 0.08, oy + s * 0.64, s * 0.84, s * 0.12),
        &cjk(s * 0.092, Weight::Semibold),
        look.ink(),
    )?;
    card::centered(
        canvas,
        strings::text().battery_bt_none,
        Rect::new(ox + s * 0.08, oy + s * 0.76, s * 0.84, s * 0.10),
        &cjk(s * 0.068, Weight::Regular),
        look.sub(),
    )?;
    Ok(())
}

fn paint_kind_glyph(
    canvas: &D2d,
    cx: f32,
    cy: f32,
    radius: f32,
    entry: &Entry,
    look: &Look,
) -> Result<()> {
    let stroke = (radius * 0.16).max(1.1);
    let ink = look.ink();
    if entry.is_host {
        // Minimal laptop/PC silhouette inside the ring.
        let w = radius * 1.15;
        let h = radius * 0.72;
        canvas.stroke_rounded(
            Rect::new(cx - w / 2.0, cy - h / 2.0 - radius * 0.08, w, h),
            muelle_canvas::Radius::circular((stroke * 1.2).max(1.5)),
            &Paint::solid(ink),
            stroke,
        )?;
        canvas.line(
            (cx - w * 0.62, cy + h * 0.56),
            (cx + w * 0.62, cy + h * 0.56),
            &Paint::solid(ink),
            stroke,
        )?;
        return Ok(());
    }
    match entry.kind {
        DeviceKind::Audio => {
            // Minimal headphones arch + two ear cups.
            let mut arch = canvas.path()?;
            let r = radius * 0.74;
            arch.move_to(cx - r, cy + r * 0.15);
            arch.bezier_to(
                (cx - r, cy - r * 1.05),
                (cx + r, cy - r * 1.05),
                (cx + r, cy + r * 0.15),
            );
            let built = arch.build()?;
            canvas.stroke_path(&built, &Paint::solid(ink), stroke)?;
            let cup_w = radius * 0.34;
            let cup_h = radius * 0.58;
            canvas.fill_rounded(
                Rect::new(cx - r - cup_w * 0.35, cy, cup_w, cup_h),
                muelle_canvas::Radius::circular(cup_w * 0.4),
                &Paint::solid(ink),
            )?;
            canvas.fill_rounded(
                Rect::new(cx + r - cup_w * 0.65, cy, cup_w, cup_h),
                muelle_canvas::Radius::circular(cup_w * 0.4),
                &Paint::solid(ink),
            )?;
            Ok(())
        }
        DeviceKind::Input | DeviceKind::Wearable | DeviceKind::Phone | DeviceKind::Other => {
            paint_bluetooth_rune(canvas, cx, cy, radius * 0.85, ink, stroke)
        }
    }
}

fn paint_bluetooth_rune(
    canvas: &D2d,
    cx: f32,
    cy: f32,
    r: f32,
    color: Color,
    stroke: f32,
) -> Result<()> {
    let w = r * 0.48;
    let h = r * 0.92;
    let mut path = canvas.path()?;
    path.move_to(cx - w * 0.85, cy - h * 0.45);
    path.line_to(cx + w, cy + h * 0.42);
    path.line_to(cx, cy + h);
    path.line_to(cx, cy - h);
    path.line_to(cx + w, cy - h * 0.42);
    path.line_to(cx - w * 0.85, cy + h * 0.45);
    let built = path.build()?;
    canvas.stroke_path(&built, &Paint::solid(color), stroke)
}

fn short_name(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_owned();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = name.chars().take(keep).collect();
    format!("{prefix}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use muelle_shell::bluetooth_battery::BluetoothDevice;

    #[test]
    fn desktop_build_entries_omits_host_battery() {
        let snap = Snapshot {
            host: None,
            bluetooth: vec![BluetoothDevice {
                id: "dev1".into(),
                name: "HD600".into(),
                kind: DeviceKind::Audio,
                battery: Some(90),
            }],
        };
        let entries = build_entries(&snap);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].is_host);
        assert_eq!(entries[0].name, "HD600");
    }

    #[test]
    fn laptop_build_entries_prepends_host_battery() {
        let snap = Snapshot {
            host: Some(HostBattery {
                percent: 76,
                charging: true,
            }),
            bluetooth: vec![BluetoothDevice {
                id: "dev1".into(),
                name: "Mouse".into(),
                kind: DeviceKind::Input,
                battery: Some(50),
            }],
        };
        let entries = build_entries(&snap);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_host);
        assert_eq!(entries[0].percent, Some(76));
        assert!(entries[0].charging);
        assert!(!entries[1].is_host);
    }

    fn dev(id: &str, name: &str, battery: Option<u8>) -> BluetoothDevice {
        BluetoothDevice {
            id: id.into(),
            name: name.into(),
            kind: DeviceKind::Audio,
            battery,
        }
    }

    #[test]
    fn bluetooth_first_snapshot_never_toasts_and_records_known_ids() {
        let mut init = false;
        let mut known = Vec::new();
        let first = vec![dev("a", "AirPods Pro", Some(88))];
        assert!(newly_connected_devices(&mut init, &mut known, &first).is_empty());
        assert!(init);
        assert_eq!(known, vec!["a".to_owned()]);
    }

    #[test]
    fn bluetooth_new_connection_triggers_once_until_disconnect() {
        let mut init = false;
        let mut known = Vec::new();
        let s0 = vec![dev("a", "AirPods Pro", Some(88))];
        newly_connected_devices(&mut init, &mut known, &s0);
        // New device connects, plus battery-only change on "a" is not a new connection.
        let s1 = vec![
            dev("a", "AirPods Pro", Some(87)),
            dev("b", "Sony WH-1000XM5", Some(64)),
        ];
        let added = newly_connected_devices(&mut init, &mut known, &s1);
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].name, "Sony WH-1000XM5");
        // Unchanged subsequent snapshot -> nothing.
        assert!(newly_connected_devices(&mut init, &mut known, &s1).is_empty());
        // Disconnect "b" -> reconnect "b" fires again.
        let s2 = vec![dev("a", "AirPods Pro", Some(87))];
        assert!(newly_connected_devices(&mut init, &mut known, &s2).is_empty());
        let added_again = newly_connected_devices(&mut init, &mut known, &s1);
        assert_eq!(added_again.len(), 1);
        assert_eq!(added_again[0].id, "b");
    }
}
