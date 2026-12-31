//! Painting primitives, independent of the backend that rasterises them.
//!
//! The point of these types is that callers describe *what* to paint, not which
//! Direct2D object to build. That is what keeps the door open for a surface to
//! be produced by something other than Direct2D later, such as a compute or ray
//! traced pass, without rewriting every call site.

use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows_numerics::Vector2;

/// A colour in straight (non-premultiplied) sRGB, alpha included.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);
    pub const WHITE: Self = Self::rgba(1.0, 1.0, 1.0, 1.0);
    pub const BLACK: Self = Self::rgba(0.0, 0.0, 0.0, 1.0);

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// The same colour from 8-bit sRGB components, alpha last — the form every
    /// design value in the shell is written in.
    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self::rgba(
            r as f32 / 255.0,
            g as f32 / 255.0,
            b as f32 / 255.0,
            a as f32 / 255.0,
        )
    }

    /// The same colour at a different alpha, for hovers and fades.
    pub const fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// A bit pattern that identifies the colour exactly, for caches that need a
    /// hashable key without rounding the components first.
    pub(crate) fn key(self) -> (u32, u32, u32, u32) {
        (
            self.r.to_bits(),
            self.g.to_bits(),
            self.b.to_bits(),
            self.a.to_bits(),
        )
    }

    pub(crate) fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// An axis-aligned rectangle in device-independent pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// A rectangle from its two corners, in either order.
    pub fn between(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x: x0.min(x1),
            y: y0.min(y1),
            width: (x1 - x0).abs(),
            height: (y1 - y0).abs(),
        }
    }

    pub fn inset(self, by: f32) -> Self {
        Self {
            x: self.x + by,
            y: self.y + by,
            width: (self.width - by * 2.0).max(0.0),
            height: (self.height - by * 2.0).max(0.0),
        }
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    /// Whether a point lies inside, measured the way hit tests measure.
    pub fn contains(self, point: (f32, f32)) -> bool {
        point.0 >= self.x
            && point.0 < self.x + self.width
            && point.1 >= self.y
            && point.1 < self.y + self.height
    }

    pub fn center(self) -> Vector2 {
        Vector2 {
            X: self.x + self.width / 2.0,
            Y: self.y + self.height / 2.0,
        }
    }

    pub(crate) fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.width,
            bottom: self.y + self.height,
        }
    }
}

/// Per-corner radii for a rounded rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Radius {
    pub x: f32,
    pub y: f32,
}

impl Radius {
    pub const ZERO: Self = Self::circular(0.0);

    pub const fn circular(r: f32) -> Self {
        Self { x: r, y: r }
    }

    /// The radius Windows uses for window corners at a given edge length, so
    /// shells and system surfaces agree on the shape.
    pub fn for_side(side: f32) -> Self {
        Self::circular(side * 0.225)
    }
}

/// One stop of a linear gradient, at a normalised position along the axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    pub at: f32,
    pub color: Color,
}

/// A linear gradient between two points of the painted rectangle.
///
/// Angles are in degrees: 0 runs left to right, 90 top to bottom.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub stops: Vec<GradientStop>,
    pub angle: f32,
}

impl Gradient {
    pub fn new(stops: Vec<GradientStop>, angle: f32) -> Self {
        Self { stops, angle }
    }

    /// Vertical top-to-bottom gradient, the default for panels.
    pub fn vertical(stops: Vec<GradientStop>) -> Self {
        Self::new(stops, 90.0)
    }

    /// The axis endpoints inside `rect`, allowing the gradient to overhang so
    /// the visible band is only the middle of it.
    pub(crate) fn axis(&self, rect: Rect) -> (Vector2, Vector2) {
        let radians = self.angle.to_radians();
        let (sin, cos) = radians.sin_cos();
        let half_dx = rect.width * cos.abs() / 2.0;
        let half_dy = rect.height * sin.abs() / 2.0;
        let center = rect.center();
        let sign = if cos >= 0.0 { 1.0 } else { -1.0 };
        let (dx, dy) = if sin.abs() >= cos.abs() {
            (0.0, half_dy * sin.signum())
        } else {
            (half_dx * sign, 0.0)
        };
        (
            Vector2 {
                X: center.X - dx,
                Y: center.Y - dy,
            },
            Vector2 {
                X: center.X + dx,
                Y: center.Y + dy,
            },
        )
    }
}

/// A radial gradient: the falloff that makes a drawn shape read as light or
/// weather rather than as a disc.
///
/// Centre and radii are fractions of the painted rectangle, so one description
/// works at any size — a cloud baked at a hundred pixels and at four hundred
/// needs no second set of numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Radial {
    pub stops: Vec<GradientStop>,
    /// Centre, as a fraction of the rectangle's width and height.
    pub center: (f32, f32),
    /// Radii, as a fraction of the rectangle's width and height. Equal values
    /// give a circle on a square, an ellipse on anything else.
    pub radius: (f32, f32),
}

impl Radial {
    pub fn new(stops: Vec<GradientStop>, center: (f32, f32), radius: (f32, f32)) -> Self {
        Self {
            stops,
            center,
            radius,
        }
    }

    /// Centred and filling the rectangle.
    pub fn centred(stops: Vec<GradientStop>) -> Self {
        Self::new(stops, (0.5, 0.5), (0.5, 0.5))
    }
}

/// What a shape is filled with.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Solid(Color),
    Linear(Gradient),
    Radial(Radial),
}

impl Paint {
    pub fn solid(color: Color) -> Self {
        Self::Solid(color)
    }

    /// A radial falloff, for glows, cloud bodies and light bleeding out of an
    /// edge.
    pub fn radial(stops: Vec<GradientStop>) -> Self {
        Self::Radial(Radial::centred(stops))
    }

    /// A solid paint at the given alpha, for the common "same colour, faded"
    /// case at call sites.
    pub fn faded(color: Color, alpha: f32) -> Self {
        Self::Solid(color.with_alpha(alpha))
    }
}

impl From<Color> for Paint {
    fn from(color: Color) -> Self {
        Self::Solid(color)
    }
}

/// The Windows colour type that compositor brushes take. Converting here keeps
/// the whole shell in one colour type and stops every module from growing its
/// own `rgba` helper.
/// The reverse of the conversion above, so a module that holds a
/// `windows::UI::Color` — the compositor's own type, which brushes and DWM
/// attributes take — can hand it to a paint call without its own helper.
impl From<windows::UI::Color> for Color {
    fn from(color: windows::UI::Color) -> Self {
        Self::from_rgba8(color.R, color.G, color.B, color.A)
    }
}

impl From<Color> for windows::UI::Color {
    fn from(color: Color) -> Self {
        let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self {
            A: channel(color.a),
            R: channel(color.r),
            G: channel(color.g),
            B: channel(color.b),
        }
    }
}
