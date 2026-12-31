//! Vector artwork described as SVG path data.
//!
//! The shell's icons and its file-type symbols were authored as SVG paths. That
//! is the right storage format — one string per glyph, resolution independent,
//! readable in review — but Direct2D has no parser for the `d` attribute, so it
//! lives here: the string is turned into geometry once, then drawn at whatever
//! size and colour a surface asks for.
//!
//! Every path in the shell is authored in a 24x24 box, which is what makes one
//! geometry serve every size. The caller gives the box's position and side; the
//! scale is applied to the device context for the duration of the draw.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::PI;
use std::rc::Rc;

use anyhow::Result;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D1_FILL_MODE_WINDING, ID2D1SimplifiedGeometrySink,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_QUADRATIC_BEZIER_SEGMENT, ID2D1Factory, ID2D1GeometrySink, ID2D1PathGeometry,
};
use windows::core::Interface;
use windows_numerics::Vector2;

/// The box every path in the shell is authored in.
pub const VIEWBOX: f32 = 24.0;

/// One instruction of a path, already flattened to absolute coordinates.
#[derive(Clone, Copy, Debug)]
enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    /// Two control points, then the end point.
    Cubic([f32; 6]),
    /// One control point, then the end point.
    Quad([f32; 4]),
    Close,
}

/// Parsed artwork, owned together with the geometry Direct2D built from it.
pub struct Shape {
    geometry: ID2D1PathGeometry,
}

impl Shape {
    fn build(factory: &ID2D1Factory, data: &str) -> Result<Self> {
        // SAFETY: the factory outlives the geometry, every point is a plain
        // value, and the sink is closed before the geometry is used.
        unsafe {
            let geometry = factory.CreatePathGeometry()?;
            let segments: ID2D1GeometrySink = geometry.Open()?;
            let sink: ID2D1SimplifiedGeometrySink = segments.cast()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            let mut open = false;
            for segment in parse(data) {
                match segment {
                    Segment::Move(x, y) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(
                            Vector2 { X: x, Y: y },
                            D2D1_FIGURE_BEGIN_FILLED,
                        );
                        open = true;
                    }
                    Segment::Line(x, y) => {
                        if open {
                            segments.AddLine(Vector2 { X: x, Y: y });
                        }
                    }
                    Segment::Cubic([x1, y1, x2, y2, x, y]) => {
                        if open {
                            segments.AddBezier(&D2D1_BEZIER_SEGMENT {
                                point1: Vector2 { X: x1, Y: y1 },
                                point2: Vector2 { X: x2, Y: y2 },
                                point3: Vector2 { X: x, Y: y },
                            });
                        }
                    }
                    Segment::Quad([x1, y1, x, y]) => {
                        if open {
                            segments.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                                point1: Vector2 { X: x1, Y: y1 },
                                point2: Vector2 { X: x, Y: y },
                            });
                        }
                    }
                    Segment::Close => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                            open = false;
                        }
                    }
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close()?;
            Ok(Self { geometry })
        }
    }

    pub(crate) fn geometry(&self) -> &ID2D1PathGeometry {
        &self.geometry
    }
}

/// Parsed artwork, keyed by the string it came from.
///
/// Icons repeat on every row and every frame; parsing and building them once per
/// process is the difference between a list that scrolls smoothly and one that
/// spends its frame budget rebuilding the same folder glyph a hundred times.
#[derive(Clone, Default)]
pub struct Shapes {
    map: Rc<RefCell<HashMap<&'static str, Rc<Shape>>>>,
}

impl Shapes {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, factory: &ID2D1Factory, data: &'static str) -> Result<Rc<Shape>> {
        if let Some(shape) = self.map.borrow().get(data) {
            return Ok(shape.clone());
        }
        let shape = Rc::new(Shape::build(factory, data)?);
        self.map.borrow_mut().insert(data, shape.clone());
        Ok(shape)
    }

    pub fn len(&self) -> usize {
        self.map.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.borrow().is_empty()
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// A byte cursor over path data.
///
/// SVG allows numbers to run together (`m0 0-5 5`) and allows a command letter
/// to be followed by any number of coordinate sets, so the reader is a cursor
/// rather than a split on whitespace.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a str) -> Self {
        Self {
            bytes: data.as_bytes(),
            at: 0,
        }
    }

    fn skip(&mut self) {
        while let Some(byte) = self.bytes.get(self.at) {
            if matches!(byte, b' ' | b',' | b'\t' | b'\n' | b'\r') {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    fn done(&mut self) -> bool {
        self.skip();
        self.at >= self.bytes.len()
    }

    fn command(&mut self) -> Option<u8> {
        self.skip();
        let byte = *self.bytes.get(self.at)?;
        byte.is_ascii_alphabetic().then(|| {
            self.at += 1;
            byte
        })
    }

    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.at;
        if matches!(self.bytes.get(self.at), Some(b'+') | Some(b'-')) {
            self.at += 1;
        }
        let mut digits = false;
        while let Some(byte) = self.bytes.get(self.at) {
            if byte.is_ascii_digit() {
                digits = true;
                self.at += 1;
            } else {
                break;
            }
        }
        if matches!(self.bytes.get(self.at), Some(b'.')) {
            self.at += 1;
            while let Some(byte) = self.bytes.get(self.at) {
                if byte.is_ascii_digit() {
                    digits = true;
                    self.at += 1;
                } else {
                    break;
                }
            }
        }
        if !digits {
            self.at = start;
            return None;
        }
        if matches!(self.bytes.get(self.at), Some(b'e') | Some(b'E')) {
            let save = self.at;
            self.at += 1;
            if matches!(self.bytes.get(self.at), Some(b'+') | Some(b'-')) {
                self.at += 1;
            }
            let mut exponent = false;
            while let Some(byte) = self.bytes.get(self.at) {
                if byte.is_ascii_digit() {
                    exponent = true;
                    self.at += 1;
                } else {
                    break;
                }
            }
            if !exponent {
                self.at = save;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.at])
            .ok()?
            .parse()
            .ok()
    }

    /// Arc flags are single characters and may be written without a separator.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        match self.bytes.get(self.at)? {
            b'0' => {
                self.at += 1;
                Some(false)
            }
            b'1' => {
                self.at += 1;
                Some(true)
            }
            _ => None,
        }
    }
}

fn parse(data: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut cursor = Cursor::new(data);
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut start_x, mut start_y) = (0.0f32, 0.0f32);
    // Control points for the smooth variants, which mirror the previous one.
    let mut cubic: Option<(f32, f32)> = None;
    let mut quad: Option<(f32, f32)> = None;
    let mut command = 0u8;

    while !cursor.done() {
        match cursor.command() {
            Some(letter) => command = letter,
            None if command == 0 => break,
            None => {}
        }
        let absolute = command.is_ascii_uppercase();
        let take = |cursor: &mut Cursor| cursor.number();
        match command.to_ascii_uppercase() {
            b'M' => {
                let (Some(mut nx), Some(mut ny)) = (take(&mut cursor), take(&mut cursor)) else {
                    break;
                };
                if !absolute {
                    nx += x;
                    ny += y;
                }
                x = nx;
                y = ny;
                start_x = x;
                start_y = y;
                out.push(Segment::Move(x, y));
                cubic = None;
                quad = None;
                // Further coordinate pairs after a move are line-to commands.
                command = if absolute { b'L' } else { b'l' };
            }
            b'L' => {
                let (Some(mut nx), Some(mut ny)) = (take(&mut cursor), take(&mut cursor)) else {
                    break;
                };
                if !absolute {
                    nx += x;
                    ny += y;
                }
                x = nx;
                y = ny;
                out.push(Segment::Line(x, y));
                cubic = None;
                quad = None;
            }
            b'H' => {
                let Some(mut nx) = take(&mut cursor) else { break };
                if !absolute {
                    nx += x;
                }
                x = nx;
                out.push(Segment::Line(x, y));
                cubic = None;
                quad = None;
            }
            b'V' => {
                let Some(mut ny) = take(&mut cursor) else { break };
                if !absolute {
                    ny += y;
                }
                y = ny;
                out.push(Segment::Line(x, y));
                cubic = None;
                quad = None;
            }
            b'C' => {
                let values: Option<Vec<f32>> = (0..6).map(|_| cursor.number()).collect();
                let Some(v) = values else { break };
                let (mut x1, mut y1, mut x2, mut y2, mut nx, mut ny) =
                    (v[0], v[1], v[2], v[3], v[4], v[5]);
                if !absolute {
                    x1 += x;
                    y1 += y;
                    x2 += x;
                    y2 += y;
                    nx += x;
                    ny += y;
                }
                out.push(Segment::Cubic([x1, y1, x2, y2, nx, ny]));
                cubic = Some((x2, y2));
                quad = None;
                x = nx;
                y = ny;
            }
            b'S' => {
                let values: Option<Vec<f32>> = (0..4).map(|_| cursor.number()).collect();
                let Some(v) = values else { break };
                let (x1, y1) = cubic.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                let (mut x2, mut y2, mut nx, mut ny) = (v[0], v[1], v[2], v[3]);
                if !absolute {
                    x2 += x;
                    y2 += y;
                    nx += x;
                    ny += y;
                }
                out.push(Segment::Cubic([x1, y1, x2, y2, nx, ny]));
                cubic = Some((x2, y2));
                quad = None;
                x = nx;
                y = ny;
            }
            b'Q' => {
                let values: Option<Vec<f32>> = (0..4).map(|_| cursor.number()).collect();
                let Some(v) = values else { break };
                let (mut x1, mut y1, mut nx, mut ny) = (v[0], v[1], v[2], v[3]);
                if !absolute {
                    x1 += x;
                    y1 += y;
                    nx += x;
                    ny += y;
                }
                out.push(Segment::Quad([x1, y1, nx, ny]));
                quad = Some((x1, y1));
                cubic = None;
                x = nx;
                y = ny;
            }
            b'T' => {
                let (Some(mut nx), Some(mut ny)) = (take(&mut cursor), take(&mut cursor)) else {
                    break;
                };
                let (x1, y1) = quad.map_or((x, y), |(cx, cy)| (2.0 * x - cx, 2.0 * y - cy));
                if !absolute {
                    nx += x;
                    ny += y;
                }
                out.push(Segment::Quad([x1, y1, nx, ny]));
                quad = Some((x1, y1));
                cubic = None;
                x = nx;
                y = ny;
            }
            b'A' => {
                let (Some(rx), Some(ry), Some(rotation)) =
                    (take(&mut cursor), take(&mut cursor), take(&mut cursor))
                else {
                    break;
                };
                let (Some(large), Some(sweep)) = (cursor.flag(), cursor.flag()) else {
                    break;
                };
                let (Some(mut nx), Some(mut ny)) = (take(&mut cursor), take(&mut cursor)) else {
                    break;
                };
                if !absolute {
                    nx += x;
                    ny += y;
                }
                arc(&mut out, (x, y), rx, ry, rotation, large, sweep, (nx, ny));
                cubic = None;
                quad = None;
                x = nx;
                y = ny;
            }
            b'Z' => {
                out.push(Segment::Close);
                x = start_x;
                y = start_y;
                cubic = None;
                quad = None;
                command = 0;
            }
            _ => break,
        }
    }
    out
}

/// Appends the cubics that approximate one elliptical arc.
///
/// Direct2D can draw arcs directly, but flattening here keeps the geometry a
/// pure list of lines and cubics, which is also what a future GPU producer will
/// want. SVG's endpoint parameterisation is converted to centre form first, per
/// the specification's appendix.
#[allow(clippy::too_many_arguments)]
fn arc(
    out: &mut Vec<Segment>,
    from: (f32, f32),
    rx: f32,
    ry: f32,
    rotation_degrees: f32,
    large: bool,
    sweep: bool,
    to: (f32, f32),
) {
    let (rx, ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        out.push(Segment::Line(to.0, to.1));
        return;
    }
    let phi = rotation_degrees.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();
    let half_x = (from.0 - to.0) / 2.0;
    let half_y = (from.1 - to.1) / 2.0;
    let x1 = cos_phi * half_x + sin_phi * half_y;
    let y1 = -sin_phi * half_x + cos_phi * half_y;

    // Radii too small to span the endpoints are scaled up, as SVG requires.
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    let (rx, ry) = if lambda > 1.0 {
        let scale = lambda.sqrt();
        (rx * scale, ry * scale)
    } else {
        (rx, ry)
    };

    let numerator = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut coefficient = if denominator > 0.0 {
        (numerator / denominator).sqrt()
    } else {
        0.0
    };
    if large == sweep {
        coefficient = -coefficient;
    }
    let centre_x = coefficient * rx * y1 / ry;
    let centre_y = -coefficient * ry * x1 / rx;
    let cx = cos_phi * centre_x - sin_phi * centre_y + (from.0 + to.0) / 2.0;
    let cy = sin_phi * centre_x + cos_phi * centre_y + (from.1 + to.1) / 2.0;

    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
        let mut value = if len > 0.0 {
            (dot / len).clamp(-1.0, 1.0).acos()
        } else {
            0.0
        };
        if ux * vy - uy * vx < 0.0 {
            value = -value;
        }
        value
    };
    let start_angle = angle(1.0, 0.0, (x1 - centre_x) / rx, (y1 - centre_y) / ry);
    let mut delta = angle(
        (x1 - centre_x) / rx,
        (y1 - centre_y) / ry,
        (-x1 - centre_x) / rx,
        (-y1 - centre_y) / ry,
    );
    if !sweep && delta > 0.0 {
        delta -= 2.0 * PI;
    }
    if sweep && delta < 0.0 {
        delta += 2.0 * PI;
    }

    let count = (delta.abs() / (PI / 2.0)).ceil().max(1.0) as usize;
    let step = delta / count as f32;
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    let mut theta = start_angle;
    let (mut px, mut py) = from;
    for _ in 0..count {
        let next = theta + step;
        let (sin_a, cos_a) = theta.sin_cos();
        let (sin_b, cos_b) = next.sin_cos();
        let end = (
            cos_phi * rx * cos_b - sin_phi * ry * sin_b + cx,
            sin_phi * rx * cos_b + cos_phi * ry * sin_b + cy,
        );
        let tangent_a = (
            -cos_phi * rx * sin_a - sin_phi * ry * cos_a,
            -sin_phi * rx * sin_a + cos_phi * ry * cos_a,
        );
        let tangent_b = (
            -cos_phi * rx * sin_b - sin_phi * ry * cos_b,
            -sin_phi * rx * sin_b + cos_phi * ry * cos_b,
        );
        out.push(Segment::Cubic([
            px + handle * tangent_a.0,
            py + handle * tangent_a.1,
            end.0 - handle * tangent_b.0,
            end.1 - handle * tangent_b.1,
            end.0,
            end.1,
        ]));
        px = end.0;
        py = end.1;
        theta = next;
    }
}

#[cfg(test)]
mod tests {
    use super::{Segment, parse};

    #[test]
    fn paths_start_with_a_move() {
        let segments = parse("M14.5 6 9 12l5.5 6");
        assert!(matches!(segments[0], Segment::Move(14.5, 6.0)));
        assert_eq!(segments.len(), 3, "move, then two lines");
    }

    #[test]
    fn numbers_may_touch_a_minus_sign() {
        let segments = parse("M12 19V6m0 0-5 5m5-5 5 5");
        let Segment::Move(x, y) = segments[2] else {
            panic!("expected the relative move at index 2");
        };
        assert_eq!((x, y), (12.0, 6.0));
        let Segment::Line(x, y) = segments[3] else {
            panic!("a pair after a relative move is a relative line");
        };
        assert_eq!((x, y), (7.0, 11.0));
        let Segment::Move(x, y) = segments[4] else {
            panic!("expected the second relative move");
        };
        assert_eq!((x, y), (12.0, 6.0));
    }

    #[test]
    fn close_returns_to_the_subpath_start() {
        let segments = parse("M4 4h8v8z M2 2l1 1");
        assert!(segments.iter().any(|s| matches!(s, Segment::Close)));
        let Segment::Move(x, y) = segments[4] else {
            panic!("expected the second subpath to start with a move");
        };
        assert_eq!((x, y), (2.0, 2.0));
    }

    #[test]
    fn arcs_become_cubics() {
        let segments = parse("M19 12a7 7 0 1 1-2.1-5");
        assert!(
            segments.iter().filter(|s| matches!(s, Segment::Cubic(_))).count() >= 2,
            "a 225 degree arc needs at least two cubics"
        );
    }

    #[test]
    fn malformed_data_stops_instead_of_looping() {
        // A truncated arc and a stray command must not hang or panic.
        let _ = parse("M4 4a2 2 0 1");
        let _ = parse("M4 4 Q");
        let _ = parse("");
    }
}
