//! The weather card: a static atmospheric square of sky with procedural noise
//! clouds.
//!
//! Each of the twelve weather states is baked once into a single rounded
//! surface whenever the reading or card size changes — zero per-frame animation
//! timers or moving compositor layers. Clouds and fog are synthesized with
//! multi-octave domain-warped fBM noise and directional self-shadowing (lit
//! cloud tops, cool shaded undersides) rather than stacked radial ellipses.
//!
//! The reading uses **Open-Meteo** (zero-config, no API key required) by
//! default; if a user provides QWeather JWT credentials in
//! `%APPDATA%\Winova\qweather.json`, QWeather is tried first with Open-Meteo as
//! automatic fallback. Location uses the Windows location service with IP
//! fallback, cached in `%LOCALAPPDATA%\Winova\weather.json`.

use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use muelle_canvas::{
    Align, Canvas, Color, D2d, Device, Gradient, GradientStop, Paint, Quality, Radial, Radius,
    Rect, TextStyle, Weight,
};
use serde::{Deserialize, Serialize};
use windows::Foundation::TimeSpan;
use windows::UI::Composition::{Compositor, ContainerVisual, SpriteVisual};
use windows_numerics::Vector2;

use super::{Look, card};

/// How often the reading is refreshed. QWeather's free tier is hourly; ten
/// minutes is polite and keeps the card from going stale through a shower.
const REFRESH: Duration = Duration::from_secs(600);
/// Reference design square in logical units.
const VIEW: f32 = 158.0;
/// Procedural cloud bitmap resolution (baked once on state/size change).
const CLOUD_RES: u32 = 192;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Snapshot {
    place: String,
    temp: String,
    text: String,
    icon: String,
}

/* ------------------------------------------------------------------ scenes */

#[derive(Clone, Copy)]
struct CloudSpec {
    /// Cloud coverage `0.0..=1.0` (controls fBM density threshold).
    coverage: f32,
    /// Base spatial frequency across the card (`x`, `y` — high `y` stretches
    /// horizontally for layered stratus/fog).
    freq_x: f32,
    freq_y: f32,
    /// Domain warp strength (full effects tier only).
    warp: f32,
    /// Vertical sky band in normalized `[0, 1]` card height.
    y_top: f32,
    y_bottom: f32,
    /// Maximum cloud alpha.
    opacity: f32,
    /// Sunlit / moonlit top color.
    lit: [u8; 3],
    /// Shaded underside color.
    shadow: [u8; 3],
    /// Light source direction in normalized card space (for self-shadowing).
    light_dir: (f32, f32),
    /// Extra silver-lining glow near `(gx, gy)` when `strength > 0`.
    rim_at: (f32, f32, f32),
}

#[derive(Clone, Copy)]
enum Celestial {
    None,
    SunDisc,
    SunVeiled,
    Moon,
}

#[derive(Clone, Copy)]
pub(crate) struct Scene {
    pub(crate) key: &'static str,
    top: Color,
    mid: Color,
    bottom: Color,
    ink: Color,
    ink_shadow: Color,
    bottom_scrim: f32,
    celestial: Celestial,
    cloud: Option<CloudSpec>,
    /// Optional high-altitude wispy layer or mist strata.
    mist: Option<CloudSpec>,
    rain: u8,
    snow: bool,
    stars: u8,
    bolt: bool,
}

const fn c(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgba8(r, g, b, 255)
}

const WHITE_INK: Color = c(0xFF, 0xFF, 0xFF);
const DARK_SHADOW: Color = Color::from_rgba8(10, 18, 30, 86);
const DARK_INK: Color = c(0x1B, 0x2B, 0x36);
const LIGHT_SHADOW: Color = Color::from_rgba8(255, 255, 255, 90);

const CLEAR: Scene = Scene {
    key: "clear",
    top: c(0x1E, 0x6F, 0xD4),
    mid: c(0x47, 0x9B, 0xE6),
    bottom: c(0x8E, 0xC6, 0xF3),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.16,
    celestial: Celestial::SunDisc,
    cloud: None,
    mist: Some(CloudSpec {
        coverage: 0.24,
        freq_x: 2.2,
        freq_y: 4.8,
        warp: 0.35,
        y_top: 0.34,
        y_bottom: 0.86,
        opacity: 0.30,
        lit: [255, 253, 248],
        shadow: [214, 232, 248],
        light_dir: (0.06, -0.08),
        rim_at: (0.74, 0.28, 0.35),
    }),
    rain: 0,
    snow: false,
    stars: 0,
    bolt: false,
};

const PCLOUD: Scene = Scene {
    key: "pcloud",
    top: c(0x24, 0x72, 0xD0),
    mid: c(0x52, 0x9C, 0xE2),
    bottom: c(0x96, 0xC9, 0xF0),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.18,
    celestial: Celestial::SunDisc,
    cloud: Some(CloudSpec {
        coverage: 0.56,
        freq_x: 2.5,
        freq_y: 3.1,
        warp: 0.50,
        y_top: 0.18,
        y_bottom: 0.86,
        opacity: 0.96,
        lit: [255, 254, 250],
        shadow: [182, 204, 228],
        light_dir: (0.07, -0.09),
        rim_at: (0.75, 0.27, 0.60),
    }),
    mist: None,
    rain: 0,
    snow: false,
    stars: 0,
    bolt: false,
};

const CLOUDY: Scene = Scene {
    key: "cloudy",
    top: c(0x49, 0x71, 0x9C),
    mid: c(0x73, 0x96, 0xB8),
    bottom: c(0xA6, 0xBE, 0xD2),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.22,
    celestial: Celestial::SunVeiled,
    cloud: Some(CloudSpec {
        coverage: 0.66,
        freq_x: 2.4,
        freq_y: 3.2,
        warp: 0.54,
        y_top: -0.06,
        y_bottom: 0.88,
        opacity: 0.95,
        lit: [250, 252, 255],
        shadow: [152, 170, 190],
        light_dir: (0.07, -0.09),
        rim_at: (0.74, 0.26, 0.48),
    }),
    mist: None,
    rain: 0,
    snow: false,
    stars: 0,
    bolt: false,
};

const OVER: Scene = Scene {
    key: "over",
    top: c(0x4E, 0x5E, 0x70),
    mid: c(0x6D, 0x7E, 0x90),
    bottom: c(0x90, 0x9F, 0xAD),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.24,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.72,
        freq_x: 2.3,
        freq_y: 3.4,
        warp: 0.52,
        y_top: -0.10,
        y_bottom: 0.92,
        opacity: 0.92,
        lit: [222, 230, 238],
        shadow: [122, 136, 152],
        light_dir: (0.04, -0.09),
        rim_at: (0.5, 0.1, 0.0),
    }),
    mist: None,
    rain: 0,
    snow: false,
    stars: 0,
    bolt: false,
};

const DRIZZLE: Scene = Scene {
    key: "ldrizzle",
    top: c(0x3F, 0x59, 0x70),
    mid: c(0x5B, 0x76, 0x8C),
    bottom: c(0x80, 0x98, 0xAA),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.24,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.68,
        freq_x: 2.4,
        freq_y: 3.5,
        warp: 0.50,
        y_top: -0.10,
        y_bottom: 0.80,
        opacity: 0.90,
        lit: [204, 218, 228],
        shadow: [104, 122, 138],
        light_dir: (0.04, -0.08),
        rim_at: (0.5, 0.1, 0.0),
    }),
    mist: None,
    rain: 20,
    snow: false,
    stars: 0,
    bolt: false,
};

const RAIN: Scene = Scene {
    key: "lrain",
    top: c(0x2F, 0x46, 0x5B),
    mid: c(0x49, 0x62, 0x78),
    bottom: c(0x69, 0x81, 0x95),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.26,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.74,
        freq_x: 2.5,
        freq_y: 3.5,
        warp: 0.56,
        y_top: -0.12,
        y_bottom: 0.82,
        opacity: 0.92,
        lit: [176, 194, 210],
        shadow: [80, 98, 116],
        light_dir: (0.03, -0.09),
        rim_at: (0.5, 0.1, 0.0),
    }),
    mist: None,
    rain: 32,
    snow: false,
    stars: 0,
    bolt: false,
};

const HEAVY: Scene = Scene {
    key: "hrain",
    top: c(0x1D, 0x2D, 0x3F),
    mid: c(0x31, 0x45, 0x58),
    bottom: c(0x4C, 0x61, 0x74),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.28,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.78,
        freq_x: 2.6,
        freq_y: 3.4,
        warp: 0.62,
        y_top: -0.14,
        y_bottom: 0.84,
        opacity: 0.94,
        lit: [142, 160, 178],
        shadow: [56, 72, 88],
        light_dir: (0.03, -0.09),
        rim_at: (0.5, 0.1, 0.0),
    }),
    mist: None,
    rain: 46,
    snow: false,
    stars: 0,
    bolt: false,
};

const THUNDER: Scene = Scene {
    key: "thunder",
    top: c(0x15, 0x20, 0x31),
    mid: c(0x26, 0x35, 0x4A),
    bottom: c(0x3A, 0x4B, 0x60),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.28,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.76,
        freq_x: 2.7,
        freq_y: 3.4,
        warp: 0.64,
        y_top: -0.14,
        y_bottom: 0.80,
        opacity: 0.94,
        lit: [152, 170, 198],
        shadow: [44, 56, 76],
        light_dir: (0.04, 0.06),
        rim_at: (0.72, 0.34, 0.72),
    }),
    mist: None,
    rain: 30,
    snow: false,
    stars: 0,
    bolt: true,
};

const FOG: Scene = Scene {
    key: "fog",
    top: c(0x88, 0x9B, 0xA8),
    mid: c(0xAC, 0xBA, 0xC2),
    bottom: c(0xCC, 0xD5, 0xDA),
    ink: DARK_INK,
    ink_shadow: LIGHT_SHADOW,
    bottom_scrim: 0.0,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.64,
        freq_x: 1.5,
        freq_y: 5.2,
        warp: 0.48,
        y_top: -0.05,
        y_bottom: 0.95,
        opacity: 0.78,
        lit: [246, 249, 252],
        shadow: [174, 188, 198],
        light_dir: (0.04, -0.08),
        rim_at: (0.5, 0.2, 0.0),
    }),
    mist: Some(CloudSpec {
        coverage: 0.56,
        freq_x: 1.2,
        freq_y: 7.5,
        warp: 0.40,
        y_top: 0.25,
        y_bottom: 1.0,
        opacity: 0.55,
        lit: [252, 254, 255],
        shadow: [204, 214, 222],
        light_dir: (0.0, -0.06),
        rim_at: (0.5, 0.5, 0.0),
    }),
    rain: 0,
    snow: false,
    stars: 0,
    bolt: false,
};

const SNOW: Scene = Scene {
    key: "snow",
    top: c(0x5B, 0x7A, 0x99),
    mid: c(0x82, 0xA0, 0xBC),
    bottom: c(0xB4, 0xC8, 0xDA),
    ink: WHITE_INK,
    ink_shadow: Color::from_rgba8(24, 42, 62, 95),
    bottom_scrim: 0.20,
    celestial: Celestial::None,
    cloud: Some(CloudSpec {
        coverage: 0.76,
        freq_x: 2.5,
        freq_y: 3.4,
        warp: 0.50,
        y_top: -0.08,
        y_bottom: 0.68,
        opacity: 0.90,
        lit: [248, 252, 255],
        shadow: [158, 180, 202],
        light_dir: (0.05, -0.09),
        rim_at: (0.6, 0.15, 0.15),
    }),
    mist: None,
    rain: 0,
    snow: true,
    stars: 0,
    bolt: false,
};

const NIGHT_CLEAR: Scene = Scene {
    key: "nclear",
    top: c(0x0A, 0x15, 0x2B),
    mid: c(0x15, 0x28, 0x4A),
    bottom: c(0x25, 0x3E, 0x64),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.14,
    celestial: Celestial::Moon,
    cloud: None,
    mist: Some(CloudSpec {
        coverage: 0.22,
        freq_x: 2.0,
        freq_y: 4.5,
        warp: 0.32,
        y_top: 0.42,
        y_bottom: 0.90,
        opacity: 0.22,
        lit: [110, 140, 184],
        shadow: [26, 42, 68],
        light_dir: (0.07, -0.08),
        rim_at: (0.75, 0.26, 0.45),
    }),
    rain: 0,
    snow: false,
    stars: 34,
    bolt: false,
};

const NIGHT_CLOUD: Scene = Scene {
    key: "ncloud",
    top: c(0x0E, 0x19, 0x2D),
    mid: c(0x1B, 0x2B, 0x45),
    bottom: c(0x2D, 0x40, 0x5B),
    ink: WHITE_INK,
    ink_shadow: DARK_SHADOW,
    bottom_scrim: 0.18,
    celestial: Celestial::Moon,
    cloud: Some(CloudSpec {
        coverage: 0.58,
        freq_x: 2.6,
        freq_y: 3.5,
        warp: 0.55,
        y_top: 0.14,
        y_bottom: 0.84,
        opacity: 0.90,
        lit: [122, 146, 178],
        shadow: [24, 36, 56],
        light_dir: (0.07, -0.09),
        rim_at: (0.75, 0.26, 0.65),
    }),
    mist: None,
    rain: 0,
    snow: false,
    stars: 18,
    bolt: false,
};

/// Every state, in the sheet's order. Also what `WINOVA_WEATHER_SCENE` picks
/// from, so each one can be looked at without waiting for the sky to change.
pub(crate) const SHEET: [&Scene; 12] = [
    &CLEAR,
    &PCLOUD,
    &CLOUDY,
    &OVER,
    &DRIZZLE,
    &RAIN,
    &HEAVY,
    &THUNDER,
    &FOG,
    &SNOW,
    &NIGHT_CLEAR,
    &NIGHT_CLOUD,
];

/// QWeather's codes run in blocks: 1xx clear and cloud, 3xx rain, 4xx snow,
/// 5xx haze and fog, and the 15x codes are the same states after dark.
pub(crate) fn scene_of(code: &str) -> &'static Scene {
    let value: u32 = code.parse().unwrap_or(100);
    match value {
        100 => &CLEAR,
        101 => &PCLOUD,
        102 | 103 => &CLOUDY,
        104 => &OVER,
        150 => &NIGHT_CLEAR,
        151..=153 => &NIGHT_CLOUD,
        154 => &OVER,
        302..=304 => &THUNDER,
        300 | 301 | 305 | 309 => &DRIZZLE,
        306 | 314 | 315 => &RAIN,
        307 | 308 | 310..=313 | 316..=318 | 399 => &HEAVY,
        400..=499 => &SNOW,
        500..=515 => &FOG,
        _ => &CLOUDY,
    }
}

/* ----------------------------------------------------------- static surface */

/// One static baked sky surface: zero moving sprites, zero animations.
struct Backdrop {
    device: Device,
    compositor: Compositor,
    container: ContainerVisual,
    sprite: Option<SpriteVisual>,
    canvas: Option<Canvas>,
    side: f32,
    scale: f32,
}

impl Backdrop {
    fn new(device: Device, compositor: Compositor, container: ContainerVisual) -> Self {
        Self {
            device,
            compositor,
            container,
            sprite: None,
            canvas: None,
            side: 0.0,
            scale: 1.0,
        }
    }

    fn bake(&mut self, scene: &Scene, side: f32, scale: f32, corner: f32, full: bool) -> Result<()> {
        self.container.Children()?.RemoveAll()?;
        self.sprite = None;
        self.canvas = None;
        self.side = side;
        self.scale = scale;
        self.container.SetSize(Vector2::new(side, side))?;

        let width = (side * scale).round().max(1.0) as u32;
        let height = width;
        let mut canvas = self.device.canvas(width, height)?;
        canvas.set_scale(scale);
        canvas.draw(&self.device, |d2d| {
            paint_sky_card(d2d, scene, side, corner, full)
        })?;
        let brush = canvas.brush(&self.device)?;
        let sprite = self.compositor.CreateSpriteVisual()?;
        sprite.SetSize(Vector2::new(side, side))?;
        sprite.SetBrush(&brush)?;
        self.container.Children()?.InsertAtTop(&sprite)?;
        self.sprite = Some(sprite);
        self.canvas = Some(canvas);
        Ok(())
    }
}

/* ----------------------------------------------------------------- weather */

pub struct Weather {
    state: Option<Snapshot>,
    inbox: Receiver<Option<Snapshot>>,
    stop: Arc<AtomicBool>,
    backdrop: Backdrop,
    /// The scene currently baked, so a tick can tell whether it has to rebake.
    baked: &'static str,
    baked_full: bool,
}

impl Weather {
    pub fn new(device: &Device, compositor: &Compositor, root: &ContainerVisual) -> Result<Self> {
        let container = compositor.CreateContainerVisual()?;
        container.SetIsVisible(true)?;
        // Below the card's text, which is the other sprite in the root.
        root.Children()?.InsertAtBottom(&container)?;
        let (outbox, inbox) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let _ = thread::Builder::new()
            .name("muelle-widget-weather".into())
            .spawn(move || worker(flag, outbox));
        Ok(Self {
            state: None,
            inbox,
            stop,
            backdrop: Backdrop::new(device.clone(), compositor.clone(), container),
            baked: "",
            baked_full: true,
        })
    }

    fn scene(&self) -> &'static Scene {
        if let Ok(forced) = std::env::var("WINOVA_WEATHER_SCENE")
            && let Some(scene) = SHEET.iter().find(|scene| scene.key == forced)
        {
            return scene;
        }
        self.state
            .as_ref()
            .map_or(&CLOUDY, |read| scene_of(&read.icon))
    }

    /// Samples the channel; `true` means the card has to be drawn again.
    pub fn tick(&mut self, look: &Look) -> bool {
        let mut fresh = None;
        while let Ok(read) = self.inbox.try_recv() {
            if let Some(read) = read
                && self.state.as_ref() != Some(&read)
            {
                fresh = Some(read);
            }
        }
        let Some(read) = fresh else {
            return false;
        };
        self.state = Some(read);
        let full = crate::effects::tier().materials();
        if self.scene().key != self.baked
            || self.backdrop.side != look.side
            || self.baked_full != full
        {
            if let Err(error) = self.rebuild(look) {
                eprintln!("winova: weather: {error:#}");
            }
        }
        true
    }

    /// The grid moved: bake the static sky at the new card size.
    pub fn resize(&mut self, look: &Look) -> Result<()> {
        self.rebuild(look)
    }

    fn rebuild(&mut self, look: &Look) -> Result<()> {
        let full = crate::effects::tier().materials();
        let scene = self.scene();
        self.backdrop
            .bake(scene, look.side, look.scale, look.radius(), full)?;
        self.baked = scene.key;
        self.baked_full = full;
        Ok(())
    }

    pub fn paint(&self, canvas: &D2d, look: &Look) -> Result<()> {
        let _ = self
            .backdrop
            .container
            .SetOpacity(if look.is_glass() { 0.48 } else { 1.0 });
        if look.is_glass() {
            let rim = muelle_canvas::Gradient::new(
                vec![
                    muelle_canvas::GradientStop {
                        at: 0.0,
                        color: card::rgba(255, 255, 255, 138),
                    },
                    muelle_canvas::GradientStop {
                        at: 0.45,
                        color: card::rgba(255, 255, 255, 42),
                    },
                    muelle_canvas::GradientStop {
                        at: 1.0,
                        color: card::rgba(255, 255, 255, 84),
                    },
                ],
                135.0,
            );
            let _ = canvas.stroke_rounded(
                Rect::new(0.6, 0.6, look.width - 1.2, look.side - 1.2),
                muelle_canvas::Radius::circular((look.radius() - 0.6).max(1.0)),
                &Paint::Linear(rim),
                1.2,
            );
        }
        let side = look.side;
        let u = side / VIEW;
        let Some(state) = self.state.as_ref() else {
            card::centered(
                canvas,
                "正在获取天气…",
                Rect::new(0.0, side * 0.44, side, side * 0.12),
                &card::cjk(side * 0.062, Weight::Medium),
                Color::from_rgba8(255, 255, 255, 200),
            )?;
            return Ok(());
        };
        paint_labels(canvas, &self.backdrop.device, self.scene(), state, side, u)
    }
}

impl Drop for Weather {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/* ------------------------------------------------------------------- paint */

/// Paints the entire static sky, sun/moon, procedural fBM noise clouds, rain,
/// snow, lightning and rounded clip into `canvas` (`0..side`).
pub(crate) fn paint_sky_card(
    canvas: &D2d,
    scene: &Scene,
    side: f32,
    corner: f32,
    full: bool,
) -> Result<()> {
    let u = side / VIEW;
    let bounds = Rect::new(0.0, 0.0, side, side);
    let mut mask = canvas.path()?;
    mask.rounded_rect(bounds, corner);
    let mask_path = mask.build()?;
    canvas.push_mask(&mask_path, bounds, 1.0)?;

    let painted = (|| -> Result<()> {
        // 1. Multi-stop vertical atmospheric gradient.
        canvas.fill_rect(
            bounds,
            &Paint::Linear(Gradient::vertical(vec![
                GradientStop {
                    at: 0.0,
                    color: scene.top,
                },
                GradientStop {
                    at: 0.52,
                    color: scene.mid,
                },
                GradientStop {
                    at: 1.0,
                    color: scene.bottom,
                },
            ])),
        )?;

        // 2. Stars & celestial body behind clouds.
        paint_stars(canvas, scene, u)?;
        paint_celestial(canvas, scene, u)?;

        // 3. Procedural domain-warped fBM clouds + optional mist strata.
        if let Some(cloud) = scene.cloud {
            let bgra = synthesize_clouds(CLOUD_RES, CLOUD_RES, &cloud, seed(scene.key), full);
            canvas.image(&bgra, CLOUD_RES, CLOUD_RES, bounds, Quality::Cubic)?;
        }
        if let Some(mist) = scene.mist {
            let bgra = synthesize_clouds(
                CLOUD_RES,
                CLOUD_RES,
                &mist,
                seed(scene.key) ^ 0xA5A5_1234,
                full,
            );
            canvas.image(&bgra, CLOUD_RES, CLOUD_RES, bounds, Quality::Cubic)?;
        }

        // 4. Precipitation & lightning.
        paint_bolt(canvas, scene, u)?;
        paint_rain(canvas, scene, u)?;
        paint_snow(canvas, scene, u)?;

        // 5. Gentle bottom readability scrim for temperature & condition text.
        if scene.bottom_scrim > 0.0 {
            canvas.fill_rect(
                Rect::new(0.0, side * 0.56, side, side * 0.44),
                &Paint::Linear(Gradient::vertical(vec![
                    GradientStop {
                        at: 0.0,
                        color: Color::from_rgba8(8, 16, 28, 0),
                    },
                    GradientStop {
                        at: 1.0,
                        color: Color::from_rgba8(8, 16, 28, (scene.bottom_scrim * 255.0) as u8),
                    },
                ])),
            )?;
        }

        // 6. Crisp 1 px inner glass hairline border.
        let border = if scene.ink == DARK_INK {
            Color::from_rgba8(20, 32, 44, 28)
        } else {
            Color::from_rgba8(255, 255, 255, 38)
        };
        canvas.stroke_rounded(
            Rect::new(0.5, 0.5, (side - 1.0).max(0.0), (side - 1.0).max(0.0)),
            Radius::circular((corner - 0.5).max(0.0)),
            &Paint::solid(border),
            1.0,
        )?;
        Ok(())
    })();

    canvas.pop_mask();
    painted
}

pub(crate) fn paint_labels(
    canvas: &D2d,
    device: &Device,
    scene: &Scene,
    state: &Snapshot,
    side: f32,
    u: f32,
) -> Result<()> {
    let ink = scene.ink;
    let shadow = scene.ink_shadow;

    // Location (top-left) with soft 1 px offset shadow for bright cloud peaks.
    let place_style = card::cjk(11.5 * u, Weight::Semibold).tracking(0.12);
    let place_rect = Rect::new(15.0 * u, 13.0 * u, side - 30.0 * u, 17.0 * u);
    canvas.text(
        &state.place,
        Rect::new(place_rect.x, place_rect.y + 1.0, place_rect.width, place_rect.height),
        &place_style,
        &Paint::solid(shadow),
    )?;
    canvas.text(&state.place, place_rect, &place_style, &Paint::solid(ink.with_alpha(0.96)))?;

    // Large editorial temperature (bottom-left) + degree symbol.
    let temp_style = TextStyle::new(crate::gfx::latin_face(), 46.0 * u)
        .weight(Weight::Regular)
        .tracking(-0.055);
    let digits = state.temp.as_str();
    let measured = device
        .measure(digits, Rect::new(0.0, 0.0, side, side * 0.4), &temp_style)
        .map_or(0.0, |m| m.width);
    let temp_rect = Rect::new(14.0 * u, 88.0 * u, side - 28.0 * u, 54.0 * u);
    canvas.text(
        digits,
        Rect::new(temp_rect.x, temp_rect.y + 1.2, temp_rect.width, temp_rect.height),
        &temp_style,
        &Paint::solid(shadow),
    )?;
    canvas.text(digits, temp_rect, &temp_style, &Paint::solid(ink))?;

    let deg_style = TextStyle::new(crate::gfx::latin_face(), 26.0 * u).weight(Weight::Regular);
    let deg_rect = Rect::new(14.0 * u + measured - 1.0 * u, 85.0 * u, 26.0 * u, 32.0 * u);
    canvas.text(
        "°",
        Rect::new(deg_rect.x, deg_rect.y + 1.0, deg_rect.width, deg_rect.height),
        &deg_style,
        &Paint::solid(shadow),
    )?;
    canvas.text("°", deg_rect, &deg_style, &Paint::solid(ink.with_alpha(0.94)))?;

    // Condition label (bottom-right, sharing temperature baseline).
    let cond_style = card::cjk(11.5 * u, Weight::Medium)
        .tracking(0.08)
        .align(Align::Right);
    let cond_rect = Rect::new(15.0 * u, 125.0 * u, side - 30.0 * u, 17.0 * u);
    canvas.text(
        &state.text,
        Rect::new(cond_rect.x, cond_rect.y + 1.0, cond_rect.width, cond_rect.height),
        &cond_style,
        &Paint::solid(shadow),
    )?;
    canvas.text(
        &state.text,
        cond_rect,
        &cond_style,
        &Paint::solid(ink.with_alpha(0.86)),
    )?;
    Ok(())
}

/// Sun disc, veiled solar glow, or luminous crescent moon.
fn paint_celestial(canvas: &D2d, scene: &Scene, u: f32) -> Result<()> {
    match scene.celestial {
        Celestial::None => Ok(()),
        Celestial::SunDisc => {
            // Subtle warm atmospheric scatter toward the horizon.
            canvas.fill_rect(
                Rect::new(0.0, 72.0 * u, VIEW * u, 86.0 * u),
                &Paint::Linear(Gradient::vertical(vec![
                    GradientStop {
                        at: 0.0,
                        color: c(0xFF, 0xEC, 0xC6).with_alpha(0.0),
                    },
                    GradientStop {
                        at: 1.0,
                        color: c(0xFF, 0xE6, 0xB8).with_alpha(0.24),
                    },
                ])),
            )?;
            glow(canvas, 118.0 * u, 44.0 * u, 60.0 * u, [0xFF, 0xF3, 0xC8], 0.56)?;
            glow(canvas, 118.0 * u, 44.0 * u, 28.0 * u, [0xFF, 0xFA, 0xE4], 0.88)?;
            card::disc(canvas, 118.0 * u, 44.0 * u, 12.5 * u, c(0xFF, 0xFC, 0xEF))?;
            Ok(())
        }
        Celestial::SunVeiled => {
            glow(canvas, 118.0 * u, 42.0 * u, 54.0 * u, [0xFF, 0xF8, 0xE6], 0.46)
        }
        Celestial::Moon => {
            let (cx, cy) = (118.0 * u, 42.0 * u);
            glow(canvas, cx, cy, 42.0 * u, [0xC8, 0xDE, 0xFF], 0.34)?;
            glow(canvas, cx - 2.0 * u, cy + 1.5 * u, 18.0 * u, [0xF6, 0xF4, 0xE6], 0.24)?;
            // True geometric crescent silhouette (zero opaque sky-disc overlay,
            // so the lunar halo never shows a dark circular eclipse disc).
            let r_out = 11.2 * u;
            let (dx, dy) = (5.2 * u, -3.6 * u);
            let r_in = 9.6 * u;
            let dist = dx.hypot(dy);
            let cos_o = ((r_out * r_out + dist * dist - r_in * r_in) / (2.0 * r_out * dist))
                .clamp(-1.0, 1.0);
            let base = dy.atan2(dx);
            let half_o = cos_o.acos();
            let a0 = base + half_o;
            let a1 = base - half_o + std::f32::consts::TAU;
            let ix = cx + dx;
            let iy = cy + dy;
            let p_end_x = cx + r_out * a1.cos();
            let p_end_y = cy + r_out * a1.sin();
            let p_start_x = cx + r_out * a0.cos();
            let p_start_y = cy + r_out * a0.sin();
            let mut b0 = (p_end_y - iy).atan2(p_end_x - ix);
            let b1 = (p_start_y - iy).atan2(p_start_x - ix);
            if b0 < b1 {
                b0 += std::f32::consts::TAU;
            }
            let steps = 28usize;
            let mut path = canvas.path()?;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let a = a0 + (a1 - a0) * t;
                let (px, py) = (cx + r_out * a.cos(), cy + r_out * a.sin());
                if i == 0 {
                    path.move_to(px, py);
                } else {
                    path.line_to(px, py);
                }
            }
            for i in 1..steps {
                let t = i as f32 / steps as f32;
                let b = b0 + (b1 - b0) * t;
                path.line_to(ix + r_in * b.cos(), iy + r_in * b.sin());
            }
            path.close();
            let crescent = path.build()?;
            canvas.fill_path(&crescent, &Paint::solid(c(0xFA, 0xF7, 0xEA).with_alpha(0.96)))?;
            Ok(())
        }
    }
}

fn glow(canvas: &D2d, cx: f32, cy: f32, radius: f32, channel: [u8; 3], core: f32) -> Result<()> {
    let colour = c(channel[0], channel[1], channel[2]);
    canvas.fill_ellipse(
        Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
        &Paint::Radial(Radial::centred(vec![
            GradientStop {
                at: 0.0,
                color: colour.with_alpha(core),
            },
            GradientStop {
                at: 0.42,
                color: colour.with_alpha(core * 0.32),
            },
            GradientStop {
                at: 1.0,
                color: colour.with_alpha(0.0),
            },
        ])),
    )
}

fn paint_stars(canvas: &D2d, scene: &Scene, u: f32) -> Result<()> {
    if scene.stars == 0 {
        return Ok(());
    }
    let mut rng = Rng::new(seed(scene.key) ^ 0x5EED);
    for idx in 0..scene.stars {
        let x = rng.range(6.0, 152.0) * u;
        let y = rng.range(6.0, 108.0) * u;
        let radius = (rng.range(0.45, 1.15) * u).max(0.45);
        let alpha = rng.range(0.24, 0.88);
        card::disc(canvas, x, y, radius, c(242, 248, 255).with_alpha(alpha))?;
        // A few brighter stars get a subtle soft halo.
        if idx < 4 && alpha > 0.55 {
            glow(canvas, x, y, 3.6 * u, [226, 238, 255], 0.32)?;
        }
    }
    Ok(())
}

/// Synthesizes a premultiplied BGRA cloud/mist field using 2D quintic value
/// noise, multi-octave fBM, optional domain warping, and directional
/// self-shadowing (warm/bright sunlit ridges, cool shaded undersides).
fn synthesize_clouds(
    width: u32,
    height: u32,
    spec: &CloudSpec,
    base_seed: u32,
    full: bool,
) -> Vec<u8> {
    let octaves = if full { 5 } else { 3 };
    let do_warp = full && spec.warp > 0.0;
    let inv_w = 1.0 / width.max(1) as f32;
    let inv_h = 1.0 / height.max(1) as f32;
    let span_y = (spec.y_bottom - spec.y_top).max(0.05);
    let threshold = 1.0 - spec.coverage.clamp(0.05, 0.98);
    let softness = 0.24 + (1.0 - spec.coverage) * 0.14;

    let sample_density = |nx: f32, ny: f32| -> f32 {
        // Soft vertical band envelope so clouds gather naturally in the upper
        // sky and dissolve softly toward the bottom text zone.
        let t = (ny - spec.y_top) / span_y;
        if t <= 0.0 || t >= 1.0 {
            return 0.0;
        }
        let env_top = smoothstep(0.0, 0.24, t);
        let env_bot = 1.0 - smoothstep(0.42, 1.0, t);
        let env = env_top * env_bot;
        if env <= 0.001 {
            return 0.0;
        }

        let mut px = nx * spec.freq_x + 3.7;
        let mut py = ny * spec.freq_y + 1.9;
        if do_warp {
            let wx = fbm(px + 5.2, py + 1.3, 3, base_seed ^ 0x1357_9BDF) - 0.5;
            let wy = fbm(px + 1.7, py + 9.2, 3, base_seed ^ 0x2468_ACE0) - 0.5;
            px += wx * spec.warp;
            py += wy * spec.warp * 0.85;
        }
        let n = fbm(px, py, octaves, base_seed);
        // Sculpt puffy billow peaks by blending fBM with a slightly contrasted lobe.
        let sculpted = n * 0.78 + (n * n) * 0.22;
        let shaped = sculpted * (0.45 + 0.55 * env);
        smoothstep(threshold, threshold + softness, shaped) * env
    };

    let mut out = vec![0u8; (width * height * 4) as usize];
    for py in 0..height {
        let ny = (py as f32 + 0.5) * inv_h;
        let row = (py * width * 4) as usize;
        for px in 0..width {
            let nx = (px as f32 + 0.5) * inv_w;
            let d = sample_density(nx, ny);
            if d <= 0.004 {
                continue;
            }
            // Directional lighting: sample density one step toward the light
            // source so sunlit cloud tops brighten and cloud undersides sit
            // softly in cool slate without inverting dark cavities.
            let light = if full {
                let d_toward = sample_density(nx + spec.light_dir.0, ny + spec.light_dir.1);
                let vertical_shade = ((ny - spec.y_top) / span_y).clamp(0.0, 1.0);
                (0.74 + (d - d_toward) * 0.72 - vertical_shade * 0.30 - d * 0.10).clamp(0.18, 1.0)
            } else {
                let vertical_shade = ((ny - spec.y_top) / span_y).clamp(0.0, 1.0);
                (0.82 - vertical_shade * 0.42).clamp(0.20, 1.0)
            };

            // Silver-lining boost when thin cloud fringes pass near the sun/moon
            // or storm lightning core.
            let (rx, ry, r_str) = spec.rim_at;
            let rim = if r_str > 0.0 {
                let dist = (nx - rx).hypot(ny - ry);
                let proximity = (1.0 - (dist / 0.42).min(1.0)).powi(2);
                let thin_edge = (1.0 - d * 0.65).clamp(0.0, 1.0);
                proximity * thin_edge * r_str
            } else {
                0.0
            };

            let lit_mix = (light + rim * 0.6).clamp(0.0, 1.0);
            let r = lerp(f32::from(spec.shadow[0]), f32::from(spec.lit[0]), lit_mix)
                .clamp(0.0, 255.0);
            let g = lerp(f32::from(spec.shadow[1]), f32::from(spec.lit[1]), lit_mix)
                .clamp(0.0, 255.0);
            let b = lerp(f32::from(spec.shadow[2]), f32::from(spec.lit[2]), lit_mix)
                .clamp(0.0, 255.0);

            let alpha = (d * spec.opacity).clamp(0.0, 1.0);
            let idx = row + (px * 4) as usize;
            // Premultiplied BGRA for Direct2D.
            out[idx] = (b * alpha).round() as u8;
            out[idx + 1] = (g * alpha).round() as u8;
            out[idx + 2] = (r * alpha).round() as u8;
            out[idx + 3] = (alpha * 255.0).round() as u8;
        }
    }
    out
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1.0e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn hash2(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(374_761_393)
        ^ (y as u32).wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(2_246_822_519);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0x00FF_FFFF) as f32 / 16_777_216.0
}

#[inline]
fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let fx = x - xi as f32;
    let fy = y - yi as f32;
    // Quintic C2 fade avoids grid-axis ridges in multi-octave fBM.
    let ux = fx * fx * fx * (fx * (fx * 6.0 - 15.0) + 10.0);
    let uy = fy * fy * fy * (fy * (fy * 6.0 - 15.0) + 10.0);
    let a = hash2(xi, yi, seed);
    let b = hash2(xi + 1, yi, seed);
    let c = hash2(xi, yi + 1, seed);
    let d = hash2(xi + 1, yi + 1, seed);
    lerp(lerp(a, b, ux), lerp(c, d, ux), uy)
}

fn fbm(mut x: f32, mut y: f32, octaves: u32, seed: u32) -> f32 {
    let mut sum = 0.0f32;
    let mut amp = 0.5f32;
    let mut norm = 0.0f32;
    for octave in 0..octaves {
        sum += amp * value_noise(x, y, seed.wrapping_add(octave.wrapping_mul(1013)));
        norm += amp;
        // Rotate slightly per octave to break axis alignment for organic clouds.
        let nx = x * 1.62 - y * 1.24;
        let ny = x * 1.24 + y * 1.62;
        x = nx;
        y = ny;
        amp *= 0.5;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

/// Static rain streaks with subtle depth variation (foreground crisp + far soft).
fn paint_rain(canvas: &D2d, scene: &Scene, u: f32) -> Result<()> {
    if scene.rain == 0 {
        return Ok(());
    }
    let mut rng = Rng::new(seed(scene.key) ^ 0x41);
    let heavy = scene.rain > 30;
    for _ in 0..scene.rain {
        let rx = rng.range(8.0, 152.0);
        let ry = rng.range(30.0, 138.0);
        let depth = rng.unit();
        let length = (if heavy {
            rng.range(11.0, 19.0)
        } else {
            rng.range(8.0, 14.0)
        }) * (0.65 + 0.48 * depth)
            * u;
        // Soften streaks slightly over the lower-left temperature numerals.
        let over_temp = rx < 82.0 && ry > 80.0;
        let alpha = (0.16 + 0.34 * depth) * if over_temp { 0.45 } else { 1.0 };
        let stroke = (0.55 + 0.42 * depth) * u;
        let x = rx * u;
        let y = ry * u;
        canvas.line_round(
            (x, y),
            (x - length * 0.22, y + length),
            &Paint::solid(c(0xDF, 0xEE, 0xFA).with_alpha(alpha)),
            stroke,
        )?;
    }
    Ok(())
}

/// Static winter snowflakes with near crisp flakes and distant soft bokeh dots.
fn paint_snow(canvas: &D2d, scene: &Scene, u: f32) -> Result<()> {
    if !scene.snow {
        return Ok(());
    }
    let mut rng = Rng::new(seed(scene.key) ^ 0x77);
    for _ in 0..34 {
        let x = rng.range(6.0, 152.0) * u;
        let y = rng.range(22.0, 148.0) * u;
        let depth = rng.unit();
        let radius = (0.9 + 1.7 * depth) * u;
        let alpha = 0.38 + 0.58 * depth;
        if depth > 0.72 {
            glow(canvas, x, y, radius * 2.2, [255, 255, 255], 0.34)?;
        }
        card::disc(canvas, x, y, radius, c(255, 255, 255).with_alpha(alpha))?;
    }
    Ok(())
}

/// Static glowing lightning bolt emerging from the upper-right storm cloud.
fn paint_bolt(canvas: &D2d, scene: &Scene, u: f32) -> Result<()> {
    if !scene.bolt {
        return Ok(());
    }
    // Soft internal cloud flash around the bolt's origin (clear of bottom-left temp).
    glow(canvas, 114.0 * u, 50.0 * u, 38.0 * u, [0xC8, 0xE2, 0xFF], 0.42)?;
    let points = [
        (117.0 * u, 30.0 * u),
        (106.0 * u, 56.0 * u),
        (116.0 * u, 56.0 * u),
        (102.0 * u, 88.0 * u),
    ];
    // Outer soft electric halo + crisp core stroke.
    for pair in points.windows(2) {
        canvas.line_round(
            pair[0],
            pair[1],
            &Paint::solid(c(0xA6, 0xD4, 0xFF).with_alpha(0.42)),
            4.2 * u,
        )?;
    }
    for pair in points.windows(2) {
        canvas.line_round(
            pair[0],
            pair[1],
            &Paint::solid(c(0xFF, 0xFE, 0xF5).with_alpha(0.96)),
            1.6 * u,
        )?;
    }
    Ok(())
}

/// Reproducible per-state randomness so a rebake draws the exact same sky.
struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }

    fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / 16_777_216.0
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }
}

fn seed(key: &str) -> u32 {
    key.bytes().fold(7u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as u32)
    })
}

/* ----------------------------------------------------------------- worker */

#[derive(Clone, Serialize, Deserialize)]
struct Place {
    place: String,
    latitude: f64,
    longitude: f64,
    /// How this fix was found — `system`, `ip`, `manual` — so a cached
    /// address guess is retried, and a hand-edited one is left alone.
    #[serde(default)]
    source: String,
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    host: String,
    kid: String,
    iss: String,
    sub: String,
    #[serde(rename = "privateKeyPem")]
    private_key: String,
}

fn worker(stop: Arc<AtomicBool>, outbox: Sender<Option<Snapshot>>) {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .ok();
    let Some(client) = client else {
        let _ = outbox.send(None);
        return;
    };
    let mut place = read_place();
    // A place found by address is only good enough to draw with: the system
    // service is asked once, and its answer replaces the cache. The prompt it
    // may raise is therefore a first-launch event, not a per-minute one.
    let mut asked = false;
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let wants_better = place
            .as_ref()
            .is_none_or(|cached| cached.source != "system" && cached.source != "manual");
        if !asked && wants_better {
            asked = true;
            if let Some(found) = locate(&client) {
                write_place(&found);
                place = Some(found);
            }
        }
        let read = place.as_ref().and_then(|place| fetch(&client, place));
        let _ = outbox.send(read);
        // A minute at a time, so a theme change does not leave a thread
        // sleeping through a shutdown.
        for _ in 0..REFRESH.as_secs() {
            if stop.load(Ordering::Acquire) {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    }
}

/// `%LOCALAPPDATA%\Winova\weather.json`: where this machine is, once found,
/// and editable by hand when the address lookup guesses wrong.
fn place_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("weather.json"),
    )
}

fn read_place() -> Option<Place> {
    let path = place_path()?;
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_place(place: &Place) {
    let Some(path) = place_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(place) {
        let _ = fs::write(path, bytes);
    }
}

fn locate(client: &reqwest::blocking::Client) -> Option<Place> {
    if let Some((latitude, longitude, accuracy)) = system_fix() {
        // The system hands out metres, not a name: the place comes from the
        // geocoder QWeather runs on the same host, and the card is still
        // useful if that lookup fails.
        let place = geocoded_name(client, latitude, longitude)
            .or_else(|| address_place(client).map(|place| place.place))
            .unwrap_or_else(|| "当前位置".into());
        eprintln!("winova: weather located by system, {accuracy:.0} m");
        return Some(Place {
            place,
            latitude,
            longitude,
            source: "system".into(),
        });
    }
    let place = address_place(client)?;
    eprintln!("winova: weather located by address");
    Some(place)
}

/// The Windows location service. It fuses Wi-Fi, cell and GPS, is a good deal
/// sharper than an address database, and needs no third-party request — but
/// it is a capability, so the first call may raise the system's permission
/// prompt, and a machine with the service switched off simply says no.
///
/// `None` covers every refusal: turned off, denied, nothing within the age and
/// timeout asked for.
fn system_fix() -> Option<(f64, f64, f64)> {
    use windows::Devices::Geolocation::{GeolocationAccessStatus, Geolocator, PositionAccuracy};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    /// WinRT needs an apartment on the calling thread; leave it as we found it.
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: paired with the successful CoInitializeEx below.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    // SAFETY: this is the weather worker, a thread of its own. A thread that
    // already lives in an STA answers `RPC_E_CHANGED_MODE`; that is not a
    // failure, it just means we must not uninitialise it.
    let started = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .is_ok();
    let _apartment = Apartment(started);

    let status = wait(
        Geolocator::RequestAccessAsync().ok()?,
        Duration::from_secs(30),
    )?;
    if status != GeolocationAccessStatus::Allowed {
        return None;
    }
    let locator = Geolocator::new().ok()?;
    let _ = locator.SetDesiredAccuracy(PositionAccuracy::High);
    // A fix up to ten minutes old is fine for weather, and the whole call is
    // bounded so the worker cannot sit here on a machine with no radio.
    let window = TimeSpan {
        Duration: 10 * 10_000_000,
    };
    let pending = locator
        .GetGeopositionAsyncWithAgeAndTimeout(window, window)
        .ok()?;
    let position = wait(pending, Duration::from_secs(15))?;
    let coordinate = position.Coordinate().ok()?;
    Some((
        coordinate.Latitude().ok()?,
        coordinate.Longitude().ok()?,
        coordinate.Accuracy().unwrap_or(0.0),
    ))
}

/// Wait for a WinRT operation without an executor: poll its state, and give up
/// on the deadline rather than on the network's good behaviour.
fn wait<T>(operation: windows_future::IAsyncOperation<T>, limit: Duration) -> Option<T>
where
    T: windows::core::RuntimeType + 'static,
{
    let deadline = Instant::now() + limit;
    loop {
        match operation.Status().ok()? {
            windows_future::AsyncStatus::Completed => return operation.GetResults().ok(),
            windows_future::AsyncStatus::Canceled | windows_future::AsyncStatus::Error => {
                return None;
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            let _ = operation.Cancel();
            return None;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

/// Coordinates to a place name: tries QWeather's geocoder when credentials are
/// configured, otherwise uses BigDataCloud's free reverse geocoder (no API key).
fn geocoded_name(
    client: &reqwest::blocking::Client,
    latitude: f64,
    longitude: f64,
) -> Option<String> {
    if let Some(name) = qweather_geocoded_name(client, latitude, longitude) {
        return Some(name);
    }
    bigdatacloud_geocoded_name(client, latitude, longitude)
}

fn qweather_geocoded_name(
    client: &reqwest::blocking::Client,
    latitude: f64,
    longitude: f64,
) -> Option<String> {
    let credentials = credentials()?;
    let token = token(&credentials)?;
    let url = format!(
        "https://{}/geo/v2/city/lookup?location={longitude:.2},{latitude:.2}&lang=zh",
        credentials.host
    );
    let body: serde_json::Value = serde_json::from_str(
        &client
            .get(url)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .ok()?
            .text()
            .ok()?,
    )
    .ok()?;
    if body.get("code").and_then(|code| code.as_str()) != Some("200") {
        return None;
    }
    // The geocoder answers with the district (`白云`) and the city above it
    // (`广州`); a weather card names the city, which is what the reading is
    // for, and keeps the district only when there is nothing above it.
    let first = body.get("location")?.get(0)?;
    let field = |key: &str| first.get(key).and_then(|value| value.as_str());
    Some(
        field("adm2")
            .filter(|city| !city.is_empty())
            .or_else(|| field("name"))?
            .to_string(),
    )
}

fn bigdatacloud_geocoded_name(
    client: &reqwest::blocking::Client,
    latitude: f64,
    longitude: f64,
) -> Option<String> {
    let url = format!(
        "https://api.bigdatacloud.net/data/reverse-geocode-client?latitude={latitude:.4}&longitude={longitude:.4}&localityLanguage=zh"
    );
    let text = client.get(url).send().ok()?.text().ok()?;
    let body: serde_json::Value = serde_json::from_str(&text).ok()?;
    let field = |key: &str| {
        body.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let name = field("city")
        .or_else(|| field("locality"))
        .or_else(|| field("principalSubdivision"))?;
    Some(name.trim_end_matches('市').to_owned())
}

/// The fallback: public IP geolocation (`ip-api.com`, with `ipwho.is` fallback).
fn address_place(client: &reqwest::blocking::Client) -> Option<Place> {
    if let Ok(resp) = client
        .get("http://ip-api.com/json/?fields=status,city,lat,lon&lang=zh-CN")
        .send()
        && let Ok(text) = resp.text()
        && let Ok(body) = serde_json::from_str::<serde_json::Value>(&text)
        && body.get("status").and_then(|s| s.as_str()) == Some("success")
        && let (Some(city), Some(lat), Some(lon)) = (
            body.get("city").and_then(|v| v.as_str()),
            body.get("lat").and_then(|v| v.as_f64()),
            body.get("lon").and_then(|v| v.as_f64()),
        )
    {
        return Some(Place {
            place: city.trim_end_matches('市').to_string(),
            latitude: lat,
            longitude: lon,
            source: "ip".into(),
        });
    }

    let text = client
        .get("https://ipwho.is/?lang=zh-CN")
        .send()
        .ok()?
        .text()
        .ok()?;
    let body: serde_json::Value = serde_json::from_str(&text).ok()?;
    if body.get("success").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }
    Some(Place {
        place: body
            .get("city")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| body.get("region").and_then(|v| v.as_str()))?
            .trim_end_matches('市')
            .to_string(),
        latitude: body.get("latitude")?.as_f64()?,
        longitude: body.get("longitude")?.as_f64()?,
        source: "ip".into(),
    })
}

fn credentials() -> Option<Credentials> {
    let path = PathBuf::from(std::env::var_os("APPDATA")?)
        .join("Winova")
        .join("qweather.json");
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The token QWeather wants: EdDSA over `header.payload`, valid fifteen
/// minutes, signed with the PKCS#8 key from the credentials file.
fn token(credentials: &Credentials) -> Option<String> {
    let pem = credentials.private_key.as_str();
    let body: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect::<Vec<_>>()
        .join("");
    let der = base64::engine::general_purpose::STANDARD
        .decode(body)
        .ok()?;
    // PKCS#8 for Ed25519 is a 16-byte prefix and the 32-byte seed.
    if der.len() < 32 {
        return None;
    }
    let seed: [u8; 32] = der[der.len() - 32..].try_into().ok()?;
    let key = SigningKey::from_bytes(&seed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    let header = serde_json::json!({ "alg": "EdDSA", "kid": credentials.kid });
    let payload = serde_json::json!({
        "sub": credentials.sub,
        "iss": credentials.iss,
        "iat": now.saturating_sub(30),
        "exp": now + 900,
    });
    let signing = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(payload.to_string())
    );
    let signature = key.sign(signing.as_bytes());
    Some(format!(
        "{signing}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    ))
}

/// Maps an Open-Meteo WMO weather interpretation code (0–99) + `is_day` flag
/// into `(icon_code, zh_text)` compatible with [`scene_of`].
fn wmo_to_icon_and_text(code: u32, is_day: bool) -> (&'static str, &'static str) {
    match code {
        0 => (if is_day { "100" } else { "150" }, "晴"),
        1 => (if is_day { "101" } else { "151" }, "少云"),
        2 => (if is_day { "103" } else { "153" }, "多云"),
        3 => ("104", "阴"),
        45 | 48 => ("501", "雾"),
        51 | 53 | 55 => ("305", "毛毛雨"),
        56 | 57 => ("305", "冻毛毛雨"),
        61 => ("305", "小雨"),
        63 => ("306", "中雨"),
        65 => ("310", "大雨"),
        66 | 67 => ("306", "冻雨"),
        71 => ("400", "小雪"),
        73 => ("401", "中雪"),
        75 => ("402", "大雪"),
        77 => ("400", "雪粒"),
        80 => ("300", "阵雨"),
        81 => ("306", "中阵雨"),
        82 => ("310", "强阵雨"),
        85 | 86 => ("406", "阵雪"),
        95 => ("302", "雷阵雨"),
        96 | 99 => ("304", "雷阵雨伴冰雹"),
        _ => (if is_day { "103" } else { "153" }, "多云"),
    }
}

fn parse_open_meteo_snapshot(place_name: &str, json_text: &str) -> Option<Snapshot> {
    let body: serde_json::Value = serde_json::from_str(json_text).ok()?;
    let current = body.get("current")?;
    let temp_val = current.get("temperature_2m")?.as_f64()?;
    let wmo = current.get("weather_code")?.as_u64()? as u32;
    let is_day = current
        .get("is_day")
        .and_then(|v| v.as_i64())
        .map(|v| v != 0)
        .unwrap_or(true);
    let (icon, text) = wmo_to_icon_and_text(wmo, is_day);
    Some(Snapshot {
        place: place_name.to_owned(),
        temp: format!("{}", temp_val.round() as i32),
        text: text.to_owned(),
        icon: icon.to_owned(),
    })
}

fn fetch_open_meteo(client: &reqwest::blocking::Client, place: &Place) -> Option<Snapshot> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={:.4}&longitude={:.4}&current=temperature_2m,weather_code,is_day&timezone=auto",
        place.latitude, place.longitude
    );
    let text = client.get(url).send().ok()?.text().ok()?;
    parse_open_meteo_snapshot(&place.place, &text)
}

fn fetch_qweather(client: &reqwest::blocking::Client, place: &Place) -> Option<Snapshot> {
    let credentials = credentials()?;
    let token = token(&credentials)?;
    let point = format!("{:.2},{:.2}", place.longitude, place.latitude);
    let url = format!(
        "https://{}/v7/weather/now?location={point}&lang=zh&unit=m",
        credentials.host
    );
    let body: serde_json::Value = serde_json::from_str(
        &client
            .get(url)
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .ok()?
            .text()
            .ok()?,
    )
    .ok()?;
    if body.get("code").and_then(|code| code.as_str()) != Some("200") {
        return None;
    }
    let current = body.get("now")?;
    let text = |key: &str| {
        current
            .get(key)
            .and_then(|field| field.as_str())
            .unwrap_or_default()
            .to_string()
    };
    Some(Snapshot {
        place: place.place.clone(),
        temp: text("temp"),
        text: text("text"),
        icon: text("icon"),
    })
}

fn fetch(client: &reqwest::blocking::Client, place: &Place) -> Option<Snapshot> {
    // Use QWeather if the user explicitly configured personal credentials;
    // otherwise (and on any QWeather failure) use zero-config Open-Meteo.
    if let Some(snap) = fetch_qweather(client, place) {
        return Some(snap);
    }
    fetch_open_meteo(client, place)
}

#[cfg(test)]
mod tests {
    use super::{geocoded_name, parse_open_meteo_snapshot, scene_of, system_fix, wmo_to_icon_and_text};

    #[test]
    fn open_meteo_wmo_codes_map_to_expected_scenes() {
        assert_eq!(scene_of(wmo_to_icon_and_text(0, true).0).key, "clear");
        assert_eq!(scene_of(wmo_to_icon_and_text(0, false).0).key, "nclear");
        assert_eq!(scene_of(wmo_to_icon_and_text(1, true).0).key, "pcloud");
        assert_eq!(scene_of(wmo_to_icon_and_text(2, false).0).key, "ncloud");
        assert_eq!(scene_of(wmo_to_icon_and_text(3, true).0).key, "over");
        assert_eq!(scene_of(wmo_to_icon_and_text(45, true).0).key, "fog");
        assert_eq!(scene_of(wmo_to_icon_and_text(51, true).0).key, "ldrizzle");
        assert_eq!(scene_of(wmo_to_icon_and_text(63, true).0).key, "lrain");
        assert_eq!(scene_of(wmo_to_icon_and_text(65, true).0).key, "hrain");
        assert_eq!(scene_of(wmo_to_icon_and_text(73, true).0).key, "snow");
        assert_eq!(scene_of(wmo_to_icon_and_text(95, true).0).key, "thunder");
    }

    #[test]
    fn parses_open_meteo_current_payload() {
        let json = r#"{"current":{"temperature_2m":18.6,"weather_code":2,"is_day":1}}"#;
        let snap = parse_open_meteo_snapshot("北京", json).expect("valid open-meteo json");
        assert_eq!(snap.place, "北京");
        assert_eq!(snap.temp, "19");
        assert_eq!(snap.text, "多云");
        assert_eq!(snap.icon, "103");
        assert_eq!(scene_of(&snap.icon).key, "cloudy");
    }

    #[test]
    fn every_code_the_sheet_knows_lands_on_one_of_its_twelve_states() {
        assert_eq!(scene_of("100").key, "clear");
        assert_eq!(scene_of("150").key, "nclear");
        assert_eq!(scene_of("101").key, "pcloud");
        assert_eq!(scene_of("103").key, "cloudy");
        assert_eq!(scene_of("104").key, "over");
        assert_eq!(scene_of("305").key, "ldrizzle");
        assert_eq!(scene_of("306").key, "lrain");
        assert_eq!(scene_of("310").key, "hrain");
        assert_eq!(scene_of("302").key, "thunder");
        assert_eq!(scene_of("400").key, "snow");
        assert_eq!(scene_of("501").key, "fog");
        assert_eq!(scene_of("999").key, "cloudy");
    }

    /// Not an assertion — this machine either has a fix or it does not, and
    /// the run prints what the service answered so the cache can be checked
    /// against it.
    #[test]
    fn the_location_service_answers_or_says_why() {
        let fix = system_fix();
        println!("system fix: {fix:?}");
        if let Some((latitude, longitude, _)) = fix {
            let client = reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(12))
                .build()
                .unwrap();
            println!("geocoded: {:?}", geocoded_name(&client, latitude, longitude));
        }
    }

    /// Offscreen Direct2D visual check: renders all 12 static weather scenes
    /// (plus lite-tier samples), the fixed Occupancy ring gauge, and the pure
    /// white Clock dial into raw BGRA dumps when `WINOVA_WIDGET_PREVIEW_DIR` is
    /// set. Opens zero visible windows.
    #[test]
    #[ignore]
    fn render_widgets_preview() {
        let Ok(out_dir) = std::env::var("WINOVA_WIDGET_PREVIEW_DIR") else {
            return;
        };
        let out_dir = std::path::PathBuf::from(out_dir);
        let _ = std::fs::create_dir_all(&out_dir);

        // SAFETY: Test-thread COM + DispatcherQueue init for headless D2D rendering.
        let _dq = unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            windows::Win32::System::WinRT::CreateDispatcherQueueController(
                windows::Win32::System::WinRT::DispatcherQueueOptions {
                    dwSize: std::mem::size_of::<
                        windows::Win32::System::WinRT::DispatcherQueueOptions,
                    >() as u32,
                    threadType: windows::Win32::System::WinRT::DQTYPE_THREAD_CURRENT,
                    apartmentType: windows::Win32::System::WinRT::DQTAT_COM_STA,
                },
            )
            .expect("dispatcher queue")
        };
        let device = muelle_canvas::Device::new().expect("d2d device");
        let side = 158.0f32;
        let scale = 2.0f32;
        let px = (side * scale).round() as u32;
        let corner = side * 0.145;
        let u = side / super::VIEW;

        let samples: [(&str, &str, &str, &str); 12] = [
            ("clear", "北京", "24", "晴"),
            ("pcloud", "上海", "21", "少云"),
            ("cloudy", "杭州", "18", "多云"),
            ("over", "成都", "15", "阴"),
            ("ldrizzle", "苏州", "14", "小雨"),
            ("lrain", "广州", "19", "中雨"),
            ("hrain", "深圳", "22", "暴雨"),
            ("thunder", "重庆", "20", "雷阵雨"),
            ("fog", "武汉", "12", "雾"),
            ("snow", "哈尔滨", "-8", "小雪"),
            ("nclear", "东京", "13", "晴夜"),
            ("ncloud", "北京", "9", "多云夜"),
        ];

        for (key, place, temp, text) in samples {
            let scene = super::SHEET
                .iter()
                .find(|s| s.key == key)
                .expect("scene exists");
            let snap = super::Snapshot {
                place: place.to_owned(),
                temp: temp.to_owned(),
                text: text.to_owned(),
                icon: "100".to_owned(),
            };
            let pixels = device
                .paint_pixels(px, px, scale, (0.0, 0.0), |canvas| {
                    super::paint_sky_card(canvas, scene, side, corner, true)?;
                    super::paint_labels(canvas, &device, scene, &snap, side, u)
                })
                .expect("paint weather card");
            std::fs::write(out_dir.join(format!("weather_{key}.bgra")), &pixels)
                .expect("write weather bgra");
        }

        // Lite tier samples for comparison (cloudy + thunder).
        for (key, place, temp, text) in [
            ("cloudy", "杭州 · 精简", "18", "多云"),
            ("thunder", "重庆 · 精简", "20", "雷阵雨"),
        ] {
            let scene = super::SHEET
                .iter()
                .find(|s| s.key == key)
                .expect("scene exists");
            let snap = super::Snapshot {
                place: place.to_owned(),
                temp: temp.to_owned(),
                text: text.to_owned(),
                icon: "100".to_owned(),
            };
            let pixels = device
                .paint_pixels(px, px, scale, (0.0, 0.0), |canvas| {
                    super::paint_sky_card(canvas, scene, side, corner, false)?;
                    super::paint_labels(canvas, &device, scene, &snap, side, u)
                })
                .expect("paint lite weather");
            std::fs::write(out_dir.join(format!("weather_lite_{key}.bgra")), &pixels)
                .expect("write lite bgra");
        }

        // Occupancy ring gauge (light + dark) with representative values matching
        // user's screenshot (CPU 18%, RAM 48%, Disk 0%) using exact card::gauge.
        for (tag, dark) in [("light", false), ("dark", true)] {
            let look = super::Look {
                side,
                width: side,
                scale,
                dark,
                style: crate::widgets::WidgetStyle::from_dark(dark),
            };
            let occ_pixels = device
                .paint_pixels(px, px, scale, (0.0, 0.0), |canvas| {
                    super::card::plate(canvas, &look)?;
                    let middle = side * 0.305;
                    let width = side * 0.041;
                    let gap = side * 0.0145;
                    let outer = side * 0.2075 - width / 2.0;
                    let center = side * 0.064 + side * 0.2075;
                    let rings = [
                        (18.0f32, super::card::rgb(0x7A, 0x1C, 0x36), super::card::rgb(0xFF, 0x2A, 0x6D)),
                        (48.0f32, super::card::rgb(0x2F, 0x6B, 0x0C), super::card::rgb(0x92, 0xE8, 0x00)),
                        (0.0f32, super::card::rgb(0x11, 0x4E, 0x70), super::card::rgb(0x14, 0xA0, 0xDC)),
                    ];
                    for (idx, (val, track, arc)) in rings.into_iter().enumerate() {
                        let radius = outer - idx as f32 * (width + gap);
                        super::card::gauge(canvas, center, middle, radius, width, val, track, arc)?;
                    }
                    let rows = [
                        ("CPU 18%", super::card::rgb(0xE1, 0x2C, 0x64)),
                        ("RAM 48%", super::card::rgb(0x63, 0xAC, 0x00)),
                        ("SSD 0%", super::card::rgb(0x2B, 0x9F, 0xD4)),
                    ];
                    let em = side * 0.094;
                    let pitch = side * 0.102;
                    let mut y = side * 0.641;
                    for (label, ink) in rows {
                        canvas.text(
                            label,
                            muelle_canvas::Rect::new(side * 0.088, y - em * 0.6, side * 0.82, em * 1.25),
                            &super::card::style(em, muelle_canvas::Weight::Semibold),
                            &muelle_canvas::Paint::solid(ink),
                        )?;
                        y += pitch;
                    }
                    Ok(())
                })
                .expect("paint occupancy");
            std::fs::write(out_dir.join(format!("occ_{tag}.bgra")), &occ_pixels)
                .expect("write occ bgra");

            let clock = crate::widgets::clock::Clock::new();
            let clock_pixels = device
                .paint_pixels(px, px, scale, (0.0, 0.0), |canvas| {
                    clock.paint(canvas, &look)
                })
                .expect("paint clock");
            std::fs::write(out_dir.join(format!("clock_{tag}.bgra")), &clock_pixels)
                .expect("write clock bgra");
        }
    }
}
