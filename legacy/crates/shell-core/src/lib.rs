//! 外壳的状态模型。不碰任何 Win32，纯数据。

use std::path::PathBuf;

/// 桌面上一个像素对齐的矩形（物理像素）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
}

/// 一帧的绘制清单：底板 + 每个图标当前的矩形。纯数据，渲染层照着画。
#[derive(Debug, Clone, Default)]
pub struct DockFrame {
    pub backdrop: Rect,
    pub icons: Vec<Rect>,
}

/// 一个可启动的目标（.lnk 或 .exe）。
#[derive(Debug, Clone)]
pub struct AppItem {
    pub name: String,
    pub path: PathBuf,
}

/// Dock 上每个槽位的运行时状态。
#[derive(Debug, Clone, Copy)]
pub struct SlotState {
    /// 当前缩放（1.0 = 原始尺寸），由弹簧驱动。
    pub scale: f32,
    /// 是否正在运行。
    pub running: bool,
}

impl Default for SlotState {
    fn default() -> Self {
        Self { scale: 1.0, running: false }
    }
}

/// 整个外壳的状态。
#[derive(Debug, Default)]
pub struct ShellState {
    pub items: Vec<AppItem>,
    pub slots: Vec<SlotState>,
    /// 鼠标当前悬停在哪个槽位上。
    pub hover: Option<usize>,
}

impl ShellState {
    pub fn set_items(&mut self, items: Vec<AppItem>) {
        self.slots = vec![SlotState::default(); items.len()];
        self.items = items;
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}
