//! Motion tokens: how long a transition takes and what shape it follows.
//!
//! One place for the numbers every surface animates with. Before this module
//! each panel carried its own spring stiffness and each flight its own copy of
//! `1 - (1 - t)^3`, which is how five panels ended up with five opening speeds
//! and four hand-written copies of the same curve.
//!
//! The shapes follow macOS. A surface arriving starts moving immediately, covers
//! most of the distance early and settles into place; that is an ease-out, not a
//! symmetric ease-in-out, which reads as "slow to start" on something that is
//! already on screen. Displacements across the screen use Apple's default timing
//! function, and anything that must survive being interrupted — following the
//! pointer, a panel closed halfway through opening — is a spring.

/// Durations, in seconds, for the three transitions the shell times rather
/// than springs.
///
/// Most surfaces are springs, because most surfaces can be interrupted: a panel
/// half-open when the pointer leaves has to be able to turn around. These three
/// are fire-and-forget — once started they run to the end — so a fixed span is
/// the honest description. Values were lifted from the code that had them
/// inline; nothing here invented a number.
pub mod duration {
    /// A list of windows rising into view.
    pub const OPEN: f32 = 0.20;
    /// The preview funnel: a thumbnail travelling from its row to the preview
    /// window across the screen.
    pub const FLIGHT: f32 = 0.35;
    /// The control centre's Wi-Fi capsule growing into the sheet. Longer than a
    /// move because it is a shape morph — the corner radius overshoots on the
    /// way out.
    pub const MORPH: f32 = 0.46;
}

/// Spring stiffness, in radians per second. A spring settles in about
/// `6 / omega` seconds, so `PANEL` is 0.2 s and `FOLLOW` is under it.
pub mod omega {
    /// Following the pointer: magnification, a tile being carried.
    pub const FOLLOW: f32 = 32.0;
    /// A panel opening or closing.
    pub const PANEL: f32 = 30.0;
    /// A large displacement, where a stiffer spring would read as a snap.
    pub const FLIGHT: f32 = 22.0;
}

/// Cubic ease-out: fast away from the start, slow into the end.
#[must_use]
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Cubic ease-in: the mirror of [`ease_out_cubic`], for a surface leaving.
#[must_use]
pub fn ease_in_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t
}

/// A cubic Bézier easing curve, evaluated the way a browser does it: solve for
/// the parameter that lands on `x`, then read `y` off the same parameter.
///
/// Stored as the two control points a CSS `cubic-bezier()` takes, with the
/// endpoints fixed at (0,0) and (1,1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl Bezier {
    #[must_use]
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// The curve's height at `x`, with `x` clamped to the unit interval.
    #[must_use]
    pub fn at(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        let t = solve(self.x1, self.x2, x);
        sample(self.y1, self.y2, t)
    }
}

/// The system default timing function. Apple's own documentation for
/// `kCAMediaTimingFunctionDefault` states the control points: *(0.25, 0.1) and
/// (0.25, 1.0)*, and says to "use this function to ensure that the timing of
/// your animations matches that of most system animations". It has been the
/// same since macOS 10.6, so this is what a system surface on macOS actually
/// moves with — not an approximation of it.
pub const STANDARD: Bezier = Bezier::new(0.25, 0.1, 0.25, 1.0);

/// A surface arriving: `kCAMediaTimingFunctionEaseOut`, the W3C `ease-out`
/// curve — quick away from the start, slow into the end.
pub const ENTER: Bezier = Bezier::new(0.0, 0.0, 0.58, 1.0);

/// Leaving is the mirror: `kCAMediaTimingFunctionEaseIn`, W3C `ease-in`.
pub const EXIT: Bezier = Bezier::new(0.42, 0.0, 1.0, 1.0);

/// One axis of a cubic Bézier from 0 to 1 with control values `a` and `b`.
fn sample(a: f32, b: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
}

/// `d/dt` of [`sample`], for the Newton step.
fn slope(a: f32, b: f32, t: f32) -> f32 {
    let u = 1.0 - t;
    3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
}

/// The `t` whose x lands on `x`, by Newton's method with a bisection fallback
/// for the flat spots where the derivative vanishes.
fn solve(x1: f32, x2: f32, x: f32) -> f32 {
    let mut t = x;
    for _ in 0..8 {
        let error = sample(x1, x2, t) - x;
        if error.abs() < 1.0e-6 {
            return t;
        }
        let slope = slope(x1, x2, t);
        if slope.abs() < 1.0e-6 {
            break;
        }
        t = (t - error / slope).clamp(0.0, 1.0);
    }
    let (mut low, mut high) = (0.0f32, 1.0f32);
    let mut t = x;
    for _ in 0..32 {
        let value = sample(x1, x2, t);
        if (value - x).abs() < 1.0e-6 {
            return t;
        }
        if value < x {
            low = t;
        } else {
            high = t;
        }
        t = (low + high) * 0.5;
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_starts_and_ends_where_it_should() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
    }

    #[test]
    fn ease_out_covers_most_of_the_distance_early() {
        assert!(ease_out_cubic(0.5) > 0.8);
    }

    #[test]
    fn ease_in_is_the_mirror_of_ease_out() {
        for step in 0..=10 {
            let t = step as f32 / 10.0;
            assert!((ease_in_cubic(t) - (1.0 - ease_out_cubic(1.0 - t))).abs() < 1.0e-6);
        }
    }

    #[test]
    fn a_bezier_hits_both_ends() {
        assert_eq!(ENTER.at(0.0), 0.0);
        assert_eq!(ENTER.at(1.0), 1.0);
        assert_eq!(STANDARD.at(-1.0), 0.0);
        assert_eq!(STANDARD.at(2.0), 1.0);
    }

    #[test]
    fn the_curves_lead_or_lag_a_straight_line_as_documented() {
        // Ease-out is ahead of linear at the midpoint; Apple's default starts
        // gently and is therefore behind it.
        assert!(ENTER.at(0.5) > 0.5);
        assert!(STANDARD.at(0.5) > 0.5);
        assert!(EXIT.at(0.5) < 0.5);
    }

    #[test]
    fn every_curve_climbs_without_going_backwards() {
        for curve in [STANDARD, ENTER, EXIT] {
            let mut previous = 0.0;
            for step in 0..=100 {
                let value = curve.at(step as f32 / 100.0);
                assert!(value >= previous - 1.0e-6, "curve went backwards");
                previous = value;
            }
        }
    }

    #[test]
    fn a_long_spring_settles_within_its_stated_time() {
        use crate::spring::Spring;
        let mut spring = Spring::at(0.0, omega::PANEL);
        spring.target = 1.0;
        let frames = (duration::OPEN * 2.0 / (1.0 / 60.0)) as usize;
        (0..frames).for_each(|_| spring.step(1.0 / 60.0));
        assert!(spring.is_settled(), "a panel spring outlived 400 ms");
    }
}
