//! The texture factory behind every compositor visual in the shell.
//!
//! Each public method builds one small surface and hands back a brush for it:
//! an icon, a mask, a label, a glyph, a battery. Nothing here keeps the surface
//! around — the brush holds it, and hover changes only move a sprite, so a
//! surface is built once and then reused for as long as it is displayed.
//!
//! The drawing itself is `muelle-canvas`'s. This file used to own a second
//! Direct2D wrapper (device, context, brush cache, text formats) next to the
//! canvas crate; that duplicate is what made "one render stack" untrue, since
//! two wrappers drift. What is left is the part that is genuinely the shell's:
//! *what* to draw for a dock tile, a menu-bar glyph or a battery gauge.

use std::{
    collections::BTreeMap,
    sync::{OnceLock, RwLock},
};

use crate::type_scale::BODY;
use anyhow::Result;
use muelle_canvas::{
    Align, Blend, Color, D2d, Device, Gradient, GradientStop, Paint, Path, Quality, Radius, Rect,
    TextStyle, Weight,
};
use muelle_config::IconPlateOverride;
use muelle_shell::icons::IconImage;
use muelle_ui::{
    ICON_CORNER_RATIO, ICON_PLATE_ART_SCALE, ICON_PLATE_DARK_BORDER, ICON_PLATE_DARK_BOTTOM,
    ICON_PLATE_DARK_SOLID, ICON_PLATE_DARK_TOP, ICON_PLATE_LIGHT_BORDER, ICON_PLATE_LIGHT_BOTTOM,
    ICON_PLATE_LIGHT_SOLID, ICON_PLATE_LIGHT_TOP,
};
use windows::UI::Composition::{CompositionDrawingSurface, CompositionSurfaceBrush, Compositor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlateKind {
    None,
    /// A sharp-cornered square tile: instead of wrapping it in a plate, crop to
    /// its own content and clip that to the shell's shared corner radius.
    Mask,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PlateMetrics {
    pub width: usize,
    pub height: usize,
    pub bbox_w: usize,
    pub bbox_h: usize,
    pub aspect: f32,
    pub bbox_fill: f32,
    pub q_corner: f32,
    pub bbox_corner: f32,
    /// Fraction of the pixels in the four corners of the content bbox — the
    /// area a rounded tile would leave empty (outside the shared corner
    /// radius) — that the icon paints opaque. A sharp square is ~1, a tile
    /// that already carries the shared rounded corner is ~0.
    pub corner_outside: f32,
    /// Median colour jump from the bbox's outermost pixel ring to a ring a few
    /// percent inside. A painted frame/border is a high value; a flat tile ~0.
    pub frame: f32,
    /// How many quantised colours cover 90% of the opaque pixels. Flat logo
    /// tiles need a handful; glossy artwork or photos need dozens.
    pub flat_bins: usize,
}

#[derive(Debug)]
struct IconPlatePolicy {
    enabled: bool,
    overrides: BTreeMap<String, IconPlateOverride>,
}

impl Default for IconPlatePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            overrides: BTreeMap::new(),
        }
    }
}

fn plate_policy() -> &'static RwLock<IconPlatePolicy> {
    static POLICY: OnceLock<RwLock<IconPlatePolicy>> = OnceLock::new();
    POLICY.get_or_init(|| RwLock::new(IconPlatePolicy::default()))
}

pub fn set_icon_plate_policy(enabled: bool, overrides: &BTreeMap<String, IconPlateOverride>) {
    let normalized: BTreeMap<String, IconPlateOverride> = overrides
        .iter()
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), *v))
        .collect();
    if let Ok(mut policy) = plate_policy().write() {
        policy.enabled = enabled;
        policy.overrides = normalized;
    }
}

pub fn effective_icon_plate(id: &str, icon: &IconImage) -> PlateKind {
    let key = id.trim().to_ascii_lowercase();
    let policy = match plate_policy().read() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !policy.enabled {
        return PlateKind::None;
    }
    let override_kind = policy.overrides.get(&key).copied();
    drop(policy);
    if dump_plate_enabled() {
        let metrics = plate_metrics(icon);
        let result = match override_kind {
            Some(IconPlateOverride::Off) => PlateKind::None,
            Some(IconPlateOverride::Mask) => PlateKind::Mask,
            Some(IconPlateOverride::On) => choose_plate_tone(icon),
            None => metrics
                .as_ref()
                .map_or(PlateKind::None, |m| decide_plate(icon, m)),
        };
        dump_plate_metrics(id, metrics, result);
        return result;
    }
    match override_kind {
        Some(IconPlateOverride::Off) => PlateKind::None,
        Some(IconPlateOverride::Mask) => PlateKind::Mask,
        Some(IconPlateOverride::On) => choose_plate_tone(icon),
        None => classify_icon_plate(icon),
    }
}

fn dump_plate_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("WINOVA_ICON_PLATE_DUMP").is_some())
}

/// Dev aid: `WINOVA_ICON_PLATE_DUMP=1` logs the classification metrics of every
/// icon the shell asks about to `%LOCALAPPDATA%\Winova\plate.log`.
fn dump_plate_metrics(id: &str, metrics: Option<PlateMetrics>, kind: PlateKind) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
        return;
    };
    let dir = dir.join("Winova");
    let _ = std::fs::create_dir_all(&dir);
    let detail = match metrics {
        Some(m) => format!(
            "bbox={}x{} aspect={:.2} fill={:.2} qcorner={:.2} bboxcorner={:.2} outside={:.2} frame={:.3} bins={}",
            m.bbox_w, m.bbox_h, m.aspect, m.bbox_fill, m.q_corner, m.bbox_corner, m.corner_outside,
            m.frame, m.flat_bins
        ),
        None => "no metrics".to_string(),
    };
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("plate.log"))
    {
        let _ = writeln!(file, "{kind:?} {id} {detail}");
    }
}

pub(crate) fn classify_icon_plate(icon: &IconImage) -> PlateKind {
    let Some(geom) = plate_geometry(icon) else {
        return PlateKind::None;
    };
    if geom.aspect > 1.95 {
        return PlateKind::None;
    }
    if geom.bbox_fill >= 0.82 && geom.bbox_corner >= 0.40 {
        if geom.aspect <= 1.08 && geom.corner_outside >= 0.60 {
            if geom.bbox_fill >= 0.95 {
                let (frame, flat_bins) =
                    measure_frame_and_flat_bins(icon, geom.min_x, geom.min_y, geom.max_x, geom.max_y);
                return if frame < 0.05 && flat_bins <= 15 {
                    PlateKind::Mask
                } else {
                    PlateKind::None
                };
            }
            if geom.bbox_fill < 0.90 {
                return choose_plate_tone(icon);
            }
        }
        return PlateKind::None;
    }
    choose_plate_tone(icon)
}

struct PlateGeometry {
    width: usize,
    height: usize,
    min_x: usize,
    min_y: usize,
    max_x: usize,
    max_y: usize,
    bbox_w: usize,
    bbox_h: usize,
    aspect: f32,
    bbox_fill: f32,
    q_corner: f32,
    bbox_corner: f32,
    corner_outside: f32,
}

fn plate_geometry(icon: &IconImage) -> Option<PlateGeometry> {
    let (w, h) = (icon.width as usize, icon.height as usize);
    if w < 8 || h < 8 || icon.bgra.len() != w * h * 4 {
        return None;
    }
    let r = w as f32 * ICON_CORNER_RATIO;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut opaque = 0usize;
    let mut q_corner_total = 0usize;
    let mut q_corner_opaque = 0usize;

    for y in 0..h {
        let row = y * w * 4;
        let fy = y as f32 + 0.5;
        let ny = (fy - half_h).abs() / half_h;
        let dy = ((fy - half_h).abs() - (half_h - r)).max(0.0);
        for x in 0..w {
            let a = icon.bgra[row + x * 4 + 3];
            if a >= 128 {
                opaque += 1;
                if x < min_x {
                    min_x = x;
                }
                if x > max_x {
                    max_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if y > max_y {
                    max_y = y;
                }
            }
            let fx = x as f32 + 0.5;
            let dx = ((fx - half_w).abs() - (half_w - r)).max(0.0);
            let dist = dx.hypot(dy) - r;
            if dist <= -2.0 {
                let nx = (fx - half_w).abs() / half_w;
                if nx > 0.60 && ny > 0.60 {
                    q_corner_total += 1;
                    if a >= 128 {
                        q_corner_opaque += 1;
                    }
                }
            }
        }
    }

    if opaque == 0 || max_x < min_x || max_y < min_y {
        return None;
    }

    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let aspect = (bw.max(bh) as f32) / (bw.min(bh).max(1) as f32);
    let bbox_fill = opaque as f32 / ((bw * bh).max(1) as f32);
    let q_corner = q_corner_opaque as f32 / (q_corner_total.max(1) as f32);

    // Sample 4 small 5x5 patches inset 8% inside the tight bounding box corners.
    let mut bbox_corner_total = 0usize;
    let mut bbox_corner_opaque = 0usize;
    let inset_x = (bw as f32 * 0.08) as usize;
    let inset_y = (bh as f32 * 0.08) as usize;
    for cy in [min_y + inset_y, max_y.saturating_sub(inset_y)] {
        for cx in [min_x + inset_x, max_x.saturating_sub(inset_x)] {
            for dy in -2isize..=2 {
                let yy = (cy as isize + dy).clamp(0, h as isize - 1) as usize;
                for dx in -2isize..=2 {
                    let xx = (cx as isize + dx).clamp(0, w as isize - 1) as usize;
                    bbox_corner_total += 1;
                    if icon.bgra[(yy * w + xx) * 4 + 3] >= 128 {
                        bbox_corner_opaque += 1;
                    }
                }
            }
        }
    }
    let bbox_corner = bbox_corner_opaque as f32 / (bbox_corner_total.max(1) as f32);

    // Pixels in the corners of the content bbox that a rounded tile with the
    // shared corner radius would leave empty. A sharp square paints them; a
    // tile that already has its own rounded corner does not.
    let rr = ICON_CORNER_RATIO * bw.min(bh) as f32;
    let bbox_half_w = bw as f32 * 0.5;
    let bbox_half_h = bh as f32 * 0.5;
    let mut corner_total = 0usize;
    let mut corner_opaque = 0usize;
    for y in min_y..=max_y {
        let ly = (y - min_y) as f32 + 0.5;
        let dy = ((ly - bbox_half_h).abs() - (bbox_half_h - rr)).max(0.0);
        for x in min_x..=max_x {
            let lx = (x - min_x) as f32 + 0.5;
            let dx = ((lx - bbox_half_w).abs() - (bbox_half_w - rr)).max(0.0);
            if dx.hypot(dy) - rr > 1.5 {
                corner_total += 1;
                if icon.bgra[(y * w + x) * 4 + 3] >= 128 {
                    corner_opaque += 1;
                }
            }
        }
    }
    let corner_outside = corner_opaque as f32 / (corner_total.max(1) as f32);

    Some(PlateGeometry {
        width: w,
        height: h,
        min_x,
        min_y,
        max_x,
        max_y,
        bbox_w: bw,
        bbox_h: bh,
        aspect,
        bbox_fill,
        q_corner,
        bbox_corner,
        corner_outside,
    })
}

fn measure_frame_and_flat_bins(
    icon: &IconImage,
    min_x: usize,
    min_y: usize,
    max_x: usize,
    max_y: usize,
) -> (f32, usize) {
    let w = icon.width as usize;
    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;

    // Frame/border test: compare the outer pixel ring of the bbox with a ring
    // a few percent inside it, along every edge.
    let frame_inset = (bw.min(bh) as f32 * 0.04).round() as usize;
    let frame_inset = frame_inset.max(3);
    let mut frame_diffs = Vec::with_capacity((bw + bh) * 2);
    let mut push_frame = |a: (usize, usize), b: (usize, usize)| {
        let ia = (a.1 * w + a.0) * 4;
        let ib = (b.1 * w + b.0) * 4;
        let (aa, ab) = (icon.bgra[ia + 3], icon.bgra[ib + 3]);
        if aa < 128 || ab < 128 {
            return;
        }
        let mut d = 0.0f32;
        for channel in 0..3 {
            let ca = (f32::from(icon.bgra[ia + channel]) * 255.0 / f32::from(aa)).min(255.0);
            let cb = (f32::from(icon.bgra[ib + channel]) * 255.0 / f32::from(ab)).min(255.0);
            d += (ca - cb) * (ca - cb);
        }
        frame_diffs.push(d.sqrt() / 441.67);
    };
    for x in min_x + 2..max_x {
        push_frame((x, min_y), (x, (min_y + frame_inset).min(max_y)));
        push_frame((x, max_y), (x, max_y.saturating_sub(frame_inset).max(min_y)));
    }
    for y in min_y + 2..max_y {
        push_frame((min_x, y), ((min_x + frame_inset).min(max_x), y));
        push_frame((max_x, y), (max_x.saturating_sub(frame_inset).max(min_x), y));
    }
    let frame = if frame_diffs.is_empty() {
        0.0
    } else {
        frame_diffs.sort_by(|a, b| a.total_cmp(b));
        frame_diffs[frame_diffs.len() / 2]
    };

    // Flatness: quantised colour bins needed to cover 90% of opaque pixels.
    let mut bins = [0u32; 4096];
    let mut colored = 0u32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let index = (y * w + x) * 4;
            let a = icon.bgra[index + 3];
            if a < 128 {
                continue;
            }
            let af = f32::from(a);
            let channels = [
                (f32::from(icon.bgra[index + 2]) * 255.0 / af).min(255.0) as u8,
                (f32::from(icon.bgra[index + 1]) * 255.0 / af).min(255.0) as u8,
                (f32::from(icon.bgra[index]) * 255.0 / af).min(255.0) as u8,
            ];
            let key = (usize::from(channels[0] >> 4) << 8)
                | (usize::from(channels[1] >> 4) << 4)
                | usize::from(channels[2] >> 4);
            bins[key] += 1;
            colored += 1;
        }
    }
    bins.sort_unstable_by(|a, b| b.cmp(a));
    let mut covered = 0u32;
    let mut flat_bins = 0usize;
    for count in bins {
        if count == 0 {
            break;
        }
        covered += count;
        flat_bins += 1;
        if covered * 10 >= colored * 9 {
            break;
        }
    }
    (frame, flat_bins)
}

pub(crate) fn plate_metrics(icon: &IconImage) -> Option<PlateMetrics> {
    let geom = plate_geometry(icon)?;
    let (frame, flat_bins) =
        measure_frame_and_flat_bins(icon, geom.min_x, geom.min_y, geom.max_x, geom.max_y);
    Some(PlateMetrics {
        width: geom.width,
        height: geom.height,
        bbox_w: geom.bbox_w,
        bbox_h: geom.bbox_h,
        aspect: geom.aspect,
        bbox_fill: geom.bbox_fill,
        q_corner: geom.q_corner,
        bbox_corner: geom.bbox_corner,
        corner_outside: geom.corner_outside,
        frame,
        flat_bins,
    })
}

fn opaque_bounds(icon: &IconImage) -> Option<(usize, usize, usize, usize)> {
    let (w, h) = (icon.width as usize, icon.height as usize);
    if w == 0 || h == 0 || icon.bgra.len() != w * h * 4 {
        return None;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0usize, 0usize);
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if icon.bgra[(y * w + x) * 4 + 3] >= 128 {
                any = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    any.then_some((min_x, min_y, max_x - min_x + 1, max_y - min_y + 1))
}

fn decide_plate(icon: &IconImage, m: &PlateMetrics) -> PlateKind {
    if m.aspect > 1.95 {
        return PlateKind::None;
    }
    // A full-bleed bbox (opaque corners): either an app whose artwork already
    // owns its tile, or a sharp square. A near-square whose corners are painted
    // past the shared corner radius is the native-square case: solid ones are
    // cropped and masked; a not-quite-solid silhouette whose lobes still reach
    // the corners (e.g. PC Manager) is an emblem that deserves the plate.
    if m.bbox_fill >= 0.82 && m.bbox_corner >= 0.40 {
        if m.aspect <= 1.08 && m.corner_outside >= 0.60 {
            if m.bbox_fill >= 0.95 {
                // Native sharp square: only mask it when it is a flat logo
                // tile with no painted frame. A framed icon, glossy artwork or
                // photo cover would look wrong with its corners cut off.
                return if m.frame < 0.05 && m.flat_bins <= 15 {
                    PlateKind::Mask
                } else {
                    PlateKind::None
                };
            }
            if m.bbox_fill < 0.90 {
                return choose_plate_tone(icon);
            }
        }
        return PlateKind::None;
    }
    choose_plate_tone(icon)
}

fn choose_plate_tone(icon: &IconImage) -> PlateKind {
    let mut count = 0usize;
    let mut lum_sum = 0.0f32;
    let mut sat_sum = 0.0f32;
    let mut near_white = 0usize;

    for px in icon.bgra.as_chunks::<4>().0 {
        let a = px[3];
        if a < 128 {
            continue;
        }
        let af = f32::from(a) / 255.0;
        let b = (f32::from(px[0]) / af).min(255.0);
        let g = (f32::from(px[1]) / af).min(255.0);
        let r = (f32::from(px[2]) / af).min(255.0);
        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let sat = (max_c - min_c) / max_c.max(1.0);
        lum_sum += lum;
        sat_sum += sat;
        count += 1;
        if lum >= 215.0 && sat <= 0.20 {
            near_white += 1;
        }
    }

    if count == 0 {
        return PlateKind::Light;
    }
    let avg_lum = lum_sum / count as f32;
    let avg_sat = sat_sum / count as f32;
    let near_white_ratio = near_white as f32 / count as f32;

    if (avg_lum >= 205.0 && avg_sat <= 0.25) || near_white_ratio >= 0.55 {
        PlateKind::Dark
    } else {
        PlateKind::Light
    }
}

/// A label measured but not drawn: the string, and the box it occupies.
pub struct TextRun {
    pub text: String,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone)]
pub struct LabelBrush {
    pub brush: CompositionSurfaceBrush,
    pub width: f32,
    pub height: f32,
}

/// Logical pixels of padding around a desktop caption, reserved for its halo.
/// The caller shifts the visual up by this much so the glyphs land on `y`.
/// Keep it wider than the outermost ring: a ring that reaches the surface edge
/// is cut into a straight line and the halo reads as clipped.
pub const LABEL_HALO_PAD: f32 = 7.5;

/// The Launchpad mark: nine soft tiles on one rounded plate, from
/// `sample/launch-pad.png` by way of `scripts/bake-launchpad.py`.
///
/// It is a picture, not a drawing. The artwork's blur is wide and its white
/// plate is what keeps the tiles apart — cutting the plate away merged them into
/// a single block — so the picture is kept and only its colour is tuned. The
/// bake writes 192² premultiplied BGRA, the same format the menu-bar symbols
/// use, which is a plain `canvas.image` here and needs no decode at run time.
const LAUNCHPAD: &[u8] = include_bytes!("../assets/launchpad.bin");
const LAUNCHPAD_SIDE: u32 = 192;

#[derive(Clone)]
pub struct Gfx {
    pub compositor: Compositor,
    device: Device,
    /// Every text run this shell has already rasterised, keyed by everything
    /// that affects the pixels. The menu bar rebuilds its whole tree when one
    /// label changes — the clock, once a minute — and re-rasterising a dozen
    /// unchanged labels took close to a second. A brush is a surface the
    /// compositor owns, so a cached one can be handed to a new visual as is.
    text_cache: std::cell::RefCell<std::collections::HashMap<TextKey, LabelBrush>>,
}

/// What makes a rasterised label distinct. Floats are compared in thousandths
/// so a scale that lands the same way hits the same entry.
#[derive(Clone, PartialEq, Eq, Hash)]
struct TextKey {
    family: &'static str,
    text: String,
    scale: i32,
    size: i32,
    weight: Weight,
    ink: Ink,
    fitted: i32,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        let device = Device::new()?;
        let compositor = device.compositor.clone();
        Ok(Self {
            compositor,
            device,
            text_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
        })
    }

    /// Whether drawing runs on the GPU. False means WARP picked up the device
    /// and every surface costs CPU instead.
    pub fn hardware(&self) -> bool {
        self.device.hardware()
    }

    /// The device that owns every surface this shell draws into. One device for
    /// all windows is what lets a surface move between them, and what a future
    /// compute or ray traced layer will ask for a surface from.
    #[allow(dead_code)]
    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Creates a `width` × `height` surface, draws on it, and returns it as a
    /// brush for a visual.
    pub(crate) fn draw(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&D2d) -> Result<()>,
    ) -> Result<CompositionSurfaceBrush> {
        let surface = self.draw_surface(width, height, paint)?;
        Ok(self.compositor.CreateSurfaceBrushWithSurface(&surface)?)
    }

    fn draw_surface(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&D2d) -> Result<()>,
    ) -> Result<CompositionDrawingSurface> {
        self.device.paint_surface(width, height, paint)
    }

    /// A picture of the desktop as a visual's fill.
    ///
    /// This is the shell's own glass: the picture is taken by
    /// `backdrop::capture`, already blurred, and lives inside the card's own
    /// visual tree. Drawn here it fades with the card; DWM's window-level
    /// backdrop cannot, which is what left an empty frosted plate on the first
    /// frame and again on the way out.
    /// `width` × `height` is the size the brush will be drawn at, in pixels:
    /// the picture arrives downscaled (`backdrop::DOWNSCALE`), and it is scaled
    /// up *here*, into a surface of the right size. Sizing the sprite to the
    /// downscaled picture instead drew a quarter-size copy of the desktop in
    /// the card's corner — the "misaligned, unblurred" glass.
    pub(crate) fn picture_brush(
        &self,
        glass: &crate::backdrop::Glass,
        width: u32,
        height: u32,
    ) -> Result<CompositionSurfaceBrush> {
        let (width, height) = (width.max(1), height.max(1));
        self.draw(width, height, |d2d| {
            d2d.image(
                &glass.bgra,
                glass.width,
                glass.height,
                Rect::new(0.0, 0.0, width as f32, height as f32),
                Quality::Linear,
            )
        })
    }

    /// Baked square artwork with its transparent margin trimmed, drawn at the
    /// full tile size while keeping its own silhouette (no extra corner mask).
    pub fn trimmed_artwork_brush(
        &self,
        icon: &IconImage,
        side: u32,
    ) -> Result<CompositionSurfaceBrush> {
        let Some((min_x, min_y, bw, bh)) = opaque_bounds(icon) else {
            return self.icon_brush(icon, side);
        };
        let w = icon.width as usize;
        let mut cropped = vec![0u8; bw * bh * 4];
        for row in 0..bh {
            let src = ((min_y + row) * w + min_x) * 4;
            let dst = row * bw * 4;
            cropped[dst..dst + bw * 4].copy_from_slice(&icon.bgra[src..src + bw * 4]);
        }
        let size = side as f32;
        // Cover-fit to the full tile so the silhouette matches other Dock icons.
        let scale = (size / bw as f32).max(size / bh as f32);
        let (dw, dh) = (bw as f32 * scale, bh as f32 * scale);
        let dest = Rect::new((size - dw) * 0.5, (size - dh) * 0.5, dw, dh);
        self.draw(side, side, |canvas| {
            canvas.image(&cropped, bw as u32, bh as u32, dest, Quality::Cubic)
        })
    }

    pub fn icon_brush(&self, icon: &IconImage, side: u32) -> Result<CompositionSurfaceBrush> {
        // App icons carry their own corner radius, and the ones the shell pads
        // or rescales come back with a staircase bevel instead. One radius for
        // every icon puts them in the same shape, next to each other and next
        // to the dock's own corners.
        let size = side as f32;
        let bounds = Rect::new(0.0, 0.0, size, size);
        self.draw(side, side, |canvas| {
            let mut mask = canvas.path()?;
            mask.rounded_rect(bounds, size * ICON_CORNER_RATIO);
            canvas.push_mask(&mask.build()?, bounds, 1.0)?;
            let painted = canvas.image(&icon.bgra, icon.width, icon.height, bounds, Quality::Cubic);
            canvas.pop_mask();
            painted
        })
    }

    /// Crops a sharp square icon to its own opaque content and clips it to the
    /// shared corner radius, at full tile size — no plate, no shrinking.
    fn masked_icon_brush(&self, icon: &IconImage, side: u32) -> Result<CompositionSurfaceBrush> {
        let Some((min_x, min_y, bw, bh)) = opaque_bounds(icon) else {
            return self.icon_brush(icon, side);
        };
        let (w, _) = (icon.width as usize, icon.height as usize);
        let mut cropped = vec![0u8; bw * bh * 4];
        for row in 0..bh {
            let src = ((min_y + row) * w + min_x) * 4;
            let dst = row * bw * 4;
            cropped[dst..dst + bw * 4].copy_from_slice(&icon.bgra[src..src + bw * 4]);
        }
        let size = side as f32;
        let bounds = Rect::new(0.0, 0.0, size, size);
        // Cover-fit so near-square sharp icons (aspect up to 1.08) fill the
        // rounded mask edge-to-edge without leaving a 1–2 px transparent seam.
        let scale = (size / bw as f32).max(size / bh as f32);
        let (dw, dh) = (bw as f32 * scale, bh as f32 * scale);
        let dest = Rect::new((size - dw) * 0.5, (size - dh) * 0.5, dw, dh);
        self.draw(side, side, |canvas| {
            let mut mask = canvas.path()?;
            mask.rounded_rect(bounds, size * ICON_CORNER_RATIO);
            canvas.push_mask(&mask.build()?, bounds, 1.0)?;
            let painted = canvas.image(&cropped, bw as u32, bh as u32, dest, Quality::Cubic);
            canvas.pop_mask();
            painted
        })
    }

    /// Renders an app icon for Dock or Launchpad, wrapping non-rectangular
    /// emblem/floating icons in an adaptive macOS-style rounded backplate.
    pub fn app_icon_brush(
        &self,
        id: &str,
        icon: &IconImage,
        side: u32,
    ) -> Result<CompositionSurfaceBrush> {
        let (top, bottom, solid, border) = match effective_icon_plate(id, icon) {
            PlateKind::Mask => return self.masked_icon_brush(icon, side),
            PlateKind::None => return self.icon_brush(icon, side),
            PlateKind::Light => (
                ICON_PLATE_LIGHT_TOP,
                ICON_PLATE_LIGHT_BOTTOM,
                ICON_PLATE_LIGHT_SOLID,
                ICON_PLATE_LIGHT_BORDER,
            ),
            PlateKind::Dark => (
                ICON_PLATE_DARK_TOP,
                ICON_PLATE_DARK_BOTTOM,
                ICON_PLATE_DARK_SOLID,
                ICON_PLATE_DARK_BORDER,
            ),
        };
        let size = side as f32;
        let radius = size * ICON_CORNER_RATIO;
        let bounds = Rect::new(0.0, 0.0, size, size);
        let full = crate::effects::tier().materials();
        let art = size * ICON_PLATE_ART_SCALE;
        let inset = (size - art) * 0.5;
        let art_rect = Rect::new(inset, inset, art, art);
        self.draw(side, side, |canvas| {
            let mut mask = canvas.path()?;
            mask.rounded_rect(bounds, radius);
            canvas.push_mask(&mask.build()?, bounds, 1.0)?;
            let fill = if full {
                Paint::Linear(Gradient::vertical(vec![
                    GradientStop {
                        at: 0.0,
                        color: top,
                    },
                    GradientStop {
                        at: 1.0,
                        color: bottom,
                    },
                ]))
            } else {
                Paint::solid(solid)
            };
            canvas.fill_rounded(bounds, Radius::circular(radius), &fill)?;
            let painted =
                canvas.image(&icon.bgra, icon.width, icon.height, art_rect, Quality::Cubic);
            if full {
                let border_rect = Rect::new(0.5, 0.5, (size - 1.0).max(0.0), (size - 1.0).max(0.0));
                let _ = canvas.stroke_rounded(
                    border_rect,
                    Radius::circular((radius - 0.5).max(0.0)),
                    &Paint::solid(border),
                    1.0,
                );
            }
            canvas.pop_mask();
            painted
        })
    }

    /// A monochrome menu-bar symbol baked from an SVG.
    ///
    /// The asset is 64×64 premultiplied BGRA (see `assets/symbols/*.bin`), so
    /// it stays sharp at any DPI when drawn down to `side`. No corner mask:
    /// these are line glyphs, not app icons. The white and black variants are
    /// baked separately, picked by the caller from the theme, which avoids
    /// tinting an effect stack just for two shades.
    pub fn symbol_brush(&self, data: &[u8], side: u32) -> Result<LabelBrush> {
        const SOURCE_SIDE: u32 = 64;
        let bounds = Rect::new(0.0, 0.0, side as f32, side as f32);
        let brush = self.draw(side, side, |canvas| {
            canvas.image(data, SOURCE_SIDE, SOURCE_SIDE, bounds, Quality::Cubic)
        })?;
        Ok(LabelBrush {
            brush,
            width: side as f32,
            height: side as f32,
        })
    }

    /// The same baked symbol in an arbitrary colour. The 64² source is
    /// premultiplied BGRA, so a tint is just the new colour scaled by each
    /// pixel's own alpha — no effect graph and no second bake per accent.
    pub fn symbol_brush_tinted(
        &self,
        data: &[u8],
        side: u32,
        color: windows::UI::Color,
    ) -> Result<LabelBrush> {
        let mut tinted = Vec::with_capacity(data.len());
        for pixel in data.chunks_exact(4) {
            let alpha = u16::from(pixel[3]);
            tinted.extend_from_slice(&[
                (u16::from(color.B) * alpha / 255) as u8,
                (u16::from(color.G) * alpha / 255) as u8,
                (u16::from(color.R) * alpha / 255) as u8,
                pixel[3],
            ]);
        }
        self.symbol_brush(&tinted, side)
    }

    /// A label in an arbitrary colour. The control centre's "on" state uses
    /// the accent for its text, without introducing a third ink into `Ink`.
    /// Width of `text` at `font_size`, in device pixels, without drawing it.
    ///
    /// The search field places its caret between characters: it needs the
    /// width of the text before the caret, and building a sprite just to read
    /// `LabelBrush::width` would leave one per measurement.
    pub fn text_width(&self, text: &str, scale: f32, font_size: f32) -> Result<f32> {
        let style = TextStyle::new(text_font(), font_size * scale).weight(Weight::Regular);
        Ok(self.measure(text, 4096.0, &style)?.width.ceil().max(0.0))
    }

    /// [`Self::text_brush_fitted`] in a palette colour. Secondary lines — the
    /// artist under a track, the note under the Wi-Fi name — are a grey step,
    /// not a second ink, so they cannot be expressed with `Ink`.
    pub fn text_brush_colored(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        color: windows::UI::Color,
    ) -> Result<LabelBrush> {
        let style = TextStyle::new(text_font(), font_size * scale).weight(weight);
        let measured = self.measure(text, 4096.0, &style)?;
        let width = measured.width.ceil().clamp(1.0, 4096.0);
        let height = measured.height.ceil().max(1.0);
        let ink = Color::from_rgba8(color.R, color.G, color.B, color.A);
        let brush = self.draw(width as u32, height as u32, |canvas| {
            canvas.text(
                text,
                Rect::new(0.0, 0.0, width, height),
                &style,
                &Paint::solid(ink),
            )
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// A surface holding `image` at its own size, to be shared by many brushes.
    pub fn image_surface(&self, image: &IconImage) -> Result<CompositionDrawingSurface> {
        let bounds = Rect::new(0.0, 0.0, image.width as f32, image.height as f32);
        self.draw_surface(image.width, image.height, |canvas| {
            // Drawn 1:1, so there is nothing to interpolate.
            canvas.image(
                &image.bgra,
                image.width,
                image.height,
                bounds,
                Quality::Nearest,
            )
        })
    }

    /// Creates a minimal opaque rounded rectangle (side `2·radius + 2`). A
    /// *nine-grid* brush stretches it to any width without repainting or
    /// distorting its corners during magnification.
    pub fn rounded_mask(&self, radius: f32) -> Result<CompositionSurfaceBrush> {
        let side = (2.0 * radius).ceil() + 2.0;
        self.draw(side as u32, side as u32, |canvas| {
            canvas.fill_rounded(
                Rect::new(0.0, 0.0, side, side),
                Radius::circular(radius),
                &Paint::solid(Color::WHITE),
            )
        })
    }

    /// Opaque island silhouette. The compact controls meet the screen edge
    /// with curved shoulders, while the popovers have rounded corners.
    pub fn island_mask(
        &self,
        width: f32,
        height: f32,
        scale: f32,
        attached: bool,
    ) -> Result<CompositionSurfaceBrush> {
        self.draw(width.ceil() as u32, height.ceil() as u32, |canvas| {
            if !attached {
                let radius = (18.0 * scale).min(width / 2.0).min(height / 2.0);
                return canvas.fill_rounded(
                    Rect::new(0.0, 0.0, width, height),
                    Radius::circular(radius),
                    &Paint::solid(Color::WHITE),
                );
            }
            let shoulder = (12.0 * scale).min(width / 5.0).min(height / 2.0);
            let corner = (22.0 * scale)
                .min(width / 2.0 - shoulder)
                .min(height - shoulder);
            let mut path = canvas.path()?;
            path.move_to(0.0, 0.0)
                .line_to(width, 0.0)
                .bezier_to(
                    (width - shoulder, 0.0),
                    (width - shoulder, shoulder * 0.7),
                    (width - shoulder, shoulder),
                )
                .line_to(width - shoulder, height - corner)
                .bezier_to(
                    (width - shoulder, height - corner * 0.35),
                    (width - shoulder - corner * 0.35, height),
                    (width - shoulder - corner, height),
                )
                .line_to(shoulder + corner, height)
                .bezier_to(
                    (shoulder + corner * 0.35, height),
                    (shoulder, height - corner * 0.35),
                    (shoulder, height - corner),
                )
                .line_to(shoulder, shoulder)
                .bezier_to((shoulder, shoulder * 0.7), (shoulder, 0.0), (0.0, 0.0))
                .close();
            canvas.fill_path(&path.build()?, &Paint::solid(Color::WHITE))
        })
    }

    /// `accent` stays the compositor's colour type: the caller reads it from
    /// the theme, which is shared with surfaces this file does not draw.
    pub fn usage_ring(
        &self,
        used_percent: Option<u8>,
        scale: f32,
        accent: windows::UI::Color,
    ) -> Result<LabelBrush> {
        let side = (18.0 * scale).round();
        let center = side / 2.0;
        let radius = center - 2.0 * scale;
        let stroke = (2.4 * scale).max(1.0);
        let ring = Rect::new(center - radius, center - radius, radius * 2.0, radius * 2.0);
        let brush = self.draw(side as u32, side as u32, |canvas| {
            canvas.stroke_ellipse(
                ring,
                &Paint::solid(Color::from_rgba8(135, 143, 153, 102)),
                stroke,
            )?;
            if let Some(percent) = used_percent {
                let tint = Color::from(accent).with_alpha(1.0);
                let steps = usize::from(percent) * 36 / 100;
                for index in 0..steps {
                    let start =
                        -std::f32::consts::FRAC_PI_2 + index as f32 * std::f32::consts::TAU / 36.0;
                    let end = start + std::f32::consts::TAU / 36.0;
                    canvas.line(
                        (center + radius * start.cos(), center + radius * start.sin()),
                        (center + radius * end.cos(), center + radius * end.sin()),
                        &Paint::solid(tint),
                        stroke,
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(LabelBrush {
            brush,
            width: side,
            height: side,
        })
    }

    /// Creates an app-name label: a dark pill (light in light theme) with a
    /// tail that grows out of its bottom edge.
    pub fn label_brush(&self, text: &str, scale: f32, light: bool) -> Result<LabelBrush> {
        let (pad_x, pad_y) = (11.0 * scale, 5.0 * scale);
        let (fill, ink) = if light {
            (
                Color::from_rgba8(245, 245, 247, 235),
                Color::from_rgba8(0, 0, 0, 224),
            )
        } else {
            (
                Color::from_rgba8(33, 33, 36, 219),
                Color::from_rgba8(255, 255, 255, 242),
            )
        };
        let style = TextStyle::new(text_font(), BODY * scale).weight(Weight::Medium);
        // Measured in a box far wider than any label, which is what "how wide
        // is this string" means without a wrap length.
        let measured = self.measure(text, 4096.0, &style)?;
        let body_height = (measured.height + 2.0 * pad_y).ceil();
        let width = (measured.width + 2.0 * pad_x).ceil();
        // The tail's length, as a share of the plate's height. Everything else
        // about the tail is derived from the plate's width and height inside
        // `bubble`, so the shape stays the same at any label size.
        let tail = body_height * TAIL_SHARE;
        let height = body_height + tail;
        // One spare pixel on each axis: the outline runs to the surface edge,
        // and a pixel row that starts at the very boundary clips the coverage
        // that would round the tail's tip and the plate's corners off.
        let brush = self.draw(width as u32 + 1, height as u32 + 1, |canvas| {
            let outline = bubble(canvas, width, body_height, tail)?;
            canvas.fill_path(&outline, &Paint::solid(fill))?;
            canvas.text(
                text,
                Rect::new(
                    pad_x,
                    pad_y,
                    measured.width.max(1.0),
                    measured.height.max(1.0),
                ),
                &style,
                &Paint::solid(ink),
            )
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// Shared temporary app tile while a shell icon is loading or unavailable.
    pub fn placeholder_brush(&self, side: u32, light: bool) -> Result<CompositionSurfaceBrush> {
        let size = side as f32;
        self.draw(side, side, |canvas| {
            let shade: f32 = if light { 0.72 } else { 0.36 };
            let level = (shade * 255.0).round() as u8;
            canvas.fill_rounded(
                Rect::new(size * 0.08, size * 0.08, size * 0.84, size * 0.84),
                Radius::circular(size * 0.18),
                &Paint::solid(Color::from_rgba8(level, level, level, 255)),
            )?;
            canvas.stroke_rounded(
                Rect::new(size * 0.27, size * 0.28, size * 0.46, size * 0.44),
                Radius::circular(size * 0.04),
                &Paint::solid(Color::from_rgba8(255, 255, 255, 179)),
                (size * 0.035).max(1.0),
            )
        })
    }

    /// Launchpad tile: the Winova mark on a glacier tile.
    pub fn start_brush(&self, side: u32) -> Result<CompositionSurfaceBrush> {
        let size = side as f32;
        self.draw(side, side, |canvas| {
            canvas.image(
                LAUNCHPAD,
                LAUNCHPAD_SIDE,
                LAUNCHPAD_SIDE,
                Rect::new(0.0, 0.0, size, size),
                Quality::Cubic,
            )
        })
    }

    /// Plain text on a transparent background (menu bar).
    pub fn text_brush(&self, text: &str, scale: f32, bold: bool, ink: Ink) -> Result<LabelBrush> {
        self.text_brush_sized(text, scale, BODY, bold, ink)
    }

    /// Text at a chosen logical font size for the expanded usage panel.
    pub fn text_brush_sized(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        bold: bool,
        ink: Ink,
    ) -> Result<LabelBrush> {
        self.draw_text_brush(text, scale, font_size, Self::weight_of(bold), ink, None)
    }

    /// A label at a chosen weight: menus set their labels one step heavier than
    /// body text so the text itself is the emphasis.
    pub fn text_brush_weighted(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        ink: Ink,
    ) -> Result<LabelBrush> {
        self.draw_text_brush(text, scale, font_size, weight, ink, None)
    }

    /// A desktop icon caption: white glyphs over a baked dark halo.
    ///
    /// The halo is drawn *into* the surface rather than stacked as several
    /// offset visuals. Composition copies are full sprites with hard edges, so
    /// four of them around a letter make a second, harder letter and the text
    /// smears; an unmasked `DropShadow` follows the visual's bounds and prints
    /// a dark plate behind the line. Here the same glyphs are painted once at
    /// full strength and then again in fading rings around them. The rings
    /// overlap into a smooth falloff, the surface keeps that softness at any
    /// DPI, and the whole caption costs one visual.
    pub fn caption_brush(&self, text: &str, scale: f32, font_size: f32) -> Result<LabelBrush> {
        let style = TextStyle::new(text_font(), font_size * scale);
        let inner = self.measure(text, 4096.0, &style)?;
        let pad = LABEL_HALO_PAD * scale;
        let inner_w = inner.width.ceil().clamp(1.0, 4096.0);
        let inner_h = inner.height.ceil().max(1.0);
        // The layout box is a little wider than the measured glyphs: at exactly
        // the measured width DirectWrite's trimming cut the outermost pixel
        // into a straight edge, which showed up on the halo as a clipped rim.
        let box_w = inner_w + 4.0 * scale;
        let box_h = inner_h + 2.0 * scale;
        // That slack sits inside the brush on the right only when the run is
        // laid out from the box's left edge, which is what `Align::Left` (the
        // default) does — and the caption is then centred on the box, not on
        // its glyphs, so every label sat two logical pixels left of the icon
        // above it. Start the run half the slack in so the glyphs, and the
        // halo drawn around them, are centred in the brush.
        let text_x = pad + (box_w - inner_w) / 2.0;
        let width = (box_w + pad * 2.0).ceil();
        let height = (box_h + pad * 2.0).ceil();
        let dark = Color::from_rgba8(0, 0, 0, 255);
        let light = Ink::Light.color();
        let brush = self.draw(width as u32, height as u32, |canvas| {
            // Rings of the same glyph, at fractional offsets so DirectWrite's
            // own antialiasing does the softening. Many faint rings instead of
            // a few dark ones: a strong inner ring read as a hard cut-out and
            // the weak outer one disappeared all at once. The alphas add up to
            // a gentle rim next to the glyph and fade away over several pixels.
            let fall = 0.6 * scale;
            for (radius, alpha, spokes) in [
                (0.0_f32, 0.13_f32, 1_u32),
                (1.0, 0.08, 12),
                (2.0, 0.055, 16),
                (3.0, 0.035, 20),
                (4.2, 0.020, 24),
                (5.4, 0.010, 24),
            ] {
                for spoke in 0..spokes {
                    let angle = 2.0 * std::f32::consts::PI * spoke as f32 / spokes as f32;
                    let dx = radius * scale * angle.cos();
                    let dy = radius * scale * angle.sin() + fall;
                    let bounds =
                        Rect::new(text_x + dx, pad + dy, text_x + dx + box_w, pad + dy + box_h);
                    canvas.text(text, bounds, &style, &Paint::solid(dark.with_alpha(alpha)))?;
                }
            }
            canvas.text(
                text,
                Rect::new(text_x, pad, text_x + box_w, pad + box_h),
                &style,
                &Paint::solid(light),
            )
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// Single line, elided to the available physical width.
    pub fn text_brush_fitted(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        bold: bool,
        ink: Ink,
        max_width: f32,
    ) -> Result<LabelBrush> {
        self.draw_text_brush(
            text,
            scale,
            font_size,
            Self::weight_of(bold),
            ink,
            Some(max_width),
        )
    }

    /// [`Self::text_brush_fitted`] at a chosen weight: a menu label elided to
    /// the panel's column instead of being allowed to widen it.
    pub fn text_brush_weighted_fitted(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        ink: Ink,
        max_width: f32,
    ) -> Result<LabelBrush> {
        self.draw_text_brush(text, scale, font_size, weight, ink, Some(max_width))
    }

    /// The thumbnail glyph a clipboard card wears: a 24-unit drawing stroked
    /// at 1.5 into a `side`-pixel box.
    ///
    /// Line art rather than filled shapes, and drawn here rather than baked
    /// into `assets/symbols`: the shelf's cards can appear at any DPI, and a
    /// stroke scales without a resample. The set is the one the panel's design
    /// calls for — a document, a pair of code brackets, a terminal prompt, a
    /// folder — picked from what the entry *is*, not from its app.
    pub fn clip_glyph_brush(
        &self,
        glyph: ClipGlyph,
        side: f32,
        color: windows::UI::Color,
    ) -> Result<LabelBrush> {
        let side = side.round().max(8.0);
        let k = side / 24.0;
        // 1.5 units of the 24-unit box, carried into device pixels with the art.
        let stroke = (1.5 * k).max(1.0);
        let paint = Paint::solid(Color::from_rgba8(color.R, color.G, color.B, color.A));
        let at = |x: f32, y: f32| (x * k, y * k);
        let brush = self.draw(side as u32, side as u32, move |canvas| match glyph {
            ClipGlyph::Doc => {
                canvas.stroke_rounded(
                    Rect::new(6.0 * k, 4.2 * k, 12.0 * k, 15.8 * k),
                    Radius::circular(2.4 * k),
                    &paint,
                    stroke,
                )?;
                for (line, width) in [(9.6f32, 6.0f32), (13.0, 6.0), (16.4, 3.6)] {
                    let a = at(9.0, line);
                    let b = at(9.0 + width, line);
                    canvas.stroke_polyline(&[a, b], &paint, stroke)?;
                }
                Ok(())
            }
            ClipGlyph::Code => {
                canvas.stroke_polyline(
                    &[at(9.0, 7.4), at(4.6, 12.0), at(9.0, 16.6)],
                    &paint,
                    stroke,
                )?;
                canvas.stroke_polyline(
                    &[at(15.0, 7.4), at(19.4, 12.0), at(15.0, 16.6)],
                    &paint,
                    stroke,
                )
            }
            ClipGlyph::Terminal => {
                canvas.stroke_polyline(
                    &[at(5.6, 8.2), at(9.0, 12.0), at(5.6, 15.8)],
                    &paint,
                    stroke,
                )?;
                canvas.stroke_polyline(&[at(11.4, 15.8), at(18.4, 15.8)], &paint, stroke)
            }
            ClipGlyph::Folder => canvas.stroke_polygon(
                &[
                    at(3.6, 7.4),
                    at(8.8, 7.4),
                    at(10.8, 9.4),
                    at(20.4, 9.4),
                    at(20.4, 18.6),
                    at(3.6, 18.6),
                ],
                &paint,
                stroke,
            ),
            ClipGlyph::Link => {
                // A chain: one diagonal bar, two hooks. Each hook is a half
                // circle, sampled rather than fitted — at 22 px a segment is
                // under a pixel, and a cubic that is off by a hair reads worse
                // than one that is provably round.
                canvas.stroke_polyline(&[at(9.4, 14.6), at(14.6, 9.4)], &paint, stroke)?;
                for (tail, start, end, tip, out) in [
                    (
                        (7.2f32, 12.4f32),
                        (5.4, 14.2),
                        (10.2, 19.0),
                        (12.0, 17.2),
                        (-0.707, 0.707),
                    ),
                    (
                        (16.8, 11.6),
                        (18.6, 9.8),
                        (13.8, 5.0),
                        (12.0, 6.8),
                        (0.707, -0.707),
                    ),
                ] {
                    let mut points = vec![at(tail.0, tail.1), at(start.0, start.1)];
                    points.extend(
                        half_circle((start.0 * k, start.1 * k), (end.0 * k, end.1 * k), out, 12)
                            .into_iter()
                            .skip(1),
                    );
                    points.push(at(tip.0, tip.1));
                    canvas.stroke_polyline(&points, &paint, stroke)?;
                }
                Ok(())
            }
            ClipGlyph::Grid => {
                for (x, y) in [(4.0f32, 4.0f32), (13.6, 4.0), (4.0, 13.6), (13.6, 13.6)] {
                    canvas.stroke_rounded(
                        Rect::new(x * k, y * k, 6.4 * k, 6.4 * k),
                        Radius::circular(1.6 * k),
                        &paint,
                        stroke,
                    )?;
                }
                Ok(())
            }
            ClipGlyph::Picture => {
                canvas.stroke_rounded(
                    Rect::new(4.0 * k, 5.6 * k, 16.0 * k, 12.8 * k),
                    Radius::circular(2.2 * k),
                    &paint,
                    stroke,
                )?;
                // One horizon, two peaks: at this size a mountain reads as a
                // picture, where a sun and a hill read as a smudge.
                canvas.stroke_polyline(
                    &[
                        at(6.4, 16.2),
                        at(10.2, 11.4),
                        at(13.2, 14.4),
                        at(16.0, 11.8),
                        at(18.6, 14.6),
                    ],
                    &paint,
                    stroke,
                )
            }
            ClipGlyph::Pin => {
                // A balloon on a stem. A literal pushpin at 22 px is a diagonal
                // line with a blob on it, which is what a smudge looks like; a
                // round head over a narrowing neck reads as "keeping something"
                // at any size the tile and the pill use.
                canvas.stroke_ellipse(
                    Rect::new(8.2 * k, 3.4 * k, 7.6 * k, 7.6 * k),
                    &paint,
                    stroke,
                )?;
                canvas.stroke_polyline(
                    &[at(7.2, 10.2), at(12.0, 14.0), at(16.8, 10.2)],
                    &paint,
                    stroke,
                )?;
                canvas.stroke_polyline(&[at(12.0, 14.0), at(12.0, 20.0)], &paint, stroke)
            }
        })?;
        Ok(LabelBrush {
            brush,
            width: side,
            height: side,
        })
    }

    /// A decoded picture, scaled into `frame` and clipped to `tile` with a
    /// rounded mask — a thumbnail, not a picture in a box.
    ///
    /// `frame` may overhang `tile`: that is how the picture is cropped to fill
    /// rather than letterboxed. The mask is the tile, so what hangs over is
    /// thrown away.
    pub fn image_brush_masked(
        &self,
        bgra: &[u8],
        source_width: u32,
        source_height: u32,
        frame: Rect,
        tile: Rect,
        radius: f32,
    ) -> Result<LabelBrush> {
        // The surface is the tile, not a square made of its width: a portrait
        // picture in a 120×360 tile was drawn on a 120×120 surface and came out
        // as its top quarter — the red end of the preview simply was not there.
        let width = tile.width.max(1.0);
        let height = tile.height.max(1.0);
        let brush = self.draw(width as u32, height as u32, move |canvas| {
            let mut mask = canvas.path()?;
            mask.rounded_rect(tile, radius);
            canvas.push_mask(&mask.build()?, tile, 1.0)?;
            let painted = canvas.image(bgra, source_width, source_height, frame, Quality::Cubic);
            canvas.pop_mask();
            painted
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// Renders a minimized window's bitmap into a rounded dock-tile surface so
    /// the compositor moves and scales it in lockstep with icons and badges.
    pub fn window_thumbnail_brush(
        &self,
        image: &IconImage,
        side: u32,
        light: bool,
    ) -> Result<CompositionSurfaceBrush> {
        let side = side.max(1);
        let side_f = side as f32;
        let inset = side_f * 0.06;
        let max_dim = (side_f - inset * 2.0).max(1.0);
        let src_w = image.width.max(1) as f32;
        let src_h = image.height.max(1) as f32;
        let scale = (max_dim / src_w).min(max_dim / src_h);
        let fit_w = (src_w * scale).max(1.0);
        let fit_h = (src_h * scale).max(1.0);
        let frame = Rect::new(
            (side_f - fit_w) / 2.0,
            (side_f - fit_h) / 2.0,
            fit_w,
            fit_h,
        );
        let radius = (side_f * 0.09).clamp(3.0, 8.0);
        let border = if light {
            Color::from_rgba8(0, 0, 0, 38)
        } else {
            Color::from_rgba8(255, 255, 255, 52)
        };
        self.draw(side, side, |canvas| {
            let mut mask = canvas.path()?;
            mask.rounded_rect(frame, radius);
            canvas.push_mask(&mask.build()?, frame, 1.0)?;
            let painted =
                canvas.image(&image.bgra, image.width, image.height, frame, Quality::Cubic);
            canvas.pop_mask();
            painted?;
            canvas.stroke_rounded(
                frame,
                Radius::circular(radius),
                &Paint::solid(border),
                1.0,
            )
        })
    }

    /// A label wrapped into at most `lines` lines.
    ///
    /// The box is exactly `lines` line-heights tall, which is the whole trick:
    /// DirectWrite keeps laying out past the bottom, and anything below the box
    /// is thrown away by the surface. A third line therefore disappears
    /// *between* lines instead of being sliced through the middle of a glyph,
    /// which is what reads as a rendering fault rather than as truncation.
    ///
    /// The line height comes from a one-line probe, not from measuring the
    /// paragraph: a wrapped measurement is the height of *all* its lines, so
    /// using it as one line made the box as tall as the text it was clipping.
    pub fn text_brush_clamped(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        color: windows::UI::Color,
        max_width: f32,
        lines: usize,
    ) -> Result<LabelBrush> {
        let text = text.replace(['\t', '\n', '\r', '\u{85}'], " ");
        let box_width = max_width.floor().max(1.0);
        let style = TextStyle::new(text_font(), font_size * scale)
            .weight(weight)
            .wrap();
        let line = self
            .measure("Mg", box_width, &style)?
            .height
            .ceil()
            .max(1.0);
        let box_height = (line * lines.max(1) as f32).ceil().max(1.0);
        let ink = Color::from_rgba8(color.R, color.G, color.B, color.A);
        let brush = self.draw(box_width as u32, box_height as u32, |canvas| {
            canvas.text(
                &text,
                Rect::new(0.0, 0.0, box_width, box_height),
                &style,
                &Paint::solid(ink),
            )
        })?;
        Ok(LabelBrush {
            brush,
            width: box_width,
            height: box_height,
        })
    }

    pub fn text_brush_colored_fitted(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        color: windows::UI::Color,
        max_width: f32,
    ) -> Result<LabelBrush> {
        let text = text.replace(['\t', '\n', '\r', '\u{85}'], " ");
        let box_width = max_width.floor().max(1.0);
        let style = TextStyle::new(text_font(), font_size * scale).weight(weight);
        let measured = self.measure(&text, box_width, &style)?;
        let width = measured.width.ceil().clamp(1.0, box_width);
        let height = measured.height.ceil().max(1.0);
        let ink = Color::from_rgba8(color.R, color.G, color.B, color.A);
        let brush = self.draw(width as u32, height as u32, |canvas| {
            canvas.text(
                &text,
                Rect::new(0.0, 0.0, box_width, height),
                &style,
                &Paint::solid(ink),
            )
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// The weight the older `bold: bool` entry points ask for.
    fn weight_of(bold: bool) -> Weight {
        if bold {
            Weight::Semibold
        } else {
            Weight::Regular
        }
    }

    /// A label in the interface face (see [`interface_font`]) at a chosen
    /// weight, optionally elided to `max_width`.
    ///
    /// Mixed-script text — a menu label, the bar's date and time — has to come
    /// from one family. Asking for Latin only lets Windows substitute a CJK
    /// face in the middle, and that face has Regular and Bold and nothing in
    /// between, so a semibold run renders Chinese at 700 next to Latin at 600:
    /// the same string at two weights. This face carries both scripts, so one
    /// request means one weight.
    /// A run measured without a surface kept for it.
    ///
    /// A panel that paints itself in one pass needs the box, not a brush: the
    /// text is drawn again into the panel's own bitmap, so a surface per label
    /// would be allocated and thrown away.
    pub fn text_run(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        fitted: Option<f32>,
    ) -> Result<TextRun> {
        // A fitted run must stay on one line: a tab or a line break would make
        // the layout two lines tall and the label would be a paragraph.
        let text = match fitted {
            Some(_) => text.replace(['\t', '\n', '\r', '\u{85}'], " "),
            None => text.to_string(),
        };
        let box_width = fitted.map_or(4096.0, |width| width.floor().max(1.0));
        let style = TextStyle::new(interface_font(), font_size * scale).weight(weight);
        let measured = self.measure(&text, box_width, &style)?;
        Ok(TextRun {
            text,
            width: measured.width.ceil().clamp(1.0, box_width),
            height: measured.height.ceil().max(1.0),
        })
    }

    pub fn ui_text_brush(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        ink: Ink,
        fitted: Option<f32>,
    ) -> Result<LabelBrush> {
        self.draw_text_brush_in(
            interface_font(),
            text,
            scale,
            font_size,
            weight,
            ink,
            fitted,
        )
    }

    fn draw_text_brush(
        &self,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        ink: Ink,
        fitted: Option<f32>,
    ) -> Result<LabelBrush> {
        self.draw_text_brush_in(text_font(), text, scale, font_size, weight, ink, fitted)
    }

    fn draw_text_brush_in(
        &self,
        family: &'static str,
        text: &str,
        scale: f32,
        font_size: f32,
        weight: Weight,
        ink: Ink,
        fitted: Option<f32>,
    ) -> Result<LabelBrush> {
        // A fitted run must stay on one line: a tab or a line break would make
        // the layout two lines tall and the label would be a paragraph.
        let text = match fitted {
            Some(_) => text.replace(['\t', '\n', '\r', '\u{85}'], " "),
            None => text.to_string(),
        };
        let box_width = fitted.map_or(4096.0, |width| width.floor().max(1.0));
        let key = TextKey {
            family,
            text: text.clone(),
            scale: (scale * 1000.0).round() as i32,
            size: (font_size * 1000.0).round() as i32,
            weight,
            ink,
            fitted: fitted.map_or(-1, |width| (width * 1000.0).round() as i32),
        };
        if let Some(hit) = self.text_cache.borrow().get(&key) {
            return Ok(hit.clone());
        }
        let style = TextStyle::new(family, font_size * scale).weight(weight);
        let measured = self.measure(&text, box_width, &style)?;
        let width = measured.width.ceil().clamp(1.0, box_width);
        let height = measured.height.ceil().max(1.0);
        let brush = self.draw(width as u32, height as u32, |canvas| {
            canvas.text(
                &text,
                Rect::new(0.0, 0.0, box_width, height),
                &style,
                &Paint::solid(ink.color()),
            )
        })?;
        let label = LabelBrush {
            brush,
            width,
            height,
        };
        let mut cache = self.text_cache.borrow_mut();
        if cache.len() >= 512 {
            // Live text (a track name, the clock) keeps the key space moving;
            // dropping everything is cheaper than tracking what is still used.
            cache.clear();
        }
        cache.insert(key, label.clone());
        Ok(label)
    }

    /// Symbols from the system icon font (see `icon_font`), centered in a
    /// square. Layers are drawn in order with their opacity, so a dim full
    /// Wi-Fi fan can sit behind the bars actually received.
    pub fn glyph_brush(&self, layers: &[(char, f32)], scale: f32, ink: Ink) -> Result<LabelBrush> {
        let side = (18.0 * scale).round();
        let style = TextStyle::new(icon_font(), 15.0 * scale).align(Align::Center);
        let brush = self.draw(side as u32, side as u32, |canvas| {
            for &(glyph, opacity) in layers {
                let mut units = [0u16; 2];
                let text = glyph.encode_utf16(&mut units);
                let value = String::from_utf16_lossy(text);
                canvas.text(
                    &value,
                    Rect::new(0.0, 0.0, side, side),
                    &style,
                    &Paint::solid(ink.color().with_alpha(ink.alpha() * opacity)),
                )?;
            }
            Ok(())
        })?;
        Ok(LabelBrush {
            brush,
            width: side,
            height: side,
        })
    }

    /// Two switches, one on and one off: the control center glyph.
    pub fn control_center_brush(&self, scale: f32, ink: Ink) -> Result<LabelBrush> {
        let (width, height) = ((19.0 * scale).round(), (16.0 * scale).round());
        let brush = self.draw(width as u32, height as u32, |canvas| {
            let pill_height = height * 0.44;
            let radius = pill_height / 2.0;
            let stroke = (1.2 * scale).max(1.0);
            let paint = Paint::solid(ink.color());
            for (row, knob_right) in [(0.0, true), (height - pill_height, false)] {
                canvas.stroke_rounded(
                    Rect::new(
                        stroke / 2.0,
                        row + stroke / 2.0,
                        width - stroke,
                        pill_height - stroke,
                    ),
                    Radius::circular(radius),
                    &paint,
                    stroke,
                )?;
                let center = if knob_right { width - radius } else { radius };
                let knob = (radius - stroke * 0.3).max(0.0) * 2.0;
                canvas.fill_ellipse(
                    Rect::new(center - knob / 2.0, row + radius - knob / 2.0, knob, knob),
                    &paint,
                )?;
            }
            Ok(())
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// Battery outline filled to `percent`, green while charging.
    pub fn battery_brush(
        &self,
        percent: u8,
        charging: bool,
        scale: f32,
        ink: Ink,
    ) -> Result<LabelBrush> {
        let (width, height) = ((26.0 * scale).round(), (12.0 * scale).round());
        let brush = self.draw(width as u32, height as u32, |canvas| {
            let stroke = (1.0 * scale).max(1.0);
            let cap = 2.0 * scale;
            let body_right = width - cap - stroke;
            let level = if charging {
                Color::from_rgba8(51, 199, 89, 255)
            } else if percent <= 20 {
                Color::from_rgba8(255, 69, 59, 255)
            } else {
                ink.color()
            };
            let outline = Paint::solid(ink.faded());
            canvas.stroke_rounded(
                Rect::new(
                    stroke / 2.0,
                    stroke / 2.0,
                    body_right - stroke,
                    height - stroke,
                ),
                Radius::circular(3.0 * scale),
                &outline,
                stroke,
            )?;
            canvas.fill_rounded(
                Rect::new(
                    body_right + stroke,
                    height * 0.32,
                    width - body_right - stroke,
                    height * 0.36,
                ),
                Radius::circular(scale),
                &outline,
            )?;
            let inset = stroke * 2.0;
            let room = body_right - 2.0 * inset;
            canvas.fill_rounded(
                Rect::new(
                    inset,
                    inset,
                    (room * f32::from(percent.min(100)) / 100.0).max(0.0),
                    height - 2.0 * inset,
                ),
                Radius::circular(1.5 * scale),
                &Paint::solid(level),
            )?;
            if charging {
                // A bolt over the middle of the body, as on a Mac, with a clear
                // gap cut around it so it reads over the level.
                let (bolt_width, bolt_height) = (height * 0.62, height * 1.04);
                let left = (body_right - bolt_width) / 2.0;
                let top = (height - bolt_height) / 2.0;
                let at = |x: f32, y: f32| (left + x * bolt_width, top + y * bolt_height);
                let bolt: Vec<(f32, f32)> = [
                    (0.62, 0.0),
                    (0.08, 0.58),
                    (0.46, 0.58),
                    (0.36, 1.0),
                    (0.92, 0.40),
                    (0.54, 0.40),
                ]
                .into_iter()
                .map(|(x, y)| at(x, y))
                .collect();
                canvas.set_blend(Blend::Copy);
                canvas.stroke_polygon(&bolt, &Paint::solid(Color::TRANSPARENT), 2.0 * stroke)?;
                canvas.set_blend(Blend::SourceOver);
                canvas.fill_polygon(&bolt, &Paint::solid(ink.color()))?;
            }
            Ok(())
        })?;
        Ok(LabelBrush {
            brush,
            width,
            height,
        })
    }

    /// How wide a run is, in the box it will be drawn in.
    fn measure(
        &self,
        text: &str,
        width: f32,
        style: &TextStyle,
    ) -> Result<muelle_canvas::Measured> {
        // A surface is needed only because measuring lives on the drawing
        // context; one transparent pixel is enough for it.
        let mut measured = muelle_canvas::Measured {
            width: 0.0,
            height: 0.0,
        };
        self.device.paint_surface(1, 1, |canvas| {
            measured = canvas.measure(text, Rect::new(0.0, 0.0, width, 256.0), style)?;
            Ok(())
        })?;
        Ok(measured)
    }
}

/// The interface font: Segoe UI Variable on Windows 11, Segoe UI on
/// Windows 10, which does not have it.
fn text_font() -> &'static str {
    interface_font()
}

/// The face for text the shell writes itself, as opposed to app names.
///
/// In Chinese the shell needs one family that holds both scripts. Segoe UI
/// Variable has no Chinese, so DWrite substitutes a CJK face for those runs,
/// and every CJK face on Windows ships Regular and Bold only: a 600 request
/// renders the Chinese at 700 and the Latin at 600. That is the whole reason
/// the bar's "7:48" read thinner than the date beside it, and why semibold
/// menu labels looked heavier than a semibold is.
///
/// PingFang SC first: it is the face macOS itself sets Chinese in, its Latin
/// belongs to the same design, and where it is installed the shell looks like
/// what it is imitating. It cannot be *shipped* with the shell (Apple's
/// licence), which is exactly why this asks the machine instead of assuming:
/// without it the shell falls to Noto Sans SC, a variable face with the same
/// proportions and a free licence, then to Source Han Sans CN, then to the
/// system's own YaHei. One family per machine, so one weight per string.
pub(crate) fn interface_font() -> &'static str {
    static FACE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        if !muelle_shell::system::ui_language_is_chinese() {
            return latin_face();
        }
        for family in [
            "PingFang SC",
            "Noto Sans SC",
            "MiSans",
            "Source Han Sans CN",
            "PingFang",
            "Microsoft YaHei UI",
        ] {
            if muelle_shell::system::has_font_family(family) {
                return family;
            }
        }
        "Microsoft YaHei UI"
    })
}

/// The system icon font. Windows 10 has Segoe MDL2 Assets instead of Segoe
/// Fluent Icons; the symbols the menu bar uses share the same code points.
pub(crate) fn icon_font() -> &'static str {
    if muelle_shell::system::is_windows_11() {
        "Segoe Fluent Icons"
    } else {
        "Segoe MDL2 Assets"
    }
}

/// Latin text as the shell sets it (numbers, labels): prefers SF Pro Text if
/// installed locally, falling back to Segoe UI Variable Text / Segoe UI.
pub(crate) fn latin_face() -> &'static str {
    static FACE: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        for family in ["SF Pro Text", "Segoe UI Variable Text", "Segoe UI"] {
            if muelle_shell::system::has_font_family(family) {
                return family;
            }
        }
        "Segoe UI"
    })
}

/// The face for text the shell writes itself, Chinese included.
pub(crate) fn shell_face() -> &'static str {
    interface_font()
}

/// Foreground color of menu bar content, by theme.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ink {
    /// Dark content for a light bar.
    Dark,
    /// Light content for a dark bar.
    Light,
}

/// The line drawing a clipboard card wears instead of a thumbnail.
///
/// Chosen from the shape of the entry, which is the only thing the card knows:
/// a path list, a command, a block of code, or prose.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipGlyph {
    /// Prose, or anything that is not one of the below.
    Doc,
    /// Brackets: source code.
    Code,
    /// A prompt and a cursor: a command line.
    Terminal,
    /// A folder: several files at once.
    Folder,
    /// Two hooks: a link, which the clipboard holds as text like anything else.
    Link,
    /// Four squares: "everything", the source rail's first entry.
    Grid,
    /// A frame with a horizon in it: a picture, for the rail's filter.
    Picture,
    /// A balloon on a stem: the entry is pinned, and will not be cleared.
    Pin,
}

/// Half a circle from `a` to `b`, bulging towards `out`, as `steps` segments.
///
/// The centre of a semicircle is the midpoint of its chord, so the arc is just
/// a radius swept through half a turn — no bracketing, no guessing which way
/// the sweep runs: `out` names the side it must pass through.
fn half_circle(a: (f32, f32), b: (f32, f32), out: (f32, f32), steps: usize) -> Vec<(f32, f32)> {
    let centre = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let radius = (((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()) / 2.0;
    let from = (a.1 - centre.1).atan2(a.0 - centre.0);
    // Which way round to sweep is decided by the side `out` is on.
    let cross = (a.0 - centre.0) * out.1 - (a.1 - centre.1) * out.0;
    let turn = if cross > 0.0 {
        std::f32::consts::PI
    } else {
        -std::f32::consts::PI
    };
    (0..=steps)
        .map(|step| {
            let angle = from + turn * (step as f32 / steps.max(1) as f32);
            (
                centre.0 + radius * angle.cos(),
                centre.1 + radius * angle.sin(),
            )
        })
        .collect()
}

impl Ink {
    pub(crate) fn color(self) -> Color {
        match self {
            Self::Dark => Color::from_rgba8(0, 0, 0, 219),
            Self::Light => Color::from_rgba8(255, 255, 255, 240),
        }
    }

    pub(crate) fn alpha(self) -> f32 {
        match self {
            Self::Dark => 0.86,
            Self::Light => 0.94,
        }
    }

    fn faded(self) -> Color {
        match self {
            Self::Dark => Color::from_rgba8(0, 0, 0, 128),
            Self::Light => Color::from_rgba8(255, 255, 255, 140),
        }
    }
}

/// The tail's length as a share of the plate's height.
///
/// The four ratios below are a row-by-row fit to the reference screenshot
/// (190x95): plate 55.5 px tall, tail 17.5 px, root 62 px wide, tip cap ~3 px.
/// Fitting `bubble()`'s outline to the measured half-widths of 15 rows gives
/// RMS 1.09 px; the old shape was 2.32 px off and ended in a round bulb.
const TAIL_SHARE: f32 = 0.315;

/// The bubble's outline: a rounded plate whose bottom edge grows one tail out
/// of its centre.
///
/// The plate's ends are full half-circles — the reference's corner radius is
/// exactly half its height — so a label is a stadium whatever its width is:
/// round ends, and only the top and bottom between them are straight.
///
/// Every number is a ratio of the plate's **height**, never its width. A
/// label's width is whatever its text measures, so a ratio of the width makes
/// the tail grow with the text: a long label got a wide, flat smear instead of
/// the tail it should have had. The height changes only with the font, so the
/// tail keeps one shape at every label size.
///
/// The tail's sides are **tangent-continuous at both ends**, which is what the
/// reference gets and what a butt-joined triangle never will: the sides leave
/// the bottom edge horizontally — the same direction the edge is travelling —
/// and arrive at the tip pointing straight down, where a half-circle cap takes
/// over. Every control point is placed on that recipe: 70% of the way along the
/// start tangent, 70% up the end tangent. Neither end has a corner, so there is
/// no seam to catch the eye; the silhouette is one continuous sweep from plate
/// to tip.
///
/// | ratio | value | source |
/// |-------|-------|--------|
/// | `CORNER` | 0.50 | the plate's ends are full half-circles |
/// | `ROOT` | 0.47 | root half-width (26 px) / plate height (55.5 px) |
/// | `TIP_ROUND` | 0.10 | tip cap radius (1.75 px) / tail length (17.5 px) |
/// | `TANGENT` | 0.60 | how far each control point sits along its tangent |
fn bubble(canvas: &D2d, width: f32, body: f32, tail: f32) -> Result<Path> {
    /// Control-point ratio for a quarter circle.
    const KAPPA: f32 = 0.552_284_75;
    const CORNER: f32 = 0.50;
    const ROOT: f32 = 0.47;
    const TIP_ROUND: f32 = 0.10;
    const TANGENT: f32 = 0.60;

    let mid = width / 2.0;
    // On a plate narrower than its own height the two ends would meet, so the
    // radius gives way rather than inverting the sides.
    let radius = (body * CORNER).min(width * 0.5 - 0.5).max(0.0);
    let corner = radius * KAPPA;
    // The tail is cut from the height, and has to fit the straight run of the
    // bottom edge, which on a stadium is only as long as the plate is wider
    // than it is tall.
    let half = (body * ROOT).min(mid - radius - 1.0).max(1.0);
    let tip_y = body + tail;
    // A rounded cap, or a label-sized tail ends in a pin.
    let round = (tail * TIP_ROUND).min(half * 0.9);
    // Control points, each one a share of the way along its own tangent. The
    // start tangent is horizontal, the end tangent vertical, so the curve
    // rotates its heading steadily and meets both the edge and the cap flat.
    let run = (half - round) * TANGENT;
    let drop = (tail - round) * TANGENT;
    let mut path = canvas.path()?;
    path.move_to(0.0, radius)
        .bezier_to(
            (0.0, radius - corner),
            (radius - corner, 0.0),
            (radius, 0.0),
        )
        .line_to(width - radius, 0.0)
        .bezier_to(
            (width - radius + corner, 0.0),
            (width, radius - corner),
            (width, radius),
        )
        .line_to(width, body - radius)
        .bezier_to(
            (width, body - radius + corner),
            (width - radius + corner, body),
            (width - radius, body),
        )
        .line_to(mid + half, body)
        // Right side: leaves the edge flat, arrives at the cap vertical.
        .bezier_to(
            (mid + half - run, body),
            (mid + round, body + drop),
            (mid + round, tip_y - round),
        )
        // The cap, right to left, through the tail's lowest point.
        .bezier_to(
            (mid + round, tip_y - round + round * KAPPA),
            (mid + round * KAPPA, tip_y),
            (mid, tip_y),
        )
        .bezier_to(
            (mid - round * KAPPA, tip_y),
            (mid - round, tip_y - round + round * KAPPA),
            (mid - round, tip_y - round),
        )
        // Left side: the mirror image, arriving flat at the edge again.
        .bezier_to(
            (mid - round, body + drop),
            (mid - half + run, body),
            (mid - half, body),
        )
        .line_to(radius, body)
        .bezier_to(
            (radius - corner, body),
            (0.0, body - radius + corner),
            (0.0, body - radius),
        )
        .line_to(0.0, radius)
        .close();
    path.build()
}

#[cfg(test)]
mod icon_plate_tests {
    use super::*;

    fn canvas_icon(size: u32, mut draw: impl FnMut(u32, u32) -> Option<[u8; 4]>) -> IconImage {
        let mut bgra = vec![0u8; (size * size * 4) as usize];
        for y in 0..size {
            for x in 0..size {
                if let Some(px) = draw(x, y) {
                    let i = ((y * size + x) * 4) as usize;
                    bgra[i..i + 4].copy_from_slice(&px);
                }
            }
        }
        IconImage {
            width: size,
            height: size,
            bgra,
        }
    }

    #[test]
    fn sharp_square_gets_corner_mask() {
        let icon = canvas_icon(64, |_, _| Some([120, 180, 60, 255]));
        assert_eq!(classify_icon_plate(&icon), PlateKind::Mask);
    }

    #[test]
    fn framed_square_gets_no_mask() {
        let icon = canvas_icon(64, |x, y| {
            let border = x < 3 || y < 3 || x >= 61 || y >= 61;
            Some(if border {
                [240, 240, 240, 255]
            } else {
                [24, 24, 24, 255]
            })
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::None);
    }

    #[test]
    fn photo_like_square_gets_no_mask() {
        let icon = canvas_icon(64, |x, y| {
            Some([
                (x * 7 % 256) as u8,
                (y * 13 % 256) as u8,
                ((x + y) * 5 % 256) as u8,
                255,
            ])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::None);
    }

    #[test]
    fn pre_rounded_square_gets_no_plate() {
        let icon = canvas_icon(64, |x, y| {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = ((fx - 32.0).abs() - (32.0 - 16.0)).max(0.0);
            let dy = ((fy - 32.0).abs() - (32.0 - 16.0)).max(0.0);
            (dx.hypot(dy) - 16.0 <= 0.0).then_some([60, 180, 90, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::None);
    }

    #[test]
    fn emblem_reaching_corners_gets_light_plate() {
        let icon = canvas_icon(64, |x, y| {
            let dx = x as f32 + 0.5 - 32.0;
            let dy = y as f32 + 0.5 - 32.0;
            (dx.hypot(dy) > 13.0).then_some([40, 160, 90, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::Light);
    }

    #[test]
    fn saturated_non_square_rectangle_gets_no_plate() {
        let icon = canvas_icon(64, |x, y| {
            (8..56).contains(&x).then_some(())?;
            (0..64).contains(&y).then_some([200, 150, 40, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::None);
    }

    #[test]
    fn circular_dark_emblem_gets_light_plate() {
        let icon = canvas_icon(64, |x, y| {
            let dx = x as f32 + 0.5 - 32.0;
            let dy = y as f32 + 0.5 - 32.0;
            (dx.hypot(dy) <= 28.0).then_some([40, 40, 40, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::Light);
    }

    #[test]
    fn floating_colorful_glyph_gets_light_plate() {
        let icon = canvas_icon(64, |x, y| {
            let dx = (x as f32 + 0.5 - 32.0).abs();
            let dy = (y as f32 + 0.5 - 32.0).abs();
            (dx + dy <= 28.0).then_some([240, 120, 40, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::Light);
    }

    #[test]
    fn tall_non_rectangular_glyph_gets_light_plate() {
        let icon = canvas_icon(64, |x, y| {
            let dx = (x as f32 + 0.5 - 32.0) / 14.0;
            let dy = (y as f32 + 0.5 - 32.0) / 24.5;
            (dx * dx + dy * dy <= 1.0).then_some([110, 110, 120, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::Light);
    }

    #[test]
    fn pure_white_floating_glyph_gets_dark_plate() {
        let icon = canvas_icon(64, |x, y| {
            let dx = x as f32 + 0.5 - 32.0;
            let dy = y as f32 + 0.5 - 32.0;
            (dx.hypot(dy) <= 26.0).then_some([250, 250, 250, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::Dark);
    }

    #[test]
    fn extreme_wide_banner_gets_no_plate() {
        let icon = canvas_icon(64, |x, y| {
            (0..64).contains(&x).then_some(())?;
            (20..44).contains(&y).then_some([200, 100, 50, 255])
        });
        assert_eq!(classify_icon_plate(&icon), PlateKind::None);
    }

    #[test]
    #[ignore]
    fn probe_real_icons() {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let local = std::path::PathBuf::from(
            std::env::var_os("LOCALAPPDATA").unwrap_or_default(),
        )
        .join("Winova")
        .join("apps.json");
        let list: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&local).expect("apps.json"),
        )
        .expect("apps.json json");
        let names = std::env::var("WINOVA_PLATE_PROBE")
            .unwrap_or_else(|_| {
                "便笺,电脑管家,微信,QQ,网易云音乐,Photoshop,记事本,计算器,终端,画图,画图 3D,录音机,设置,OBS Studio,Microsoft Edge,Google Chrome,Visual Studio Code,Steam,Clash Verge,元宝,Antigravity,ChatGPT,文件资源管理器".into()
            });
        let probe_all = names.trim() == "*";
        let all: Vec<(String, String)> = list["apps"]
            .as_array()
            .map(|apps| {
                apps.iter()
                    .filter_map(|a| {
                        Some((
                            a["name"].as_str()?.to_owned(),
                            a["id"].as_str()?.to_owned(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let entries: Vec<(String, String)> = if probe_all {
            all
        } else {
            names
                .split(',')
                .filter_map(|want| {
                    let want = want.trim();
                    let found = all.iter().find(|(name, _)| name == want).cloned();
                    if found.is_none() {
                        println!("{want}: NOT FOUND");
                    }
                    found
                })
                .collect()
        };
        for (want, id) in entries {
            match muelle_shell::icons::load_icon(&id, 256) {
                Ok(icon) => {
                    if let Ok(dir) = std::env::var("WINOVA_PLATE_PROBE_SAVE") {
                        let _ = std::fs::create_dir_all(&dir);
                        let safe: String = want
                            .chars()
                            .map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' })
                            .collect();
                        let _ = std::fs::write(
                            format!("{dir}/{safe}.bgra"),
                            &icon.bgra,
                        );
                        let _ = std::fs::write(
                            format!("{dir}/{safe}.size"),
                            format!("{} {}", icon.width, icon.height),
                        );
                    }
                    let kind = classify_icon_plate(&icon);
                    match plate_metrics(&icon) {
                        Some(m) => println!(
                            "{kind:?}\t{want}\t{}x{}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{bw}x{bh}\t{:.3}\t{}",
                            m.width, m.height, m.aspect, m.bbox_fill,
                            m.q_corner, m.bbox_corner, m.corner_outside,
                            m.frame, m.flat_bins,
                            bw = m.bbox_w, bh = m.bbox_h
                        ),
                        None => println!("{kind:?}\t{want}\tno metrics"),
                    }
                }
                Err(error) => println!("ERR\t{want}\t{error:?}"),
            }
        }
    }

    #[test]
    fn fast_classifier_matches_full_metrics_decision() {
        let cases = [
            canvas_icon(64, |_, _| Some([120, 180, 60, 255])),
            canvas_icon(64, |x, y| {
                let border = x < 3 || y < 3 || x >= 61 || y >= 61;
                Some(if border {
                    [240, 240, 240, 255]
                } else {
                    [24, 24, 24, 255]
                })
            }),
            canvas_icon(64, |x, y| {
                let dx = x as f32 + 0.5 - 32.0;
                let dy = y as f32 + 0.5 - 32.0;
                (dx.hypot(dy) <= 28.0).then_some([40, 40, 40, 255])
            }),
            canvas_icon(64, |x, y| {
                let dx = x as f32 + 0.5 - 32.0;
                let dy = y as f32 + 0.5 - 32.0;
                (dx.hypot(dy) > 13.0).then_some([40, 160, 90, 255])
            }),
        ];
        for icon in &cases {
            let full = plate_metrics(icon)
                .map_or(PlateKind::None, |m| decide_plate(icon, &m));
            assert_eq!(classify_icon_plate(icon), full);
        }
    }

    #[test]
    fn override_precedence_and_case_insensitivity() {
        let full = canvas_icon(64, |_, _| Some([120, 180, 60, 255]));
        let circle = canvas_icon(64, |x, y| {
            let dx = x as f32 + 0.5 - 32.0;
            let dy = y as f32 + 0.5 - 32.0;
            (dx.hypot(dy) <= 28.0).then_some([40, 40, 40, 255])
        });
        let mut overrides = BTreeMap::new();
        overrides.insert("C:\\Apps\\Full.exe".into(), IconPlateOverride::On);
        overrides.insert("C:\\Apps\\Mask.exe".into(), IconPlateOverride::Mask);
        overrides.insert("C:\\Apps\\Circle.exe".into(), IconPlateOverride::Off);
        set_icon_plate_policy(true, &overrides);
        assert_eq!(
            effective_icon_plate("c:\\apps\\full.exe", &full),
            PlateKind::Light
        );
        assert_eq!(
            effective_icon_plate("c:\\apps\\mask.exe", &circle),
            PlateKind::Mask
        );
        assert_eq!(
            effective_icon_plate("c:\\apps\\circle.exe", &circle),
            PlateKind::None
        );
        set_icon_plate_policy(false, &overrides);
        assert_eq!(
            effective_icon_plate("c:\\apps\\full.exe", &full),
            PlateKind::None
        );
        assert_eq!(
            effective_icon_plate("c:\\apps\\mask.exe", &circle),
            PlateKind::None
        );
        set_icon_plate_policy(true, &BTreeMap::new());
    }
}
