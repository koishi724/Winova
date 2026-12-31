//! Dock 的外观参数。
//!
//! 所有能调的数值都集中在这里，默认值是我们定的，用户可以覆盖。
//! 覆盖来源优先级：`dock.conf` 文件 > `Default`。
//!
//! 文件格式是最简的 `key = value`，一行一条，`#` 开头为注释：
//!
//! ```text
//! icon = 56
//! backdrop_alpha = 0.86
//! bottom_margin = 28
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Dock 的全部外观参数（逻辑像素 @96dpi）。
#[derive(Debug, Clone, Copy)]
pub struct DockStyle {
    /// 图标边长。整条 Dock 的高度由它加内边距决定。
    pub icon: f32,
    /// 图标间距。
    pub gap: f32,
    /// 左右内边距。
    pub padding_x: f32,
    /// 上下内边距。
    pub padding_y: f32,
    /// 底板圆角半径。
    pub corner_radius: f32,
    /// 底板不透明度（0.0 全透，1.0 不透明）。
    pub backdrop_alpha: f32,
    /// 底板下沿离屏幕底边的距离。
    pub bottom_margin: f32,
    /// 悬停图标放大到多少倍。
    pub hover_scale: f32,
    /// 相邻图标被带动的最大放大倍数。
    pub neighbor_scale: f32,
    /// 影响范围（隔几个图标衰减到 1.0）。
    pub influence: f32,
    /// 顶栏高度。
    pub bar_height: f32,
    /// 顶栏不透明度。
    pub bar_alpha: f32,
    /// 顶栏左右内边距。
    pub bar_padding_x: f32,
    /// 顶栏字号。
    pub bar_font_size: f32,
}

impl Default for DockStyle {
    fn default() -> Self {
        Self {
            icon: 64.0,
            gap: 16.0,
            padding_x: 24.0,
            padding_y: 16.0,
            corner_radius: 30.0,
            backdrop_alpha: 0.86,
            bottom_margin: 28.0,
            hover_scale: 1.5,
            neighbor_scale: 1.16,
            influence: 2.0,
            bar_height: 30.0,
            bar_alpha: 0.62,
            bar_padding_x: 14.0,
            bar_font_size: 13.0,
        }
    }
}

impl DockStyle {
    /// 按 DPI 缩放所有长度值，返回物理像素尺寸。
    ///
    /// 配置文件和默认值都写在 96dpi 逻辑坐标里，这样同一份配置在
    /// 100% 和 200% 缩放的机器上看起来一样大。比例类参数（放大倍数、
    /// 影响范围）不参与缩放。
    pub fn scaled(&self, scale: f32) -> Self {
        Self {
            icon: self.icon * scale,
            gap: self.gap * scale,
            padding_x: self.padding_x * scale,
            padding_y: self.padding_y * scale,
            corner_radius: self.corner_radius * scale,
            backdrop_alpha: self.backdrop_alpha,
            bottom_margin: self.bottom_margin * scale,
            hover_scale: self.hover_scale,
            neighbor_scale: self.neighbor_scale,
            influence: self.influence,
            bar_height: self.bar_height * scale,
            bar_alpha: self.bar_alpha,
            bar_padding_x: self.bar_padding_x * scale,
            bar_font_size: self.bar_font_size * scale,
        }
    }

    /// 整个 Dock 的宽度（不含放大溢出）。
    pub fn width(&self, count: usize) -> f32 {
        if count == 0 {
            return self.padding_x * 2.0;
        }
        let n = count as f32;
        self.padding_x * 2.0 + n * self.icon + (n - 1.0) * self.gap
    }

    pub fn height(&self) -> f32 {
        self.padding_y * 2.0 + self.icon
    }

    /// 窗口比底板高出的部分：放大图标从底边向上长，要留出不裁切的空间。
    pub fn overflow_top(&self) -> f32 {
        (self.icon * (self.hover_scale - 1.0) - self.padding_y).max(0.0) + 6.0
    }

    /// 窗口左右比底板宽出的部分：放大行展开时的横向余量。
    pub fn overflow_x(&self) -> f32 {
        self.icon * (self.hover_scale - 1.0) * 0.5 + 6.0
    }

    pub fn window_width(&self, count: usize) -> f32 {
        self.width(count) + self.overflow_x() * 2.0
    }

    pub fn window_height(&self) -> f32 {
        self.height() + self.overflow_top()
    }

    /// 第 `index` 个图标的槽位（未放大时的位置，左边缘）。
    pub fn slot_x(&self, index: usize) -> f32 {
        self.padding_x + index as f32 * (self.icon + self.gap)
    }

    /// 鼠标在第 `hover` 个图标上时，第 `index` 个图标的目标缩放。
    ///
    /// 用余弦衰减模拟苹果那圈涟漪：离得越远，放大越少。
    pub fn scale_at(&self, index: usize, hover: Option<usize>) -> f32 {
        let Some(h) = hover else { return 1.0 };
        let d = (index as f32 - h as f32).abs();
        if d >= self.influence {
            return 1.0;
        }
        let t = d / self.influence;
        let falloff = (1.0 + (t * std::f32::consts::PI).cos()) * 0.5;
        1.0 + (self.hover_scale - 1.0) * falloff
    }

    /// 读配置文件，缺失或无法解析的项回落到默认值。
    ///
    /// 只解析认识的 key，写错的项被忽略而不是让整个文件失效 ——
    /// 用户手改配置时不该因为一个笔误就丢掉全部设置。
    pub fn load(path: &Path) -> Self {
        let mut style = Self::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return style;
        };
        let pairs = parse_kv(&text);
        let get = |k: &str| pairs.get(k).and_then(|v| v.parse::<f32>().ok());

        if let Some(v) = get("icon") {
            style.icon = v;
        }
        if let Some(v) = get("gap") {
            style.gap = v;
        }
        if let Some(v) = get("padding_x") {
            style.padding_x = v;
        }
        if let Some(v) = get("padding_y") {
            style.padding_y = v;
        }
        if let Some(v) = get("corner_radius") {
            style.corner_radius = v;
        }
        if let Some(v) = get("backdrop_alpha") {
            style.backdrop_alpha = v.clamp(0.0, 1.0);
        }
        if let Some(v) = get("bottom_margin") {
            style.bottom_margin = v.max(0.0);
        }
        if let Some(v) = get("hover_scale") {
            style.hover_scale = v.clamp(1.0, 2.5);
        }
        if let Some(v) = get("neighbor_scale") {
            style.neighbor_scale = v.clamp(1.0, 2.5);
        }
        if let Some(v) = get("influence") {
            style.influence = v.max(1.0);
        }
        if let Some(v) = get("bar_height") {
            style.bar_height = v.max(1.0);
        }
        if let Some(v) = get("bar_alpha") {
            style.bar_alpha = v.clamp(0.0, 1.0);
        }
        if let Some(v) = get("bar_padding_x") {
            style.bar_padding_x = v.max(0.0);
        }
        if let Some(v) = get("bar_font_size") {
            style.bar_font_size = v.max(6.0);
        }
        style
    }

    /// 默认配置文件位置：`%APPDATA%\AdvancedUI\dock.conf`。
    pub fn default_path() -> PathBuf {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
        PathBuf::from(base).join("AdvancedUI").join("dock.conf")
    }

    /// 读取默认位置的配置；文件不存在就用默认值。
    pub fn load_default() -> Self {
        Self::load(&Self::default_path())
    }
}

fn parse_kv(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            map.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_grows_with_count() {
        let m = DockStyle::default();
        assert!(m.width(5) > m.width(3));
        assert_eq!(m.width(0), m.padding_x * 2.0);
    }

    #[test]
    fn hover_peak_at_hovered_icon() {
        let m = DockStyle::default();
        let s = m.scale_at(3, Some(3));
        assert!((s - m.hover_scale).abs() < 1e-5);
        assert!(m.scale_at(1, Some(3)) < s);
        assert!((m.scale_at(9, Some(3)) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn parse_overrides_and_ignores_typos() {
        let text = "# comment\nicon = 64\ngap = 8\nbogus = 1\nbackdrop_alpha = 2.0\n";
        let map = parse_kv(text);
        assert_eq!(map.get("icon").map(String::as_str), Some("64"));
        assert_eq!(map.get("gap").map(String::as_str), Some("8"));
        assert!(map.contains_key("bogus"));
        // alpha 会被 clamp 到 1.0
        let alpha = map
            .get("backdrop_alpha")
            .and_then(|v| v.parse::<f32>().ok())
            .map(|v| v.clamp(0.0, 1.0));
        assert_eq!(alpha, Some(1.0));
    }
}
