//! Dock 的布局计算与几何。纯数学，不碰任何句柄。

pub mod style;

pub use style::DockStyle;

use shell_core::{DockFrame, Rect};

/// 旧名保留，避免调用点大改。
pub type DockMetrics = DockStyle;

/// 由当前每个图标的缩放算出一帧的几何。
///
/// 图标底边对齐（放大向上长），横向按放大后的宽度顺排；
/// 多出来的宽度先压缩间距，压到下限再向窗口两侧余量展开。
pub fn layout(style: &DockStyle, scales: &[f32]) -> DockFrame {
    let n = scales.len();
    let dock_w = style.width(n);
    let win_w = style.window_width(n);
    let win_h = style.window_height();
    let backdrop = Rect::new(
        (win_w - dock_w) * 0.5,
        win_h - style.height(),
        dock_w,
        style.height(),
    );
    let mut icons = Vec::with_capacity(n);
    if n == 0 {
        return DockFrame { backdrop, icons };
    }

    let widths: Vec<f32> = scales.iter().map(|s| style.icon * s).collect();
    let total: f32 = widths.iter().sum();
    let excess = total - n as f32 * style.icon;
    let gap = if n > 1 {
        (style.gap - excess / (n - 1) as f32).clamp(2.0, style.gap)
    } else {
        style.gap
    };
    let row_w = total + gap * (n - 1) as f32;
    let mut x = (win_w - row_w) * 0.5;
    let baseline = win_h - style.padding_y;
    for w in widths {
        icons.push(Rect::new(x, baseline - w, w, w));
        x += w + gap;
    }
    DockFrame { backdrop, icons }
}

/// 命中测试：光标落在哪个图标当前的矩形里。
pub fn hit_test(frame: &DockFrame, x: f32, y: f32) -> Option<usize> {
    frame.icons.iter().position(|r| r.contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_layout_centers_row_and_aligns_bottoms() {
        let style = DockStyle::default();
        let frame = layout(&style, &[1.0; 4]);
        let first = frame.icons[0];
        let last = frame.icons[3];
        assert!((first.x - style.overflow_x() - style.padding_x).abs() < 1e-3);
        assert!((first.y + first.h - (last.y + last.h)).abs() < 1e-3);
        assert!((frame.backdrop.w - style.width(4)).abs() < 1e-3);
    }

    #[test]
    fn hovered_icon_grows_upward_and_stays_inside_window() {
        let style = DockStyle::default();
        let scales: Vec<f32> = (0..4).map(|i| style.scale_at(i, Some(1))).collect();
        let frame = layout(&style, &scales);
        let win_h = style.window_height();
        for r in &frame.icons {
            assert!(r.y >= 0.0, "icon above window top: {}", r.y);
            assert!(r.y + r.h <= win_h);
        }
        assert!(frame.icons[1].h > frame.icons[0].h);
        // 底边仍然对齐
        let b = frame.icons[1].y + frame.icons[1].h;
        assert!((b - (frame.icons[0].y + frame.icons[0].h)).abs() < 1e-3);
    }

    #[test]
    fn hit_test_follows_magnified_rects() {
        let style = DockStyle::default();
        let scales: Vec<f32> = (0..4).map(|i| style.scale_at(i, Some(2))).collect();
        let frame = layout(&style, &scales);
        let r = frame.icons[2];
        assert_eq!(hit_test(&frame, r.x + r.w * 0.5, r.y + 1.0), Some(2));
        assert_eq!(hit_test(&frame, 0.0, 0.0), None);
    }
}
