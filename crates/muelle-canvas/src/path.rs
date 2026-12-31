//! Shapes built at run time.
//!
//! `svg` compiles artwork that is known ahead of time and caches it forever.
//! Some outlines are not like that: a popover's silhouette depends on its width,
//! a battery's bolt on its fill level, a tile's logo on its pixel size. Those are
//! built here, per surface, from a short list of moves, lines and curves.
//!
//! Everything is in surface pixels — no view box, no scaling. A caller that has
//! a design in some other unit maps it before building.

use anyhow::Result;
use windows::Win32::Graphics::Direct2D::{
    Common::{D2D_RECT_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN},
    ID2D1Factory, ID2D1GeometrySink, ID2D1PathGeometry,
};
use windows_numerics::Vector2;

use crate::paint::Rect;

/// A finished outline that can be filled, stroked or used as a mask.
pub struct Path {
    geometry: ID2D1PathGeometry,
}

impl Path {
    pub(crate) fn geometry(&self) -> &ID2D1PathGeometry {
        &self.geometry
    }

    /// The outline's own bounding box, which is what a gradient inside it is
    /// measured against.
    pub fn bounds(&self) -> Rect {
        // SAFETY: the geometry is live; a failure leaves a zero box, which only
        // matters to a gradient and is visible immediately if it happens.
        let bounds: D2D_RECT_F = unsafe { self.geometry.GetBounds(None) }.unwrap_or_default();
        Rect::between(bounds.left, bounds.top, bounds.right, bounds.bottom)
    }
}

/// The outline of a path, accumulated one segment at a time.
///
/// The calls themselves cannot fail: a geometry sink rejects a segment only when
/// the caller's own sequence is wrong (a line before a move), and every method
/// here keeps the sequence valid. `build` is where a real failure — a geometry
/// the device would not create — is reported.
pub struct Builder {
    geometry: Option<ID2D1PathGeometry>,
    sink: Option<ID2D1GeometrySink>,
    open: bool,
}

impl Builder {
    pub(crate) fn new(factory: &ID2D1Factory) -> Result<Self> {
        // SAFETY: the factory outlives the geometry it creates.
        let geometry = unsafe { factory.CreatePathGeometry()? };
        // SAFETY: the geometry is live and has no figure open yet.
        let sink = unsafe { geometry.Open()? };
        Ok(Self {
            geometry: Some(geometry),
            sink: Some(sink),
            open: false,
        })
    }

    fn sink(&self) -> Option<&ID2D1GeometrySink> {
        self.sink.as_ref()
    }

    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        if let Some(sink) = self.sink() {
            if self.open {
                // SAFETY: closing a figure that is open is always valid.
                unsafe { sink.EndFigure(D2D1_FIGURE_END_CLOSED) };
            }
            // SAFETY: the sink is live and the point is a value.
            unsafe { sink.BeginFigure(Vector2 { X: x, Y: y }, D2D1_FIGURE_BEGIN_FILLED) };
            self.open = true;
        }
        self
    }

    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        if let Some(sink) = self.sink()
            && self.open
        {
            // SAFETY: a line is valid once a figure is open, which is checked.
            unsafe { sink.AddLine(Vector2 { X: x, Y: y }) };
        }
        self
    }

    pub fn bezier_to(
        &mut self,
        control1: (f32, f32),
        control2: (f32, f32),
        to: (f32, f32),
    ) -> &mut Self {
        if let Some(sink) = self.sink()
            && self.open
        {
            let segment = windows::Win32::Graphics::Direct2D::Common::D2D1_BEZIER_SEGMENT {
                point1: Vector2 {
                    X: control1.0,
                    Y: control1.1,
                },
                point2: Vector2 {
                    X: control2.0,
                    Y: control2.1,
                },
                point3: Vector2 { X: to.0, Y: to.1 },
            };
            // SAFETY: as `line_to`.
            unsafe { sink.AddBezier(&segment) };
        }
        self
    }

    /// A rounded rectangle: four lines and four corners, each corner a cubic
    /// with the standard circle approximation.
    ///
    /// The design uses these as masks, where a hair of difference from
    /// Direct2D's own arcs is invisible; the arcs in `svg` are the ones that
    /// have to be exact.
    pub fn rounded_rect(&mut self, rect: Rect, radius: f32) -> &mut Self {
        let r = radius.min(rect.width / 2.0).min(rect.height / 2.0).max(0.0);
        let (x0, y0, x1, y1) = (rect.x, rect.y, rect.right(), rect.bottom());
        if r <= 0.0 {
            self.move_to(x0, y0)
                .line_to(x1, y0)
                .line_to(x1, y1)
                .line_to(x0, y1);
            return self.close();
        }
        const KAPPA: f32 = 0.552_284_8;
        let k = r * KAPPA;
        self.move_to(x0 + r, y0);
        self.line_to(x1 - r, y0);
        self.bezier_to((x1 - r + k, y0), (x1, y0 + r - k), (x1, y0 + r));
        self.line_to(x1, y1 - r);
        self.bezier_to((x1, y1 - r + k), (x1 - r + k, y1), (x1 - r, y1));
        self.line_to(x0 + r, y1);
        self.bezier_to((x0 + r - k, y1), (x0, y1 - r + k), (x0, y1 - r));
        self.line_to(x0, y0 + r);
        self.bezier_to((x0, y0 + r - k), (x0 + r - k, y0), (x0 + r, y0));
        self.close()
    }

    /// Closes the figure, which is what makes it fillable.
    pub fn close(&mut self) -> &mut Self {
        if let Some(sink) = self.sink()
            && self.open
        {
            // SAFETY: the figure is open, so closing it is valid.
            unsafe { sink.EndFigure(D2D1_FIGURE_END_CLOSED) };
            self.open = false;
        }
        self
    }

    /// Ends the current figure where it is, without drawing the segment back
    /// to its first point.
    ///
    /// [`Self::build`] closes whatever is still open, which is right for a
    /// fill and wrong for a stroke: a two-segment chevron closed becomes a
    /// triangle, and an icon made of them would read as a pile of wedges.
    pub fn open_end(&mut self) -> &mut Self {
        if let Some(sink) = self.sink()
            && self.open
        {
            // SAFETY: the figure is open, so ending it is valid.
            unsafe { sink.EndFigure(D2D1_FIGURE_END_OPEN) };
            self.open = false;
        }
        self
    }

    pub fn build(mut self) -> Result<Path> {
        self.close();
        // SAFETY: `Close` ends the sink; the geometry must not be used before it.
        if let Some(sink) = self.sink.take() {
            unsafe { sink.Close()? };
        }
        let geometry = self
            .geometry
            .take()
            .ok_or_else(|| anyhow::anyhow!("path was already built"))?;
        Ok(Path { geometry })
    }
}
