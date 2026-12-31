//! Win32 / Direct2D / DirectComposition 边界。
//!
//! 这一层是唯一允许 `unsafe` 和直接调 Win32 的地方。上层（shell-app）
//! 只看纯数据，不碰句柄。

pub mod icons;
pub mod render;
pub mod window;

pub use icons::{discover_items, shell_icon};
pub use render::{Backdrop, Renderer};
pub use shell_core::Rect;
pub use window::{enable_dpi_awareness, system_scale, DockWindow};
