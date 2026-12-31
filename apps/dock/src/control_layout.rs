//! Modular 4-column 2D grid layout engine and persistence for Control Center.
//!
//! Uses a true 2D 4-column occupancy matrix so `2×2` cards (like Media Player
//! or desktop widgets) sit cleanly beside stacked `2×1` + `1×1` controls —
//! preserving Apple's exact Control Center rhythm while remaining 100% editable.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

pub const GRID_COLS: usize = 4;
pub const GRID_WIDTH: f32 = 300.0;
pub const CELL_W: f32 = 67.5;
pub const GAP: f32 = 10.0;
pub const ROUND_SIDE: f32 = 56.0;
pub const ROW_H: f32 = 60.0;
pub const SLIDER_H: f32 = 64.0;
pub const WIDE_H: f32 = 168.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlModule {
    Wifi,
    Bluetooth,
    Share,
    Focus,
    Mirror,
    TaskView,
    Media,
    Brightness,
    Volume,
    DarkMode,
    Calculator,
    Timer,
    Screenshot,
    ScreenTime,
    WidgetClock,
    WidgetOccupancy,
    WidgetCalendar,
    WidgetBattery,
    WidgetMusic,
}

impl ControlModule {
    /// Grid span `(cols, rows)`.
    pub const fn grid_span(self) -> (usize, usize) {
        match self {
            Self::Bluetooth
            | Self::Share
            | Self::Mirror
            | Self::TaskView
            | Self::DarkMode
            | Self::Calculator
            | Self::Timer
            | Self::Screenshot => (1, 1),
            Self::Wifi | Self::Focus => (2, 1),
            Self::Media
            | Self::WidgetClock
            | Self::WidgetOccupancy
            | Self::WidgetCalendar
            | Self::WidgetBattery
            | Self::WidgetMusic => (2, 2),
            Self::Brightness | Self::Volume => (4, 1),
            Self::ScreenTime => (4, 2),
        }
    }

    pub const fn is_round(self) -> bool {
        matches!(
            self,
            Self::Bluetooth
                | Self::Share
                | Self::DarkMode
                | Self::Calculator
                | Self::Timer
                | Self::Screenshot
        )
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::Bluetooth => "蓝牙",
            Self::Share => "分享",
            Self::Focus => "勿扰专注",
            Self::Mirror => "显示镜像",
            Self::TaskView => "任务视图",
            Self::Media => "媒体播放",
            Self::Brightness => "亮度滑块",
            Self::Volume => "音量滑块",
            Self::DarkMode => "深色模式",
            Self::Calculator => "计算器",
            Self::Timer => "计时器",
            Self::Screenshot => "截图",
            Self::ScreenTime => "屏幕使用时间",
            Self::WidgetClock => "时钟小组件",
            Self::WidgetOccupancy => "系统占用",
            Self::WidgetCalendar => "日历小组件",
            Self::WidgetBattery => "电池小组件",
            Self::WidgetMusic => "音乐小组件",
        }
    }

    pub const fn is_widget(self) -> bool {
        matches!(
            self,
            Self::ScreenTime
                | Self::WidgetClock
                | Self::WidgetOccupancy
                | Self::WidgetCalendar
                | Self::WidgetBattery
                | Self::WidgetMusic
        )
    }

    pub const fn widget_id(self) -> Option<&'static str> {
        match self {
            Self::ScreenTime => Some("screen_time"),
            Self::WidgetClock => Some("clock"),
            Self::WidgetOccupancy => Some("occupancy"),
            Self::WidgetCalendar => Some("calendar"),
            Self::WidgetBattery => Some("battery"),
            Self::WidgetMusic => Some("music"),
            _ => None,
        }
    }

    pub const fn all() -> &'static [Self] {
        &[
            Self::Wifi,
            Self::Media,
            Self::Bluetooth,
            Self::Share,
            Self::Focus,
            Self::Mirror,
            Self::TaskView,
            Self::Brightness,
            Self::Volume,
            Self::DarkMode,
            Self::Calculator,
            Self::Timer,
            Self::Screenshot,
            Self::ScreenTime,
            Self::WidgetClock,
            Self::WidgetOccupancy,
            Self::WidgetCalendar,
            Self::WidgetBattery,
            Self::WidgetMusic,
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ControlConfig {
    #[serde(default = "default_modules")]
    pub modules: Vec<ControlModule>,
}

impl Default for ControlConfig {
    fn default() -> Self {
        Self {
            modules: default_modules(),
        }
    }
}

/// Default Apple-proportioned Control Center layout:
/// Row 0-1: `[Wi-Fi (2×1)]` + `[Media (2×2)]` on right; `[Bluetooth (1×1)][Share (1×1)]` under Wi-Fi
/// Row 2:   `[Focus (2×1)]` + `[Mirror (1×1)][TaskView (1×1)]`
/// Row 3:   `[Brightness (4×1)]` (when supported)
/// Row 4:   `[Volume (4×1)]`
/// Row 5:   `[DarkMode][Calculator][Timer][Screenshot]` (4 true circles)
/// Row 6-7: `[ScreenTime (4×2)]`
pub fn default_modules() -> Vec<ControlModule> {
    vec![
        ControlModule::Wifi,
        ControlModule::Media,
        ControlModule::Bluetooth,
        ControlModule::Share,
        ControlModule::Focus,
        ControlModule::Mirror,
        ControlModule::TaskView,
        ControlModule::Brightness,
        ControlModule::Volume,
        ControlModule::DarkMode,
        ControlModule::Calculator,
        ControlModule::Timer,
        ControlModule::Screenshot,
        ControlModule::ScreenTime,
    ]
}

fn config_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("control-center.json"),
    )
}

pub fn load() -> ControlConfig {
    config_path()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<ControlConfig>(&b).ok())
        .filter(|c| !c.modules.is_empty())
        .unwrap_or_default()
}

pub fn save(cfg: &ControlConfig) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(cfg) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PlacedModule {
    pub module: ControlModule,
    pub index: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Default)]
pub struct PackedLayout {
    pub placed: Vec<PlacedModule>,
    pub height: f32,
}

/// True 2D 4-column bin-packing layout so `2×2` modules pack cleanly beside
/// `2×1`/`1×1` controls, sliders get `SLIDER_H`, wide cards get `WIDE_H`,
/// and circular buttons are always exact `56 × 56` squares centered in their
/// cell (never squished ovals).
pub fn pack_grid(modules: &[ControlModule], has_brightness: bool) -> PackedLayout {
    let mut occ: Vec<[bool; GRID_COLS]> = Vec::new();
    let mut entries: Vec<(usize, ControlModule, usize, usize, usize, usize)> = Vec::new();

    for (orig_idx, &module) in modules.iter().enumerate() {
        if module == ControlModule::Brightness && !has_brightness {
            continue;
        }
        let (cw, ch) = module.grid_span();
        let mut placed_at = None;
        'outer: for r in 0..64 {
            while occ.len() < r + ch {
                occ.push([false; GRID_COLS]);
            }
            for c in 0..=(GRID_COLS - cw) {
                let mut free = true;
                'check: for dr in 0..ch {
                    for dc in 0..cw {
                        if occ[r + dr][c + dc] {
                            free = false;
                            break 'check;
                        }
                    }
                }
                if free {
                    for dr in 0..ch {
                        for dc in 0..cw {
                            occ[r + dr][c + dc] = true;
                        }
                    }
                    placed_at = Some((c, r));
                    break 'outer;
                }
            }
        }
        if let Some((c, r)) = placed_at {
            entries.push((orig_idx, module, c, r, cw, ch));
        }
    }

    let num_rows = entries
        .iter()
        .map(|&(_, _, _, r, _, ch)| r + ch)
        .max()
        .unwrap_or(0);
    let mut row_heights = vec![ROW_H; num_rows];
    for &(_, module, _, r, _, ch) in &entries {
        match module {
            ControlModule::Brightness | ControlModule::Volume => {
                row_heights[r] = row_heights[r].max(SLIDER_H);
            }
            ControlModule::ScreenTime if ch == 2 => {
                let half = (WIDE_H - GAP) / 2.0;
                row_heights[r] = row_heights[r].max(half);
                row_heights[r + 1] = row_heights[r + 1].max(half);
            }
            _ => {}
        }
    }

    let mut row_tops = vec![0.0f32; num_rows];
    let mut y_acc = 0.0f32;
    for r in 0..num_rows {
        row_tops[r] = y_acc;
        y_acc += row_heights[r] + GAP;
    }
    let total_h = (y_acc - GAP).max(0.0);

    let mut placed = Vec::with_capacity(entries.len());
    for (orig_idx, module, c, r, cw, ch) in entries {
        let cell_x = c as f32 * (CELL_W + GAP);
        let cell_w = cw as f32 * CELL_W + (cw - 1) as f32 * GAP;
        let cell_y = row_tops[r];
        let cell_h: f32 =
            row_heights[r..r + ch].iter().sum::<f32>() + (ch - 1) as f32 * GAP;

        let (x, y, width, height) = if module.is_round() {
            let side = ROUND_SIDE.min(cell_w).min(cell_h);
            (
                cell_x + (cell_w - side) / 2.0,
                cell_y + (cell_h - side) / 2.0,
                side,
                side,
            )
        } else {
            (cell_x, cell_y, cell_w, cell_h)
        };

        placed.push(PlacedModule {
            module,
            index: orig_idx,
            x,
            y,
            width,
            height,
        });
    }

    PackedLayout {
        placed,
        height: total_h,
    }
}

/// Returns modules not yet present in `current`.
pub fn available_to_add(current: &[ControlModule]) -> Vec<ControlModule> {
    ControlModule::all()
        .iter()
        .copied()
        .filter(|m| !current.contains(m))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layout_packs_media_beside_wifi_and_circles_are_square() {
        let cfg = ControlConfig::default();
        let packed = pack_grid(&cfg.modules, true);
        let wifi = packed.placed.iter().find(|p| p.module == ControlModule::Wifi).unwrap();
        let media = packed.placed.iter().find(|p| p.module == ControlModule::Media).unwrap();
        let bt = packed.placed.iter().find(|p| p.module == ControlModule::Bluetooth).unwrap();
        assert_eq!(wifi.y, 0.0);
        assert_eq!(media.y, 0.0);
        assert!(media.x > wifi.x + wifi.width);
        assert!(bt.y > wifi.y);
        assert!(bt.x < media.x);
        for p in &packed.placed {
            assert!(p.x >= 0.0);
            assert!(p.x + p.width <= GRID_WIDTH + 0.5);
            if p.module.is_round() {
                assert!((p.width - p.height).abs() < 0.01, "round button must be a circle");
            }
        }
    }

    #[test]
    fn brightness_skipped_when_absent() {
        let packed = pack_grid(&[ControlModule::Brightness, ControlModule::Volume], false);
        assert_eq!(packed.placed.len(), 1);
        assert_eq!(packed.placed[0].module, ControlModule::Volume);
        assert_eq!(packed.placed[0].y, 0.0);
    }

    #[test]
    fn available_filters_existing() {
        let avail = available_to_add(&[ControlModule::Wifi, ControlModule::ScreenTime]);
        assert!(!avail.contains(&ControlModule::Wifi));
        assert!(!avail.contains(&ControlModule::ScreenTime));
        assert!(avail.contains(&ControlModule::WidgetClock));
    }
}
