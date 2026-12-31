//! The drawing layer shared by every Winova surface.
//!
//! DirectComposition only asks a visual for an `ICompositionSurface`; who made
//! it and how is not part of the contract. This crate owns that "how": one
//! Direct3D device (hardware first, WARP as the fallback), one Direct2D device
//! on top of it, and a small vocabulary of paint descriptions.
//!
//! Keeping the vocabulary backend-neutral is deliberate. It means a future
//! glass or ray traced layer can fill one visual's surface with a different
//! producer without touching the call sites that describe what to paint.

#[cfg(test)]
mod acrylic;
mod d2d;
mod device;
mod paint;
mod path;
mod svg;
mod wgc;

pub use d2d::{Align, Bitmap, Blend, D2d, Measured, Quality, Text, TextStyle, Weight};
pub use device::{Backend, Canvas, Device, device_lost};
pub use paint::{Color, Gradient, GradientStop, Paint, Radial, Radius, Rect};
pub use path::{Builder, Path};
pub use svg::{Shape, Shapes, VIEWBOX};
pub use wgc::{CapturedFrame, MonitorCapture};
