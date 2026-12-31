//! The Direct2D implementation of the canvas.
//!
//! Every call here describes a shape rather than submitting one: Direct2D
//! records the geometry and hands a single command stream to the display driver
//! when `EndDraw` runs. That is why many small shapes are cheap, and why the
//! cost that actually matters is per-surface, not per-primitive.

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use anyhow::{Result, anyhow};
use windows::Win32::Graphics::{
    Direct2D::{
        Common::{
            D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_GRADIENT_STOP,
            D2D1_PIXEL_FORMAT,
        },
        D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_PROPERTIES1,
        D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
        D2D1_COLOR_SPACE_SRGB, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_INTERPOLATION_MODE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        D2D1_INTERPOLATION_MODE_LINEAR, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
        D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES,
        D2D1_PRIMITIVE_BLEND_COPY, D2D1_PRIMITIVE_BLEND_SOURCE_OVER,
        D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
        ID2D1Bitmap1, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory, ID2D1SolidColorBrush,
        ID2D1StrokeStyle,
    },
    DirectWrite::{
        DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_GRID_FIT_MODE_ENABLED, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_PIXEL_GEOMETRY_FLAT,
        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC, DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
        DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE, DWRITE_TRIMMING,
        DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_WORD_WRAPPING_NO_WRAP,
        DWRITE_WORD_WRAPPING_WRAP, IDWriteFactory, IDWriteFactory3, IDWriteInlineObject,
        IDWriteTextFormat, IDWriteTextLayout, IDWriteTextLayout1,
    },
    Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
};
use windows::core::{HSTRING, Interface};
use windows_numerics::{Matrix3x2, Vector2};

use crate::paint::{Color, Paint, Radius, Rect};
use crate::path::{Builder, Path};
use crate::svg::{Shape, Shapes, VIEWBOX};

/// How heavy a run of text is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    Bold,
}

impl Weight {
    fn d2d(self) -> windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT {
        match self {
            Self::Regular => DWRITE_FONT_WEIGHT_NORMAL,
            Self::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            Self::Semibold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
            Self::Bold => DWRITE_FONT_WEIGHT_BOLD,
        }
    }
}

/// Where a run of text sits inside the box it is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    fn d2d(self) -> windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT {
        match self {
            Self::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Self::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Self::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        }
    }
}

/// Everything needed to lay a run of text out, independent of the backend.
#[derive(Clone, Copy, Debug)]
pub struct TextStyle {
    pub family: &'static str,
    /// Em size in device-independent pixels.
    pub size: f32,
    pub weight: Weight,
    pub align: Align,
    /// Extra advance per glyph, in device-independent pixels. The widget
    /// sheet sets its labels a touch airier than Segoe's default fit.
    pub tracking: f32,
    /// Break long runs at word boundaries instead of one ellipsised line.
    ///
    /// Off by default: a label in a fixed column has nowhere to go, and every
    /// single-line call site in the shell wants the ellipsis. Wrapped text is
    /// the exception, and it has to start at the top of its box, so the two
    /// settings travel together.
    pub wrap: bool,
}

impl TextStyle {
    pub const fn new(family: &'static str, size: f32) -> Self {
        Self {
            family,
            size,
            weight: Weight::Regular,
            align: Align::Left,
            tracking: 0.0,
            wrap: false,
        }
    }

    pub const fn weight(mut self, weight: Weight) -> Self {
        self.weight = weight;
        self
    }

    pub const fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// Space added after every glyph, in device-independent pixels.
    pub const fn tracking(mut self, tracking: f32) -> Self {
        self.tracking = tracking;
        self
    }

    /// Wrap at word boundaries, and anchor the run to the top of its box.
    pub const fn wrap(mut self) -> Self {
        self.wrap = true;
        self
    }
}

/// What a laid-out run actually measured, so callers can size a slot before
/// painting into it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    pub width: f32,
    pub height: f32,
}

/// How a bitmap is resampled when it is drawn at a different size.
///
/// Downscaling a 64 px icon to a 20 px slot with linear filtering loses its
/// edges; the shell's icons are cubic-filtered, and only 1:1 copies can afford
/// the nearest-neighbour fast path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Nearest,
    Linear,
    Cubic,
}

impl Quality {
    fn d2d(self) -> D2D1_INTERPOLATION_MODE {
        match self {
            Self::Nearest => D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            Self::Linear => D2D1_INTERPOLATION_MODE_LINEAR,
            Self::Cubic => D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
        }
    }
}

/// How a draw combines with what is already in the surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// The default: source over destination, alpha aware.
    SourceOver,
    /// Replace, including alpha. Used to cut a hole in what is already drawn.
    Copy,
}

/// An uploaded image, ready to be drawn many times.
///
/// Hold on to it. Uploading pixels again on every frame is the single easiest
/// way to make this layer slow, and the usual cause is a caller that treats
/// bitmaps as cheap to recreate.
pub struct Bitmap {
    bitmap: ID2D1Bitmap1,
    pub width: u32,
    pub height: u32,
}

/// Text shaping results shared by every context on one device.
///
/// Two costs sit behind `text`. Building a `IDWriteTextFormat` is a font lookup,
/// and shaping a run into a `IDWriteTextLayout` is the expensive one — hundreds
/// of microseconds for a row of mixed scripts. A list draws dozens of runs per
/// frame, and while it scrolls those runs are the *same strings*; only their
/// position on screen changes, which is not part of the layout at all. Caching
/// both turns a scroll frame into map probes.
///
/// Layouts are created by the DirectWrite factory, not by the render target, so
/// they are valid across surfaces and windows — which is why this lives on the
/// device and brushes, which are target-bound, do not.
#[derive(Clone, Default)]
pub struct Text {
    formats: Rc<RefCell<HashMap<FormatKey, IDWriteTextFormat>>>,
    layouts: Rc<RefCell<HashMap<LayoutKey, IDWriteTextLayout>>>,
    /// Ellipsis trimming signs keyed per `FormatKey` so different font
    /// sizes/families never reuse an ellipsis built from the wrong format.
    ellipses: Rc<RefCell<HashMap<FormatKey, IDWriteInlineObject>>>,
}

/// Past this many text formats the format/ellipsis tables are emptied together.
const FORMAT_LIMIT: usize = 128;

/// Past this many laid-out runs the cache is emptied in one go. A folder of
/// unique names holds a few thousand, so the sweep is rare; when it happens the
/// next frame is slower and every frame after it is fast again.
const LAYOUT_LIMIT: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FormatKey {
    family: &'static str,
    size: u32,
    weight: Weight,
    align: Align,
    wrap: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LayoutKey {
    text: String,
    family: &'static str,
    size: u32,
    weight: Weight,
    align: Align,
    tracking: u32,
    wrap: bool,
    width: u32,
    height: u32,
}

impl Text {
    pub fn new() -> Self {
        Self::default()
    }

    /// The format for a style, built on first use.
    fn format(
        &self,
        write: &IDWriteFactory,
        style: &TextStyle,
    ) -> Result<(FormatKey, IDWriteTextFormat)> {
        let key = FormatKey {
            family: style.family,
            size: style.size.to_bits(),
            weight: style.weight,
            align: style.align,
            wrap: style.wrap,
        };
        if let Some(format) = self.formats.borrow().get(&key) {
            return Ok((key, format.clone()));
        }
        let family = HSTRING::from(style.family);
        let locale = HSTRING::new();
        // SAFETY: both HSTRINGs live until the call returns, and the format
        // owns its own copy of the family name.
        let format = unsafe {
            let format = write.CreateTextFormat(
                &family,
                None,
                style.weight.d2d(),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                style.size,
                &locale,
            )?;
            format.SetTextAlignment(style.align.d2d())?;
            // A one-line run is centred in its slot, which is how a row's
            // caption sits on the row's own midline. A wrapped paragraph is a
            // block of lines and has a top, so it anchors there instead.
            format.SetParagraphAlignment(if style.wrap {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            })?;
            format.SetWordWrapping(if style.wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            })?;
            format
        };
        let mut formats = self.formats.borrow_mut();
        if formats.len() >= FORMAT_LIMIT {
            formats.clear();
            self.ellipses.borrow_mut().clear();
        }
        formats.insert(key, format.clone());
        Ok((key, format))
    }

    /// The shaped layout for one run in one box, built on first use.
    fn layout(
        &self,
        write: &IDWriteFactory,
        text: &str,
        bounds: Rect,
        style: &TextStyle,
    ) -> Result<IDWriteTextLayout> {
        let key = LayoutKey {
            text: text.to_string(),
            family: style.family,
            size: style.size.to_bits(),
            weight: style.weight,
            align: style.align,
            tracking: style.tracking.to_bits(),
            wrap: style.wrap,
            width: bounds.width.to_bits(),
            height: bounds.height.to_bits(),
        };
        if let Some(layout) = self.layouts.borrow().get(&key) {
            return Ok(layout.clone());
        }
        let (fmt_key, format) = self.format(write, style)?;
        // SAFETY: the run string lives until the call returns and the layout
        // copies it; the format outlives the layout through the cache.
        let layout = unsafe {
            let run = HSTRING::from(text);
            let layout = write.CreateTextLayout(&run, &format, bounds.width, bounds.height)?;
            if style.tracking != 0.0 {
                let spaced: IDWriteTextLayout1 = layout.cast()?;
                spaced.SetCharacterSpacing(
                    style.tracking,
                    style.tracking,
                    0.0,
                    DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: u32::MAX,
                    },
                )?;
            }
            let sign = {
                let mut ellipses = self.ellipses.borrow_mut();
                if let Some(existing) = ellipses.get(&fmt_key) {
                    Some(existing.clone())
                } else if let Ok(created) = write.CreateEllipsisTrimmingSign(&format) {
                    ellipses.insert(fmt_key, created.clone());
                    Some(created)
                } else {
                    None
                }
            };
            if let Some(sign) = sign.as_ref() {
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                layout.SetTrimming(&trimming, sign)?;
            }
            layout
        };
        let mut layouts = self.layouts.borrow_mut();
        if layouts.len() >= LAYOUT_LIMIT {
            layouts.clear();
        }
        layouts.insert(key, layout.clone());
        Ok(layout)
    }

    /// How much room a run needs, from the cached layout: measuring a label
    /// does not need a surface, which is what a menu's first open used to pay
    /// for once per row.
    pub fn measure(
        &self,
        write: &IDWriteFactory,
        text: &str,
        bounds: Rect,
        style: &TextStyle,
    ) -> Result<Measured> {
        let layout = self.layout(write, text, bounds, style)?;
        let mut metrics = DWRITE_TEXT_METRICS::default();
        // SAFETY: the layout owns the metrics; the out-pointer is valid.
        unsafe { layout.GetMetrics(&mut metrics)? };
        Ok(Measured {
            width: metrics.widthIncludingTrailingWhitespace,
            height: metrics.height,
        })
    }

    /// How many distinct styles and runs have been built, for diagnostics.
    pub fn formats(&self) -> usize {
        self.formats.borrow().len()
    }

    pub fn layouts(&self) -> usize {
        self.layouts.borrow().len()
    }
}

type BrushKey = (u32, u32, u32, u32);

/// A Direct2D device context, already positioned at the top-left of the surface
/// it draws into.
#[derive(Clone)]
pub struct D2d {
    ctx: ID2D1DeviceContext,
    write: IDWriteFactory,
    text: Text,
    factory: ID2D1Factory,
    shapes: Shapes,
    /// Round caps and joins, which is how every glyph in the design is drawn.
    stroke: ID2D1StrokeStyle,
    /// Solid brushes made during this draw, keyed by colour. A brush belongs to
    /// the render target that created it, so this cache lives exactly as long as
    /// one BeginDraw/EndDraw pair and is emptied with it.
    brushes: Rc<RefCell<HashMap<BrushKey, ID2D1SolidColorBrush>>>,
}

impl D2d {
    pub fn new(
        ctx: ID2D1DeviceContext,
        write: IDWriteFactory,
        text: Text,
        factory: ID2D1Factory,
        shapes: Shapes,
        stroke: ID2D1StrokeStyle,
    ) -> Self {
        // On premultiplied-alpha composition surfaces (Launchpad, MenuBar, Dock,
        // panels, desktop captions), Direct2D's default ClearType mode silently
        // degrades to 1-bit aliased pixels. Force symmetric grayscale
        // antialiasing with CoreText-like gamma/contrast tuning so every glyph
        // stays crisp and smooth over glass and wallpaper.
        unsafe {
            ctx.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let params = write
                .cast::<IDWriteFactory3>()
                .ok()
                .and_then(|f3| {
                    f3.CreateCustomRenderingParams(
                        1.8,
                        0.75,
                        0.75,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC,
                        DWRITE_GRID_FIT_MODE_ENABLED,
                    )
                    .ok()
                    .and_then(|p| p.cast().ok())
                })
                .or_else(|| {
                    write
                        .CreateCustomRenderingParams(
                            1.8,
                            0.75,
                            0.0,
                            DWRITE_PIXEL_GEOMETRY_FLAT,
                            DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                        )
                        .ok()
                });
            if let Some(params) = params {
                ctx.SetTextRenderingParams(&params);
            }
        }
        Self {
            ctx,
            write,
            text,
            factory,
            shapes,
            stroke,
            brushes: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// The underlying context, for calls this layer has not wrapped yet.
    pub fn raw(&self) -> &ID2D1DeviceContext {
        &self.ctx
    }

    pub fn clear(&self, color: Color) {
        // SAFETY: the context outlives `self` and the colour is borrowed only
        // for the duration of the call.
        unsafe { self.ctx.Clear(Some(&color.to_d2d())) };
    }

    /// Builds the brush for one paint description.
    ///
    /// Solid colours are the overwhelming majority and repeat within a frame —
    /// one accent for the selection, one ink for the labels, one hairline — so
    /// they are cached. Gradients are positional: the same object drawn in two
    /// places needs two brushes, so they are built per call.
    fn brush(&self, paint: &Paint, rect: Rect) -> Result<ID2D1Brush> {
        let brush: ID2D1Brush = match paint {
            Paint::Solid(color) => {
                let key = color.key();
                if let Some(brush) = self.brushes.borrow().get(&key) {
                    return Ok(brush.cast()?);
                }
                // SAFETY: the colour outlives the call, the context is live,
                // and the returned brush is own-refcounted.
                let solid = unsafe { self.ctx.CreateSolidColorBrush(&color.to_d2d(), None)? };
                self.brushes.borrow_mut().insert(key, solid.clone());
                solid.cast()?
            }
            Paint::Linear(gradient) => {
                let stops: Vec<D2D1_GRADIENT_STOP> = gradient
                    .stops
                    .iter()
                    .map(|stop| D2D1_GRADIENT_STOP {
                        position: stop.at,
                        color: stop.color.to_d2d(),
                    })
                    .collect();
                let (start, end) = gradient.axis(rect);
                let properties = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                    startPoint: start,
                    endPoint: end,
                };
                // SAFETY: the stop array, the properties and the collection all
                // outlive the calls that read them.
                unsafe {
                    let collection = self.ctx.CreateGradientStopCollection(
                        &stops,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_BUFFER_PRECISION_8BPC_UNORM,
                        D2D1_EXTEND_MODE_CLAMP,
                        D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                    )?;
                    let linear =
                        self.ctx
                            .CreateLinearGradientBrush(&properties, None, &collection)?;
                    linear.cast()?
                }
            }
            Paint::Radial(radial) => {
                let stops: Vec<D2D1_GRADIENT_STOP> = radial
                    .stops
                    .iter()
                    .map(|stop| D2D1_GRADIENT_STOP {
                        position: stop.at,
                        color: stop.color.to_d2d(),
                    })
                    .collect();
                let properties = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                    center: Vector2 {
                        X: rect.x + radial.center.0 * rect.width,
                        Y: rect.y + radial.center.1 * rect.height,
                    },
                    gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                    radiusX: radial.radius.0 * rect.width,
                    radiusY: radial.radius.1 * rect.height,
                };
                // SAFETY: as above: the stops, the properties and the
                // collection outlive the brushes built from them.
                unsafe {
                    let collection = self.ctx.CreateGradientStopCollection(
                        &stops,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_COLOR_SPACE_SRGB,
                        D2D1_BUFFER_PRECISION_8BPC_UNORM,
                        D2D1_EXTEND_MODE_CLAMP,
                        D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED,
                    )?;
                    let radial =
                        self.ctx
                            .CreateRadialGradientBrush(&properties, None, &collection)?;
                    radial.cast()?
                }
            }
        };
        Ok(brush)
    }

    pub fn fill_rect(&self, rect: Rect, paint: &Paint) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let bounds: D2D_RECT_F = rect.to_d2d();
        // SAFETY: `bounds` and `brush` outlive the call.
        unsafe { self.ctx.FillRectangle(&bounds, &brush) };
        Ok(())
    }

    pub fn fill_rounded(&self, rect: Rect, radius: Radius, paint: &Paint) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let bounds = rounded(rect, radius);
        // SAFETY: as above; Direct2D copies what it needs before returning.
        unsafe { self.ctx.FillRoundedRectangle(&bounds, &brush) };
        Ok(())
    }

    pub fn fill_ellipse(&self, rect: Rect, paint: &Paint) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let bounds = D2D1_ELLIPSE {
            point: Vector2 {
                X: rect.x + rect.width / 2.0,
                Y: rect.y + rect.height / 2.0,
            },
            radiusX: rect.width / 2.0,
            radiusY: rect.height / 2.0,
        };
        // SAFETY: `bounds` and `brush` outlive the call.
        unsafe { self.ctx.FillEllipse(&bounds, &brush) };
        Ok(())
    }

    /// The outline of the ellipse inscribed in `rect`.
    pub fn stroke_ellipse(&self, rect: Rect, paint: &Paint, width: f32) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let ellipse = D2D1_ELLIPSE {
            point: rect.center(),
            radiusX: rect.width / 2.0,
            radiusY: rect.height / 2.0,
        };
        // SAFETY: the brush, the ellipse and the stroke style all outlive the
        // call; the ellipse is a value.
        unsafe { self.ctx.DrawEllipse(&ellipse, &brush, width, &self.stroke) };
        Ok(())
    }

    pub fn stroke_rect(&self, rect: Rect, paint: &Paint, width: f32) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let bounds: D2D_RECT_F = rect.to_d2d();
        // SAFETY: `bounds` and `brush` outlive the call.
        unsafe { self.ctx.DrawRectangle(&bounds, &brush, width, None) };
        Ok(())
    }

    pub fn stroke_rounded(
        &self,
        rect: Rect,
        radius: Radius,
        paint: &Paint,
        width: f32,
    ) -> Result<()> {
        let brush = self.brush(paint, rect)?;
        let bounds = rounded(rect, radius);
        // SAFETY: `bounds` and `brush` outlive the call.
        unsafe { self.ctx.DrawRoundedRectangle(&bounds, &brush, width, None) };
        Ok(())
    }

    pub fn line(&self, from: (f32, f32), to: (f32, f32), paint: &Paint, width: f32) -> Result<()> {
        self.line_ends(from, to, paint, width, false)
    }

    /// As [`D2d::line`], but with round caps.
    ///
    /// A square end on a clock tick reads as a nick, and on a hand as a cut;
    /// the cap is per-call because a divider that ran to a panel edge would
    /// look wrong rounded off.
    pub fn line_round(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        paint: &Paint,
        width: f32,
    ) -> Result<()> {
        self.line_ends(from, to, paint, width, true)
    }

    fn line_ends(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        paint: &Paint,
        width: f32,
        round: bool,
    ) -> Result<()> {
        let bounds = Rect::between(from.0, from.1, to.0, to.1);
        let brush = self.brush(paint, bounds)?;
        let start = Vector2 {
            X: from.0,
            Y: from.1,
        };
        let end = Vector2 { X: to.0, Y: to.1 };
        let style = round.then_some(&self.stroke);
        // SAFETY: both points, the brush and the stroke style outlive the call.
        unsafe { self.ctx.DrawLine(start, end, &brush, width, style) };
        Ok(())
    }

    /// Draws vector artwork, scaled to fit `bounds` and filled with `paint`.
    ///
    /// The geometry is authored in a 24x24 box and cached, so the same glyph at
    /// two sizes is one geometry and two transforms rather than two builds.
    pub fn fill_shape(&self, shape: &Shape, bounds: Rect, paint: &Paint) -> Result<()> {
        let brush = self.brush(paint, bounds)?;
        // SAFETY: the transform is saved and restored around the draw, the
        // geometry outlives the call, and no clip is pushed inside the scope.
        unsafe {
            let mut saved = Matrix3x2::default();
            self.ctx.GetTransform(&mut saved);
            // Compose with, rather than replace, the transform in force: the
            // surface may be a rectangle of an atlas and the display may be
            // scaled, and both live in that matrix. Replacing it drew the glyph
            // at the surface's own origin, which is off screen whenever the
            // atlas placed it anywhere but the first slot.
            self.ctx.SetTransform(&(place(bounds) * saved));
            self.ctx.FillGeometry(shape.geometry(), &brush, None);
            self.ctx.SetTransform(&saved);
        }
        Ok(())
    }

    /// Strokes vector artwork. `width` is in device-independent pixels, not in
    /// the artwork's own units.
    pub fn stroke_shape(
        &self,
        shape: &Shape,
        bounds: Rect,
        paint: &Paint,
        width: f32,
    ) -> Result<()> {
        let brush = self.brush(paint, bounds)?;
        let scale = bounds.width / VIEWBOX;
        let local = if scale > 0.0 { width / scale } else { width };
        // SAFETY: as `fill_shape`; the stroke style is process-lifetime.
        unsafe {
            let mut saved = Matrix3x2::default();
            self.ctx.GetTransform(&mut saved);
            // As `fill_shape`: place the artwork inside the transform already
            // in force, never on top of it.
            self.ctx.SetTransform(&(place(bounds) * saved));
            self.ctx
                .DrawGeometry(shape.geometry(), &brush, local, &self.stroke);
            self.ctx.SetTransform(&saved);
        }
        Ok(())
    }

    /// Fetches artwork by its path data, building it on first use.
    pub fn shape(&self, data: &'static str) -> Result<Rc<Shape>> {
        self.shapes.get(&self.factory, data)
    }

    /// Uploads premultiplied BGRA pixels, the format the compositor surfaces
    /// already use, so shell icons and thumbnails go up without conversion.
    pub fn bitmap(&self, bgra: &[u8], width: u32, height: u32) -> Result<Bitmap> {
        let pitch = width * 4;
        let needed = (pitch as usize).saturating_mul(height as usize);
        if bgra.len() < needed {
            return Err(anyhow!(
                "bitmap needs {needed} bytes for {width}x{height}, got {}",
                bgra.len()
            ));
        }
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
            colorContext: ManuallyDrop::new(None),
        };
        let size = D2D_SIZE_U { width, height };
        // SAFETY: the pixel slice is at least as large as `pitch * height`, which
        // is what Direct2D reads, and it outlives the call.
        let bitmap = unsafe {
            self.ctx
                .CreateBitmap(size, Some(bgra.as_ptr().cast()), pitch, &properties)?
        };
        Ok(Bitmap {
            bitmap,
            width,
            height,
        })
    }

    /// Draws `bitmap` into `dest`, scaling to fit and keeping its alpha.
    pub fn draw_bitmap(&self, bitmap: &Bitmap, dest: Rect, opacity: f32) -> Result<()> {
        self.draw_bitmap_with(bitmap, dest, opacity, Quality::Linear)
    }

    /// Draws `bitmap` with a chosen resampling filter.
    pub fn draw_bitmap_with(
        &self,
        bitmap: &Bitmap,
        dest: Rect,
        opacity: f32,
        quality: Quality,
    ) -> Result<()> {
        let bounds: D2D_RECT_F = dest.to_d2d();
        // SAFETY: both the bitmap and the destination rectangle outlive the call.
        unsafe {
            self.ctx.DrawBitmap(
                &bitmap.bitmap,
                Some(&bounds),
                opacity.clamp(0.0, 1.0),
                quality.d2d(),
                None,
                None,
            )
        };
        Ok(())
    }

    /// Uploads a premultiplied image and draws it in one step.
    ///
    /// For content that is drawn once — a 64 px icon into a dock tile — holding
    /// on to the bitmap buys nothing and costs a field at the call site.
    pub fn image(
        &self,
        bgra: &[u8],
        width: u32,
        height: u32,
        dest: Rect,
        quality: Quality,
    ) -> Result<()> {
        let bitmap = self.bitmap(bgra, width, height)?;
        self.draw_bitmap_with(&bitmap, dest, 1.0, quality)
    }

    /// Draws a vertical or horizontal gradient strip one pixel wide, used for
    /// hairlines that need to fade out at the ends.
    pub fn fade_line(
        &self,
        from: (f32, f32),
        to: (f32, f32),
        from_color: Color,
        to_color: Color,
    ) -> Result<()> {
        let bounds = Rect::between(from.0, from.1, to.0, to.1);
        let angle = if (to.1 - from.1).abs() >= (to.0 - from.0).abs() {
            90.0
        } else {
            0.0
        };
        let gradient = crate::paint::Gradient::new(
            vec![
                crate::paint::GradientStop {
                    at: 0.0,
                    color: from_color,
                },
                crate::paint::GradientStop {
                    at: 1.0,
                    color: to_color,
                },
            ],
            angle,
        );
        self.fill_rect(bounds, &Paint::Linear(gradient))
    }

    /// Starts an outline in surface pixels.
    pub fn path(&self) -> Result<Builder> {
        Builder::new(&self.factory)
    }

    /// A closed polygon from a list of points, filled with `paint`.
    pub fn fill_polygon(&self, points: &[(f32, f32)], paint: &Paint) -> Result<()> {
        let path = self.polygon(points)?;
        self.fill_path(&path, paint)
    }

    /// A closed polygon from a list of points, stroked with `paint`.
    pub fn stroke_polygon(&self, points: &[(f32, f32)], paint: &Paint, width: f32) -> Result<()> {
        let path = self.polygon(points)?;
        self.stroke_path(&path, paint, width)
    }

    fn polygon(&self, points: &[(f32, f32)]) -> Result<Path> {
        let mut builder = self.path()?;
        if let Some((x, y)) = points.first().copied() {
            builder.move_to(x, y);
            for (x, y) in &points[1..] {
                builder.line_to(*x, *y);
            }
            builder.close();
        }
        builder.build()
    }

    /// A polyline stroked as drawn: the stroke stops at the last point instead
    /// of running back to the first one.
    ///
    /// The difference is the whole shape of a chevron, and every icon that is
    /// a set of strokes rather than a set of outlines.
    pub fn stroke_polyline(&self, points: &[(f32, f32)], paint: &Paint, width: f32) -> Result<()> {
        if points.len() < 2 {
            return Ok(());
        }
        let mut builder = self.path()?;
        builder.move_to(points[0].0, points[0].1);
        for (x, y) in &points[1..] {
            builder.line_to(*x, *y);
        }
        builder.open_end();
        let path = builder.build()?;
        self.stroke_path(&path, paint, width)
    }

    pub fn fill_path(&self, path: &Path, paint: &Paint) -> Result<()> {
        let brush = self.brush(paint, path.bounds())?;
        // SAFETY: the geometry and the brush outlive the call.
        unsafe { self.ctx.FillGeometry(path.geometry(), &brush, None) };
        Ok(())
    }

    pub fn stroke_path(&self, path: &Path, paint: &Paint, width: f32) -> Result<()> {
        let brush = self.brush(paint, path.bounds())?;
        // SAFETY: as `fill_path`; the stroke style is process-lifetime.
        unsafe {
            self.ctx
                .DrawGeometry(path.geometry(), &brush, width, &self.stroke)
        };
        Ok(())
    }

    /// Draws everything until `pop_mask` only inside `mask`.
    ///
    /// That is how an app icon gets its corners: the bitmap is square, the
    /// window is not, and clipping to a rectangle cannot express the curve.
    pub fn push_mask(&self, mask: &Path, bounds: Rect, opacity: f32) -> Result<()> {
        // SAFETY: the layer, the parameters and the geometry all outlive the
        // push; Direct2D takes its own reference to the geometry, which is why
        // the wrapper may be released immediately afterwards.
        unsafe {
            let layer = self.ctx.CreateLayer(None)?;
            let mut parameters = D2D1_LAYER_PARAMETERS1 {
                contentBounds: bounds.to_d2d(),
                geometricMask: ManuallyDrop::new(Some(mask.geometry().cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                opacityBrush: ManuallyDrop::new(None),
            };
            self.ctx.PushLayer(&raw const parameters, &layer);
            ManuallyDrop::drop(&mut parameters.geometricMask);
        }
        Ok(())
    }

    pub fn pop_mask(&self) {
        // SAFETY: matches a preceding `push_mask` on the same context.
        unsafe { self.ctx.PopLayer() };
    }

    /// Switches how following draws combine with the surface.
    pub fn set_blend(&self, blend: Blend) {
        // SAFETY: the context is live; this only changes render state.
        unsafe {
            self.ctx.SetPrimitiveBlend(match blend {
                Blend::SourceOver => D2D1_PRIMITIVE_BLEND_SOURCE_OVER,
                Blend::Copy => D2D1_PRIMITIVE_BLEND_COPY,
            })
        };
    }

    /// Clips every following draw to `rect`. Every push must be matched by a pop
    /// before the surface is finished, or the context is left unbalanced.
    pub fn push_clip(&self, rect: Rect) {
        let bounds: D2D_RECT_F = rect.to_d2d();
        // SAFETY: Direct2D keeps the clip stack; `bounds` outlives the call.
        unsafe {
            self.ctx.PushAxisAlignedClip(
                &bounds,
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            )
        };
    }

    pub fn pop_clip(&self) {
        // SAFETY: matches a preceding `push_clip` on the same context.
        unsafe { self.ctx.PopAxisAlignedClip() };
    }

    /// The shaped layout for one run, from the device-wide cache.
    fn layout(&self, text: &str, bounds: Rect, style: &TextStyle) -> Result<IDWriteTextLayout> {
        self.text.layout(&self.write, text, bounds, style)
    }

    /// How much room a run needs inside the given width.
    pub fn measure(&self, text: &str, bounds: Rect, style: &TextStyle) -> Result<Measured> {
        self.text.measure(&self.write, text, bounds, style)
    }

    /// Draws a run inside `bounds`, aligned as the style asks and vertically
    /// centred, with no wrapping.
    pub fn text(&self, text: &str, bounds: Rect, style: &TextStyle, paint: &Paint) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let layout = self.layout(text, bounds, style)?;
        let brush = self.brush(paint, bounds)?;
        // SAFETY: the layout and brush outlive the call.
        unsafe {
            self.ctx.DrawTextLayout(
                Vector2 {
                    X: bounds.x,
                    Y: bounds.y,
                },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        Ok(())
    }
}

/// Maps the 24x24 authoring box onto a target rectangle.
///
/// Each axis scales independently, which is what "this glyph fills this box"
/// means; callers that care about proportions pass a square.
fn place(bounds: Rect) -> Matrix3x2 {
    Matrix3x2::scale(bounds.width / VIEWBOX, bounds.height / VIEWBOX)
        * Matrix3x2::translation(bounds.x, bounds.y)
}

fn rounded(rect: Rect, radius: Radius) -> D2D1_ROUNDED_RECT {
    // A radius past half the shorter side draws a stadium rather than failing;
    // clamp so a large corner arc never inverts.
    let limit = rect.width.min(rect.height) / 2.0;
    D2D1_ROUNDED_RECT {
        rect: rect.to_d2d(),
        radiusX: radius.x.clamp(0.0, limit),
        radiusY: radius.y.clamp(0.0, limit),
    }
}
