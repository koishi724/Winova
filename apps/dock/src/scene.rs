//! Dock visual tree: shadow, glass, specular border, dividers, icons, indicators,
//! and labels. It is built once per configuration; only its elements move per frame.

use anyhow::Result;
use muelle_core::{
    layout::{ItemKind, Layout, Rect},
    magnify::Magnified,
};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionBrush, CompositionColorSpace, CompositionRoundedRectangleGeometry,
            CompositionSurfaceBrush, ContainerVisual, ShapeVisual, SpriteVisual, Visual,
        },
    },
    core::Interface,
};
use windows_numerics::{Vector2, Vector3};

use crate::gfx::{Gfx, LabelBrush};
use crate::glass;

#[derive(Clone, Copy)]
pub struct Theme {
    pub light: bool,
    /// Blur what is behind the dock; without it the tint is drawn opaque.
    glass: bool,
    tint: Color,
    separator: Color,
    shadow: Color,
    indicator: Color,
}

impl Theme {
    /// The dock and the menu bar share this theme. `light` is the user's pick
    /// between the two surfaces; `blur` is the frosted switch with Windows'
    /// own transparency setting already folded in, so it is false while
    /// transparency is off (or energy saver on) and the dock comes out a flat,
    /// opaque grey — as macOS draws it with "Reduce transparency".
    ///
    /// The tint comes from [`crate::glass`], the one recipe every frosted
    /// surface reads: the dock takes a single layer so the wallpaper still
    /// shows through, menus take two so their text stays readable. Only the
    /// thickness differs; the colour cannot.
    pub fn for_config(light: bool, blur: bool) -> Self {
        let tone = glass::Tone::of(!light);
        let tint = if blur {
            glass::tint(tone)
        } else {
            glass::opaque(tone)
        };
        let (separator, shadow, indicator) = if light {
            (
                rgba(0, 0, 0, 56),
                rgba(0, 0, 0, 56),
                rgba(0, 0, 0, 170),
            )
        } else {
            (
                rgba(255, 255, 255, 64),
                rgba(0, 0, 0, 96),
                rgba(255, 255, 255, 215),
            )
        };
        Self {
            light,
            glass: blur,
            tint,
            separator,
            shadow,
            indicator,
        }
    }

    /// A fixed-size panel using the dock's backdrop, tint and rim.
    pub fn panel(
        &self,
        gfx: &Gfx,
        size: Vector2,
        radius: f32,
        scale: f32,
    ) -> Result<ContainerVisual> {
        let stroke = scale.max(1.0);
        let material = GlassSurface::build(gfx, *self, radius, stroke, Backdrop::Host)?;
        material.glass.SetSize(size)?;
        material.outline.SetSize(size)?;
        material.rim.SetSize(size)?;
        material
            .rim_geometry
            .SetSize(v2(size.X - stroke, size.Y - stroke))?;
        let root = gfx.compositor.CreateContainerVisual()?;
        root.SetSize(size)?;
        root.Children()?.InsertAtTop(&material.glass)?;
        root.Children()?.InsertAtTop(&material.rim)?;
        Ok(root)
    }

    /// Whether the glass is frosted at all. Off while Windows' transparency is
    /// off (or the shell's own switch is), and the dock then draws a flat
    /// opaque grey the way macOS does with "Reduce transparency".
    #[must_use]
    pub fn frosted(self) -> bool {
        self.glass
    }

    /// The dock's material without its rim, clipped to a caller-owned rounded
    /// rectangle. Second-level surfaces (the volume HUD) use it so they read
    /// as the same glass as the dock and the menu bar instead of an opaque
    /// card. The caller resizes `geometry` and the returned container; every
    /// fill inside follows their size.
    pub(crate) fn card_fill(
        &self,
        gfx: &Gfx,
        geometry: &CompositionRoundedRectangleGeometry,
    ) -> Result<ContainerVisual> {
        let c = &gfx.compositor;
        let fill = c.CreateContainerVisual()?;
        fill.SetClip(&c.CreateGeometricClipWithGeometry(geometry)?)?;
        let mut brushes: Vec<CompositionBrush> = Vec::new();
        if self.glass
            && let Ok(backdrop) = c.CreateHostBackdropBrush()
        {
            // A window that cannot have a backdrop (older Windows, or one that
            // asked for it after its target was built) still gets the tint
            // rather than dropping the whole card on the floor.
            brushes.push(backdrop.cast()?);
        }
        // `tint` is already the flattened grey when the blur switch is off
        // (`for_config` folds that in), so a theme without a host backdrop — the
        // control centre, which carries its own frost — still paints the right
        // amount of colour instead of a second opaque card grey.
        brushes.push(c.CreateColorBrushWithColor(self.tint)?.cast()?);
        for brush in brushes {
            let sprite = c.CreateSpriteVisual()?;
            sprite.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            sprite.SetBrush(&brush)?;
            fill.Children()?.InsertAtTop(&sprite)?;
        }
        Ok(fill)
    }
}

impl Theme {
    /// A card whose glass is a picture the shell took itself.
    ///
    /// Returns the fill and the sprite the picture goes on: the caller swaps
    /// the brush when it has a new picture and keeps the sprite for the life of
    /// the card. There is deliberately no `CreateHostBackdropBrush` in here —
    /// that brush is a property of the window, it does not follow the card's
    /// opacity, and it is what made these cards show an empty frosted plate for
    /// the first frames and again after their text had gone.
    pub(crate) fn card_fill_picture(
        &self,
        gfx: &Gfx,
        geometry: &CompositionRoundedRectangleGeometry,
    ) -> Result<(ContainerVisual, SpriteVisual)> {
        let c = &gfx.compositor;
        let fill = c.CreateContainerVisual()?;
        fill.SetClip(&c.CreateGeometricClipWithGeometry(geometry)?)?;
        let picture = c.CreateSpriteVisual()?;
        picture.SetIsVisible(false)?;
        fill.Children()?.InsertAtTop(&picture)?;
        let wash = c.CreateSpriteVisual()?;
        wash.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        wash.SetBrush(&c.CreateColorBrushWithColor(self.tint)?)?;
        fill.Children()?.InsertAtTop(&wash)?;
        Ok((fill, picture))
    }
}

/// The material is shared so dock and preview panels follow the same theme
/// and opaque fallback when Windows transparency is disabled.
struct GlassSurface {
    glass: ContainerVisual,
    /// The sprite the backdrop picture is drawn on, when there is a picture.
    picture: Option<SpriteVisual>,
    outline: CompositionRoundedRectangleGeometry,
    rim: ShapeVisual,
    rim_geometry: CompositionRoundedRectangleGeometry,
}

impl GlassSurface {
    fn build(
        gfx: &Gfx,
        theme: Theme,
        radius: f32,
        stroke: f32,
        backdrop: Backdrop<'_>,
    ) -> Result<Self> {
        let c = &gfx.compositor;
        let glass = c.CreateContainerVisual()?;
        let outline = c.CreateRoundedRectangleGeometry()?;
        outline.SetCornerRadius(v2(radius, radius))?;
        glass.SetClip(&c.CreateGeometricClipWithGeometry(&outline)?)?;

        // A picture of the screen is placed pixel for pixel, unlike the DWM
        // brush and the tint, which fill whatever the glass is.
        let shot = matches!(backdrop, Backdrop::Shot(_));
        let backdrop: Option<CompositionBrush> = if theme.glass {
            match backdrop {
                // The real desktop, blurred by DWM, live.
                Backdrop::Host => Some(c.CreateHostBackdropBrush()?.cast()?),
                // A picture the shell took itself. The sprite stretches it to
                // whatever the plate's size is, which is the point: one shot of
                // a strip is enough for a blurred panel of any width.
                Backdrop::Shot(brush) => Some(brush.cast()?),
                // Blur switched off: the tint alone.
                Backdrop::None => None,
            }
        } else {
            None
        };
        let fills: Vec<CompositionBrush> =
            vec![c.CreateColorBrushWithColor(theme.tint)?.cast()?];
        // The picture is kept so it can be swapped without rebuilding the
        // scene: it is the bottom-most fill, and a live backdrop replaces it
        // every frame the screen changes.
        let mut picture = None;
        for brush in backdrop.iter().chain(&fills) {
            let fill = c.CreateSpriteVisual()?;
            // Everything but the picture fills the glass; the picture is sized
            // and offset by `Scene::apply`, on the frame it is drawn.
            let is_picture = picture.is_none() && shot;
            if !is_picture {
                fill.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
            }
            fill.SetBrush(brush)?;
            glass.Children()?.InsertAtTop(&fill)?;
            if is_picture {
                picture = Some(fill);
            }
        }

        let rim_brush = c.CreateLinearGradientBrush()?;
        rim_brush.SetStartPoint(v2(0.0, 0.0))?;
        rim_brush.SetEndPoint(v2(1.0, 1.0))?;
        rim_brush.SetInterpolationSpace(CompositionColorSpace::RgbLinear)?;
        let stops = rim_brush.ColorStops()?;
        for (at, alpha) in [(0.0, 150), (0.35, 40), (0.65, 30), (1.0, 105)] {
            stops.Append(
                &c.CreateColorGradientStopWithOffsetAndColor(at, rgba(255, 255, 255, alpha))?,
            )?;
        }
        let rim_geometry = c.CreateRoundedRectangleGeometry()?;
        rim_geometry.SetOffset(v2(stroke / 2.0, stroke / 2.0))?;
        rim_geometry.SetCornerRadius(v2(radius - stroke / 2.0, radius - stroke / 2.0))?;
        let rim_shape = c.CreateSpriteShapeWithGeometry(&rim_geometry)?;
        rim_shape.SetStrokeBrush(&rim_brush)?;
        rim_shape.SetStrokeThickness(stroke)?;
        let rim = c.CreateShapeVisual()?;
        rim.Shapes()?.Append(&rim_shape)?;
        Ok(Self {
            glass,
            picture,
            outline,
            rim,
            rim_geometry,
        })
    }
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color {
        A: a,
        R: r,
        G: g,
        B: b,
    }
}

fn v2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}

fn v3(x: f32, y: f32) -> Vector3 {
    Vector3 { X: x, Y: y, Z: 0.0 }
}

/// Where the glass gets its picture of the desktop from.
///
/// The dock cannot use [`Backdrop::Host`]: its window is larger than the bar and
/// a second, empty window of ours sits directly behind it to catch the mouse, so
/// what DWM samples is that window and not the desktop — the bar came out as
/// flat grey paint (measured (207,204,201); with that window hidden the same
/// pixels read (66,70,67), matching the wallpaper). Every other surface keeps
/// the host backdrop.
#[derive(Clone, Copy)]
pub enum Backdrop<'a> {
    /// DWM's live host backdrop.
    Host,
    /// A picture taken by the shell, already blurred. Stretched to the panel.
    Shot(&'a CompositionSurfaceBrush),
    /// No picture: the tint alone (blur switched off).
    None,
}

#[derive(Clone, Copy, Default)]
pub struct SlotContent<'a> {
    pub icon: Option<&'a CompositionSurfaceBrush>,
    pub label: Option<&'a LabelBrush>,
    pub running: bool,
    /// App icon shown in the corner of a minimized-window thumbnail.
    pub badge: Option<&'a CompositionSurfaceBrush>,
}

pub struct SceneInput<'a> {
    pub layout: &'a Layout,
    pub contents: &'a [SlotContent<'a>],
    pub theme: Theme,
    pub scale: f32,
    pub origin: (f32, f32),
    /// Corner radius chosen for the dock, already in physical pixels.
    pub radius: f32,
    /// Draw the thin rim around the glass.
    pub outline: bool,
    /// Shown above an icon dragged out of the dock.
    pub remove_label: Option<&'a LabelBrush>,
    /// What dropping right now would do, drawn above the icon under the
    /// pointer: "switch to Chrome", "open with Notepad", "move to Downloads".
    pub drop_hint: Option<&'a LabelBrush>,
    /// Use the DWM host backdrop brush for the glass. Off for the dock: its
    /// window is larger than the bar (magnified icons and labels), and the
    /// backdrop paints the whole uncovered area as a frosted rectangle.
    pub backdrop: Backdrop<'a>,
    /// Where the picture in `Backdrop::Shot` came from, in the dock's own
    /// coordinates: `(left, top, width, height)` relative to the bar at rest.
    ///
    /// The picture is placed on the screen, not stretched across the glass.
    /// Stretching worked while the bar was one size; a magnified dock is wider
    /// than it rests, and a stretched picture either smears the strip across
    /// the extra width or leaves the ends outside it, which reads as the two
    /// ends of the bar not being blurred.
    pub plate: (f32, f32, f32, f32),
}

/// App badge on a minimized-window thumbnail: side relative to the slot, and
/// how much of it lies inside the slot.
pub const BADGE_SIZE: f32 = 0.42;
pub const BADGE_INSIDE: f32 = 0.85;
/// Lift the app badge from the very bottom edge of the thumbnail slot.
pub const BADGE_RAISE: f32 = 0.30;

/// An icon following the cursor while it is dragged.
#[derive(Clone, Copy)]
pub struct Drag {
    pub index: usize,
    /// Icon center, relative to the resting dock origin.
    pub center: (f32, f32),
    /// Released here, the icon would leave the dock.
    pub removing: bool,
}

/// Everything that changes from one frame to the next.
pub struct Frame<'a> {
    pub state: &'a Magnified,
    pub hovered: Option<usize>,
    pub lifts: &'a [f32],
    pub drag: Option<Drag>,
    /// Vertical offset of the whole dock (auto-hide), in pixels.
    pub slide: f32,
    /// Align to whole pixels; only at rest, where sharpness matters.
    pub snap: bool,
    /// Per-slot opacity (0.0..=1.0), used to fade in a landing window tile.
    pub opacities: &'a [f32],
}

struct Label {
    visual: SpriteVisual,
    width: f32,
    height: f32,
}

impl Label {
    fn new(c: &windows::UI::Composition::Compositor, brush: &LabelBrush) -> Result<Self> {
        let visual = c.CreateSpriteVisual()?;
        visual.SetSize(v2(brush.width, brush.height))?;
        visual.SetBrush(&brush.brush)?;
        visual.SetIsVisible(false)?;
        Ok(Self {
            visual,
            width: brush.width,
            height: brush.height,
        })
    }
}

pub struct Scene {
    pub root: ContainerVisual,
    /// The sprite the plate's picture is drawn on. Swapping its brush is how a
    /// live backdrop is fed, without touching any of the icons above it.
    backdrop: Option<SpriteVisual>,
    /// Where that picture came from, relative to the bar at rest; `apply`
    /// places it on the screen so a widened bar never stretches the picture.
    plate: (f32, f32, f32, f32),
    origin: (f32, f32),
    height: f32,
    stroke: f32,
    label_gap: f32,
    indicator_size: f32,
    indicator_y: f32,
    frames: [Visual; 3],
    outline: CompositionRoundedRectangleGeometry,
    rim_geometry: CompositionRoundedRectangleGeometry,
    content: ContainerVisual,
    slots: Vec<SpriteVisual>,
    badges: Vec<Option<SpriteVisual>>,
    indicators: Vec<Option<ShapeVisual>>,
    labels: Vec<Option<Label>>,
    remove_label: Option<Label>,
    /// The drop hint's label, created once per hint text.
    drop_hint: Option<Label>,
}

impl Scene {
    /// Replaces the plate's picture with a newer one.
    ///
    /// Only the bottom sprite's brush changes: the tint above it, the rim, the
    /// icons and their animations are untouched. A scene rebuilt at the rate a
    /// drag moves would rebuild every icon on the bar on every frame.
    /// Returns whether there was a sprite to put the picture on: a scene built
    /// without a backdrop has no slot for one.
    pub fn set_backdrop(&mut self, brush: &CompositionSurfaceBrush) -> Result<bool> {
        let Some(picture) = &self.backdrop else {
            return Ok(false);
        };
        picture.SetBrush(&brush.cast::<CompositionBrush>()?)?;
        Ok(true)
    }

    /// Updates one minimized-window slot's thumbnail brush and corner badge
    /// in place without rebuilding the dock scene or dropping slot animations.
    pub fn set_slot_thumbnail(
        &mut self,
        gfx: &Gfx,
        index: usize,
        brush: &CompositionSurfaceBrush,
        badge: Option<&CompositionSurfaceBrush>,
    ) -> Result<()> {
        let Some(slot_visual) = self.slots.get(index) else {
            return Ok(());
        };
        slot_visual.SetBrush(brush)?;
        let Some(slot_badge) = self.badges.get_mut(index) else {
            return Ok(());
        };
        match (slot_badge, badge) {
            (Some(existing), Some(badge_brush)) => {
                existing.SetBrush(badge_brush)?;
            }
            (slot_badge @ None, Some(badge_brush)) => {
                let visual = gfx.compositor.CreateSpriteVisual()?;
                visual.SetBrush(badge_brush)?;
                visual.SetOpacity(0.0)?;
                self.content.Children()?.InsertAbove(&visual, slot_visual)?;
                *slot_badge = Some(visual);
            }
            (slot_badge @ Some(_), None) => {
                if let Some(existing) = slot_badge.take() {
                    let _ = self.content.Children()?.Remove(&existing);
                }
            }
            (None, None) => {}
        }
        Ok(())
    }

    pub fn build(gfx: &Gfx, input: &SceneInput<'_>) -> Result<Self> {
        let c = &gfx.compositor;
        let SceneInput {
            layout,
            theme,
            scale,
            origin,
            radius,
            outline,
            plate,
            ..
        } = *input;

        let root = c.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(v2(1.0, 1.0))?;
        let layers = root.Children()?;

        let shadow = c.CreateDropShadow()?;
        let mask = c.CreateNineGridBrush()?;
        mask.SetSource(&gfx.rounded_mask(radius)?)?;
        mask.SetInsets(radius.ceil() + 1.0)?;
        shadow.SetMask(&mask)?;
        shadow.SetBlurRadius(22.0 * scale)?;
        shadow.SetOffset(v3(0.0, 8.0 * scale))?;
        shadow.SetColor(theme.shadow)?;
        let shadow_host = c.CreateSpriteVisual()?;
        shadow_host.SetShadow(&shadow)?;
        layers.InsertAtTop(&shadow_host)?;

        let stroke = if outline { scale.max(1.0) } else { 0.0 };
        let GlassSurface {
            glass,
            picture,
            outline,
            rim,
            rim_geometry,
        } = GlassSurface::build(gfx, theme, radius, stroke, input.backdrop)?;
        layers.InsertAtTop(&glass)?;
        layers.InsertAtTop(&rim)?;

        let content = c.CreateContainerVisual()?;
        content.SetOffset(v3(origin.0, origin.1))?;
        let children = content.Children()?;
        let indicator_size = (4.0 * scale).round();
        let dot = c.CreateEllipseGeometry()?;
        dot.SetCenter(v2(indicator_size / 2.0, indicator_size / 2.0))?;
        dot.SetRadius(v2(indicator_size / 2.0, indicator_size / 2.0))?;
        let dot_brush = c.CreateColorBrushWithColor(theme.indicator)?;

        let mut slots = Vec::with_capacity(layout.slots.len());
        let mut badges = Vec::with_capacity(layout.slots.len());
        let mut indicators = Vec::with_capacity(layout.slots.len());
        let mut labels = Vec::with_capacity(layout.slots.len());
        for (slot, item) in layout.slots.iter().zip(input.contents) {
            let visual = c.CreateSpriteVisual()?;
            match (slot.kind, item.icon) {
                (ItemKind::Separator, _) => {
                    visual.SetBrush(&c.CreateColorBrushWithColor(theme.separator)?)?;
                }
                (ItemKind::Icon, Some(icon)) => visual.SetBrush(icon)?,
                (ItemKind::Icon, None) => {}
            }
            children.InsertAtTop(&visual)?;
            slots.push(visual);
            badges.push(match item.badge {
                Some(brush) => {
                    let badge = c.CreateSpriteVisual()?;
                    badge.SetBrush(brush)?;
                    children.InsertAtTop(&badge)?;
                    Some(badge)
                }
                None => None,
            });

            indicators.push(if item.running {
                let shape = c.CreateSpriteShapeWithGeometry(&dot)?;
                shape.SetFillBrush(&dot_brush)?;
                let visual = c.CreateShapeVisual()?;
                visual.SetSize(v2(indicator_size, indicator_size))?;
                visual.Shapes()?.Append(&shape)?;
                children.InsertAtTop(&visual)?;
                Some(visual)
            } else {
                None
            });

            labels.push(item.label.map(|label| Label::new(c, label)).transpose()?);
        }

        let remove_label = input
            .remove_label
            .map(|label| Label::new(c, label))
            .transpose()?;
        let drop_hint = input
            .drop_hint
            .map(|label| Label::new(c, label))
            .transpose()?;
        for label in labels
            .iter()
            .flatten()
            .chain(&remove_label)
            .chain(&drop_hint)
        {
            children.InsertAtTop(&label.visual)?;
        }
        layers.InsertAtTop(&content)?;

        Ok(Self {
            root,
            backdrop: picture,
            plate,
            origin,
            height: layout.height,
            stroke,
            label_gap: 8.0 * scale,
            indicator_size,
            indicator_y: layout.height - indicator_size - (2.0 * scale).round(),
            frames: [shadow_host.cast()?, glass.cast()?, rim.cast()?],
            outline,
            rim_geometry,
            content,
            slots,
            badges,
            indicators,
            labels,
            remove_label,
            drop_hint,
        })
    }

    /// - `lifts`: how far each slot rises above its resting position (bounce).
    /// - `snap`: whether to align to pixels. Used at rest for sharpness; fractional
    ///   positions are retained during movement for smooth animation.
    pub fn apply(&self, frame: &Frame<'_>) -> Result<()> {
        let Frame {
            state,
            hovered,
            lifts,
            drag,
            slide,
            snap,
            opacities,
        } = *frame;
        let fit = |value: f32| if snap { value.round() } else { value };
        self.root.SetOffset(v3(0.0, slide))?;

        let size = v2(fit(state.right - state.left), self.height);
        let offset = v3(self.origin.0 + fit(state.left), self.origin.1);
        for frame in &self.frames {
            frame.SetSize(size)?;
            frame.SetOffset(offset)?;
        }
        self.outline.SetSize(size)?;
        self.rim_geometry
            .SetSize(v2(size.X - self.stroke, size.Y - self.stroke))?;
        // The picture sits where the screen is, not where the glass is: the
        // bar widens as icons magnify, and a picture scaled with it would move
        // the desktop under the pointer by the same amount.
        if let Some(picture) = &self.backdrop {
            let (left, top, width, height) = self.plate;
            picture.SetSize(v2(width, height))?;
            picture.SetOffset(Vector3 { X: left - state.left, Y: top, Z: 0.0 })?;
        }

        for (index, rect) in state.rects.iter().enumerate() {
            let Rect {
                x,
                y,
                width,
                height,
            } = *rect;
            let dragged = drag.filter(|drag| drag.index == index);
            let (x, y) = match dragged {
                Some(drag) => (drag.center.0 - width / 2.0, drag.center.1 - height / 2.0),
                None => (x, y - lifts.get(index).copied().unwrap_or(0.0)),
            };

            let fade = opacities.get(index).copied().unwrap_or(1.0);
            let opacity = (if dragged.is_some_and(|drag| drag.removing) {
                0.55
            } else {
                1.0
            }) * fade;
            if let Some(visual) = self.slots.get(index) {
                visual.SetOffset(v3(fit(x), fit(y)))?;
                visual.SetSize(v2(fit(width), fit(height)))?;
                visual.SetOpacity(opacity)?;
            }
            if let Some(Some(badge)) = self.badges.get(index) {
                let side = width * BADGE_SIZE;
                badge.SetSize(v2(fit(side), fit(side)))?;
                badge.SetOffset(v3(
                    fit(x + width - side * BADGE_INSIDE),
                    fit(y + height - side * BADGE_INSIDE - side * BADGE_RAISE),
                ))?;
                badge.SetOpacity(opacity)?;
            }
            if let Some(Some(indicator)) = self.indicators.get(index) {
                indicator.SetIsVisible(dragged.is_none())?;
                indicator.SetOffset(v3(
                    fit(x + (width - self.indicator_size) / 2.0),
                    self.indicator_y,
                ))?;
            }
            if let Some(Some(label)) = self.labels.get(index) {
                let shown = hovered == Some(index) && drag.is_none();
                label.visual.SetIsVisible(shown)?;
                if shown {
                    self.place_label(label, x, y, width)?;
                }
            }
            if let (Some(label), Some(_)) = (&self.drop_hint, hovered) {
                label.visual.SetIsVisible(true)?;
                // Above the icon the pointer is on: the pointer is there, so
                // this is beside the pointer without chasing it across the bar.
                self.place_label(label, x, y - label.height - 4.0, width)?;
            }
            if let (Some(label), Some(drag)) = (&self.remove_label, dragged) {
                label.visual.SetIsVisible(drag.removing)?;
                if drag.removing {
                    self.place_label(label, x, y, width)?;
                }
            }
        }
        if drag.is_none()
            && let Some(label) = &self.remove_label
        {
            label.visual.SetIsVisible(false)?;
        }
        Ok(())
    }

    fn place_label(&self, label: &Label, x: f32, y: f32, width: f32) -> Result<()> {
        label.visual.SetOffset(v3(
            (x + (width - label.width) / 2.0).round(),
            (y - self.label_gap - label.height).round(),
        ))?;
        Ok(())
    }
}
