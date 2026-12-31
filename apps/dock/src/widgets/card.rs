//! What every card shares: one plate, one type scale, one ring.
//!
//! The sheet's proportions are kept as ratios of the square so a widget looks
//! the same at any size: the plate's corner is 9.3 % of the side, the rings'
//! outer radius 20.7 %, the label run starts a little over halfway down.

use anyhow::Result;
use muelle_canvas::{Align, Color, D2d, Paint, Radius, Rect, TextStyle, Weight};

use super::Look;

pub const TAU: f32 = std::f32::consts::TAU;

/// The smallest share of the ring a value paints. One percent of a ring is a
/// speck a few pixels long, which reads as nothing at all; every reading gets
/// this much arc, and the rest of the scale spreads over what is left.
const FLOOR_SHARE: f32 = 0.035;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

impl Look {
    pub fn is_glass(&self) -> bool {
        self.style == super::WidgetStyle::Glass
    }

    /// Porcelain in light, graphite in dark, luminous Liquid Glass veil in
    /// glass mode (paired with live DWM `HostBackdropBrush` underneath).
    pub fn fill(&self) -> Color {
        if self.is_glass() {
            rgba(20, 24, 32, 54)
        } else if self.dark {
            rgba(26, 27, 31, 248)
        } else {
            rgba(255, 255, 255, 255)
        }
    }

    pub fn ink(&self) -> Color {
        if self.is_glass() {
            rgba(255, 255, 255, 248)
        } else if self.dark {
            rgba(255, 255, 255, 247)
        } else {
            rgba(14, 15, 18, 255)
        }
    }

    pub fn sub(&self) -> Color {
        if self.is_glass() {
            rgba(255, 255, 255, 192)
        } else if self.dark {
            rgba(255, 255, 255, 158)
        } else {
            rgba(14, 15, 18, 150)
        }
    }

    pub fn faint(&self) -> Color {
        if self.is_glass() {
            rgba(255, 255, 255, 68)
        } else if self.dark {
            rgba(255, 255, 255, 64)
        } else {
            rgba(14, 15, 18, 58)
        }
    }

    pub fn accent(&self) -> Color {
        if self.is_glass() {
            rgb(0xFF, 0x7A, 0x59)
        } else if self.dark {
            rgb(0xE2, 0x55, 0x3F)
        } else {
            rgb(0xC0, 0x34, 0x1F)
        }
    }

    /// The dial's face: transparent glass in glass mode, pure white in light
    /// mode, and raised graphite in dark mode.
    pub fn face(&self) -> Color {
        if self.is_glass() {
            rgba(255, 255, 255, 24)
        } else if self.dark {
            rgba(38, 40, 45, 255)
        } else {
            rgba(255, 255, 255, 255)
        }
    }
}

/// The card itself: a rounded rectangle the size of the widget.
/// In `Glass` mode it draws only a delicate translucent wash and a 1px
/// specular glass rim so the live backdrop blur shines cleanly through.
pub fn plate(canvas: &D2d, look: &Look) -> Result<()> {
    plate_in(canvas, look, 0.0, 0.0)
}

/// The same plate at an arbitrary corner, which is what the gallery needs to
/// draw a row of previews into one surface.
pub fn plate_in(canvas: &D2d, look: &Look, x: f32, y: f32) -> Result<()> {
    let rect = Rect::new(x, y, look.width, look.side);
    let radius = Radius::circular(look.radius());
    canvas.fill_rounded(rect, radius, &Paint::solid(look.fill()))?;
    if look.is_glass() {
        // Liquid Glass dual-layer rim: luminous specular top-left catchlight
        // fading to subtle translucent edge.
        let rim = muelle_canvas::Gradient::new(
            vec![
                muelle_canvas::GradientStop {
                    at: 0.0,
                    color: rgba(255, 255, 255, 138),
                },
                muelle_canvas::GradientStop {
                    at: 0.45,
                    color: rgba(255, 255, 255, 42),
                },
                muelle_canvas::GradientStop {
                    at: 1.0,
                    color: rgba(255, 255, 255, 84),
                },
            ],
            135.0,
        );
        canvas.stroke_rounded(
            Rect::new(x + 0.6, y + 0.6, look.width - 1.2, look.side - 1.2),
            Radius::circular((look.radius() - 0.6).max(1.0)),
            &Paint::Linear(rim),
            1.2,
        )?;
    }
    Ok(())
}

/// Latin text at the sheet's tracking — a touch wider than Segoe's fit, which
/// is what keeps the labels from reading as a block.
pub fn style(em: f32, weight: Weight) -> TextStyle {
    TextStyle::new(crate::gfx::latin_face(), em)
        .weight(weight)
        .tracking(em * 0.014)
}

/// The same for Chinese, which needs no extra air.
pub fn cjk(em: f32, weight: Weight) -> TextStyle {
    TextStyle::new(crate::gfx::shell_face(), em)
        .weight(weight)
        .tracking(em * 0.004)
}

/// A band of a ring from twelve o'clock, clockwise: one closed outline, so the
/// two edges stay smooth and both ends are cut flat — a gauge, not a slider.
///
/// The edges are cubic arcs, not a polyline. A chord-stepped polygon of this
/// thickness goes through Direct2D's tessellator as hundreds of thin quads,
/// and every shared edge between two quads is antialiased twice; the seams are
/// invisible on a straight run but read as a faint dark scallop along a thick
/// curve — the "jagged" edge on the occupancy card. Four arcs per ring have no
/// seams at all, and they are exact to within a hundredth of a pixel.
pub fn annulus(
    canvas: &D2d,
    cx: f32,
    cy: f32,
    radius: f32,
    width: f32,
    from: f32,
    to: f32,
    color: Color,
) -> Result<()> {
    let outer = radius + width / 2.0;
    let inner = radius - width / 2.0;
    let sweep = to - from;
    if sweep.abs() < 1.0e-4 {
        return Ok(());
    }
    // A quarter turn is the most a single cubic can carry before the radius
    // error becomes visible.
    let steps = ((sweep.abs() / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
    let mut path = canvas.path()?;
    let at = |r: f32, angle: f32| (cx + r * angle.sin(), cy - r * angle.cos());

    let (x, y) = at(outer, from);
    path.move_to(x, y);
    for step in 0..steps {
        let a0 = from + sweep * step as f32 / steps as f32;
        let a1 = from + sweep * (step + 1) as f32 / steps as f32;
        arc(&mut path, cx, cy, outer, a0, a1);
    }
    let (x, y) = at(inner, to);
    path.line_to(x, y);
    for step in (0..steps).rev() {
        let a0 = from + sweep * (step + 1) as f32 / steps as f32;
        let a1 = from + sweep * step as f32 / steps as f32;
        arc(&mut path, cx, cy, inner, a0, a1);
    }
    path.close();
    let built = path.build()?;
    canvas.fill_path(&built, &Paint::solid(color))
}

/// One cubic from `a0` to `a1` on the circle, with the control points the
/// standard 4/3·tan(Δ/4) construction puts on the tangents.
fn arc(path: &mut muelle_canvas::Builder, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
    let delta = a1 - a0;
    let k = 4.0 / 3.0 * (delta / 4.0).tan();
    let (s0, c0) = a0.sin_cos();
    let (s1, c1) = a1.sin_cos();
    let p0 = (cx + r * s0, cy - r * c0);
    let p1 = (cx + r * s1, cy - r * c1);
    path.bezier_to(
        (p0.0 + k * r * c0, p0.1 + k * r * s0),
        (p1.0 - k * r * c1, p1.1 - k * r * s1),
        p1,
    );
}

/// A ring gauge: the bright value arc from twelve o'clock clockwise, and the
/// dark track over the remaining span.
///
/// The two segments are drawn on complementary angular ranges rather than
/// painting the bright arc on top of a full 360° dark track. Overlapping two
/// identical curved edges blends ~25% of the dark track into every antialiased
/// inner/outer boundary pixel of the bright arc, which shows up on a white
/// plate as a dark scalloped fringe. Tucking only the track's radial endpoints
/// by a tiny angle (`SEAM_TUCK`) keeps the radial seam watertight while leaving
/// both curved edges 100% free of dark bleed.
pub fn gauge(
    canvas: &D2d,
    cx: f32,
    cy: f32,
    radius: f32,
    width: f32,
    percent: f32,
    track: Color,
    bright: Color,
) -> Result<()> {
    if percent <= 0.05 {
        return annulus(canvas, cx, cy, radius, width, 0.0, TAU, track);
    }
    if percent >= 99.95 {
        return annulus(canvas, cx, cy, radius, width, 0.0, TAU, bright);
    }
    let share = percent.clamp(0.0, 100.0) / 100.0;
    let sweep = (FLOOR_SHARE + (1.0 - FLOOR_SHARE) * share) * TAU;
    let remaining = TAU - sweep;
    // Tiny angular tuck under the radial ends of the bright arc so Direct2D's
    // two adjacent flat endcaps never show a 0.5 px hairline crack, without
    // extending under the curved body of the bright arc.
    let tuck = 0.012f32.min(sweep * 0.25);
    if remaining > 1.0e-3 {
        annulus(
            canvas,
            cx,
            cy,
            radius,
            width,
            (sweep - tuck).max(0.0),
            (TAU + tuck).min(TAU + sweep * 0.25),
            track,
        )?;
    }
    annulus(canvas, cx, cy, radius, width, 0.0, sweep, bright)
}

/// A run of text centred in a box, which is how the sheet sets its figures.
pub fn centered(canvas: &D2d, value: &str, rect: Rect, style: &TextStyle, color: Color) -> Result<()> {
    canvas.text(value, rect, &style.clone().align(Align::Center), &Paint::solid(color))
}

/// A disc: `fill_ellipse` wants a box, the sheet thinks in radii.
pub fn disc(canvas: &D2d, cx: f32, cy: f32, radius: f32, color: Color) -> Result<()> {
    canvas.fill_ellipse(
        Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
        &Paint::solid(color),
    )
}

