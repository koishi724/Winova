//! The frosted picture the path bar is made of.
//!
//! The bar sits over the listing, and a half-transparent wash over text is not
//! glass — it is a smear you can read through, which is worse than both. What
//! the bar needs is the content behind it, blurred: the same recipe the dock
//! uses for its plate (`apps/dock/src/backdrop.rs`), kept here rather than
//! shared because the two run in different processes and neither should carry
//! the other's module for one function.

/// A blurred copy, at a fraction of the size it came from.
pub struct Glass {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Every `DOWNSCALE` source pixels become one pixel of the blur.
pub const DOWNSCALE: u32 = 4;
/// Half-width of the box, in small pixels.
const RADIUS: i32 = 6;
/// Two passes each way: a box blur twice is close enough to a Gaussian that the
/// eye cannot tell, and it costs a fraction of a real kernel.
const PASSES: usize = 2;

/// Shrinks `pixels` by [`DOWNSCALE`] and blurs the small copy at a caller-chosen opacity.
///
/// A menu's glass sits over the window it belongs to and its blur is meant to
/// be read through the tint alone, so it asks for a full-strength picture; the
/// path bar keeps its own 0.6 because the desktop has to shine through it.
pub fn blur_with(pixels: &[u8], width: u32, height: u32, strength: f32) -> Glass {
    let width = width.max(1);
    let height = height.max(1);
    let small_width = (width / DOWNSCALE).max(1);
    let small_height = (height / DOWNSCALE).max(1);
    let mut small = vec![0u8; (small_width * small_height * 4) as usize];
    // One pixel of the small copy is the mean of the block it covers: that is
    // the shrink and the first half of the blur in a single walk.
    for y in 0..small_height {
        for x in 0..small_width {
            // Colour and alpha together: the picture is premultiplied, so the
            // mean of the channels is the mean of the colours *as weighted by*
            // the alpha, and averaging the alpha alongside is what keeps the
            // gaps between rows transparent instead of turning them black.
            let (mut b, mut g, mut r, mut a) = (0u32, 0u32, 0u32, 0u32);
            let mut count = 0u32;
            for dy in 0..DOWNSCALE {
                let source_y = (y * DOWNSCALE + dy).min(height - 1);
                for dx in 0..DOWNSCALE {
                    let source_x = (x * DOWNSCALE + dx).min(width - 1);
                    let at = ((source_y * width + source_x) * 4) as usize;
                    b += u32::from(pixels[at]);
                    g += u32::from(pixels[at + 1]);
                    r += u32::from(pixels[at + 2]);
                    a += u32::from(pixels[at + 3]);
                    count += 1;
                }
            }
            let at = ((y * small_width + x) * 4) as usize;
            small[at] = (b / count) as u8;
            small[at + 1] = (g / count) as u8;
            small[at + 2] = (r / count) as u8;
            small[at + 3] = (a / count) as u8;
        }
    }
    let mut scratch = vec![0u8; small.len()];
    for _ in 0..PASSES {
        box_pass(&small, &mut scratch, small_width, small_height, true);
        box_pass(&scratch, &mut small, small_width, small_height, false);
    }
    // Faded as premultiplied: scaling the colour by the same factor as the
    // alpha leaves the hue alone and only lets more of the layer below through.
    if strength < 1.0 {
        for pixel in small.chunks_exact_mut(4) {
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) * strength).round() as u8;
            }
            pixel[3] = (f32::from(pixel[3]) * strength).round() as u8;
        }
    }
    Glass {
        bgra: small,
        width: small_width,
        height: small_height,
    }
}

/// One separable box pass: along rows when `rows`, down columns otherwise.
/// Edges clamp, so the bar's border blurs into the colour next to it.
fn box_pass(source: &[u8], target: &mut [u8], width: u32, height: u32, rows: bool) {
    let span = (RADIUS * 2 + 1) as u32;
    let (outer, inner) = if rows {
        (height, width)
    } else {
        (width, height)
    };
    for o in 0..outer {
        for i in 0..inner {
            let (mut b, mut g, mut r, mut a) = (0u32, 0u32, 0u32, 0u32);
            for k in -RADIUS..=RADIUS {
                let sample = (i as i32 + k).clamp(0, inner as i32 - 1) as u32;
                let (x, y) = if rows { (sample, o) } else { (o, sample) };
                let at = ((y * width + x) * 4) as usize;
                b += u32::from(source[at]);
                g += u32::from(source[at + 1]);
                r += u32::from(source[at + 2]);
                a += u32::from(source[at + 3]);
            }
            let (x, y) = if rows { (i, o) } else { (o, i) };
            let at = ((y * width + x) * 4) as usize;
            target[at] = (b / span) as u8;
            target[at + 1] = (g / span) as u8;
            target[at + 2] = (r / span) as u8;
            target[at + 3] = (a / span) as u8;
        }
    }
}

/// Rounds a picture's corners in place, for a panel drawn over it.
///
/// The canvas clips rectangles, not curves, so the corner is cut here: a menu
/// with a square picture under a rounded plate shows four nibs of wall paper.
pub fn round_corners(glass: &mut Glass, radius: f32) {
    let radius = radius.max(0.0);
    if radius <= 0.0 {
        return;
    }
    let (width, height) = (glass.width as f32, glass.height as f32);
    for y in 0..glass.height {
        for x in 0..glass.width {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Distance to the nearest corner's centre, only inside the corner
            // squares; the straight edges need no test.
            let cx = if fx < radius {
                radius
            } else if fx > width - radius {
                width - radius
            } else {
                fx
            };
            let cy = if fy < radius {
                radius
            } else if fy > height - radius {
                height - radius
            } else {
                fy
            };
            if (cx - fx).abs() < 0.001 && (cy - fy).abs() < 0.001 {
                continue;
            }
            let distance = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if distance > radius {
                let at = ((y * glass.width + x) * 4) as usize;
                glass.bgra[at..at + 4].fill(0);
            }
        }
    }
}

/// The same picture at full size, for drawing at 1:1.
///
/// The blur works on a quarter-size copy, and the mask that cuts the corner has
/// to be stated in the pixels it runs on. Upsampling first puts the picture and
/// the corner radius in the same units — otherwise an 8 px corner is applied to
/// an image a quarter of the size and lands 32 px wide.
pub fn resample(glass: &Glass, width: u32, height: u32) -> Glass {
    let width = width.max(1);
    let height = height.max(1);
    if glass.width == width && glass.height == height {
        return Glass {
            bgra: glass.bgra.clone(),
            width,
            height,
        };
    }
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        let sy = (y * glass.height / height).min(glass.height - 1);
        for x in 0..width {
            let sx = (x * glass.width / width).min(glass.width - 1);
            let from = ((sy * glass.width + sx) * 4) as usize;
            let to = ((y * width + x) * 4) as usize;
            bgra[to..to + 4].copy_from_slice(&glass.bgra[from..from + 4]);
        }
    }
    Glass { bgra, width, height }
}
