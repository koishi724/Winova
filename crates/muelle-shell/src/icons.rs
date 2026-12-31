use std::mem::size_of;

use thiserror::Error;
use windows::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC,
            GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
        },
        UI::Shell::{
            IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
            SIIGBF_ICONONLY, SIIGBF_RESIZETOFIT,
        },
    },
    core::HSTRING,
};

#[derive(Debug, Error)]
pub enum IconError {
    #[error("el shell no pudo generar el icono de `{name}`")]
    Shell {
        name: String,
        #[source]
        source: windows::core::Error,
    },
    #[error("no se pudieron leer los píxeles del icono de `{0}`")]
    Pixels(String),
}

/// Square BGRA icon with premultiplied alpha and top-to-bottom rows.
#[derive(Clone, PartialEq, Eq)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for IconImage {
    /// Size only: the pixels are four bytes apiece and print as noise.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IconImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

struct OwnedBitmap(HBITMAP);

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        // SAFETY: This HBITMAP is owned by us (returned by GetImage) and is not used afterward.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

pub fn load_icon(parsing_name: &str, size: u32) -> Result<IconImage, IconError> {
    let mut best = request_icon(parsing_name, size)?;
    // Some programs hand the shell one small artwork and nothing larger: asked
    // for 256, it returns that artwork at its own size on a nearly transparent
    // plate, which reads as a tiny logo in a full tile. Asking again smaller
    // gets the artwork at the size it was drawn, and drawing *that* up to the
    // tile is sharp where enlarging the plate would not be.
    let mut side = size;
    while ink(&best) < NARROW_INK && side > MIN_ICON_SIDE {
        side /= 2;
        let Ok(smaller) = request_icon(parsing_name, side) else {
            break;
        };
        if ink(&smaller) <= ink(&best) {
            // The smaller request is no fuller: the plate is all there is.
            break;
        }
        best = smaller;
    }
    Ok(fit(best))
}

fn request_icon(parsing_name: &str, size: u32) -> Result<IconImage, IconError> {
    let shell_error = |source| IconError::Shell {
        name: parsing_name.to_owned(),
        source,
    };
    let side = size as i32;

    // SAFETY: The strings and structures passed to each call remain alive for its duration.
    let bitmap = unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(parsing_name), None).map_err(shell_error)?;
        OwnedBitmap(
            factory
                .GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
                .map_err(shell_error)?,
        )
    };

    read_pixels(&bitmap).ok_or_else(|| IconError::Pixels(parsing_name.to_owned()))
}

/// Loads a file's *thumbnail* — the picture the shell extracts from the
/// content, which is what a file manager shows instead of a sheet icon.
///
/// `size` is the edge the result should fit in; the shell may return a larger
/// bitmap (`BIGGERSIZEOK` lets it hand over what it has cached), and the caller
/// scales it down, which keeps quality instead of blurring.
pub fn load_thumbnail(parsing_name: &str, size: u32) -> Result<IconImage, IconError> {
    let shell_error = |source| IconError::Shell {
        name: parsing_name.to_owned(),
        source,
    };
    let side = size as i32;

    // SAFETY: The string stays alive for the call; the bitmap is owned.
    let bitmap = unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(parsing_name), None).map_err(shell_error)?;
        OwnedBitmap(
            factory
                .GetImage(
                    SIZE {
                        cx: side,
                        cy: side,
                    },
                    SIIGBF_BIGGERSIZEOK | SIIGBF_RESIZETOFIT,
                )
                .map_err(shell_error)?,
        )
    };

    read_pixels(&bitmap)
        .map(fit)
        .ok_or_else(|| IconError::Pixels(parsing_name.to_owned()))
}

fn read_pixels(bitmap: &OwnedBitmap) -> Option<IconImage> {
    let mut desc = BITMAP::default();
    // SAFETY: `desc` has the size specified in its size field.
    let written = unsafe {
        GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut desc).cast()),
        )
    };
    if written == 0 || desc.bmWidth <= 0 || desc.bmHeight <= 0 {
        return None;
    }
    let (width, height) = (desc.bmWidth as u32, desc.bmHeight as u32);

    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: desc.bmWidth,
            // A negative height specifies top-down rows.
            biHeight: -desc.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgra = vec![0u8; (width * height * 4) as usize];
    // SAFETY: The buffer has `width * height * 4` bytes, the amount GetDIBits writes at 32 bpp.
    let lines = unsafe {
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap.0,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        lines
    };
    if lines == 0 {
        return None;
    }

    // Legacy icons without an alpha channel have an alpha value of 0 for every pixel.
    if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        bgra.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|px| px[3] = 255);
    }
    let image = IconImage {
        width,
        height,
        bgra,
    };
    Some(premultiplied(image))
}

/// Pixels from another source (a tray icon, for one) need the same treatment
/// as shell icons: legacy alpha repair, premultiplication, and the empty-border
/// crop. Kept here so every icon in the shell goes through one path.
pub(crate) fn from_pixels(width: u32, height: u32, mut bgra: Vec<u8>) -> IconImage {
    if bgra.as_chunks::<4>().0.iter().all(|px| px[3] == 0) {
        bgra.as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|px| px[3] = 255);
    }
    fit(premultiplied(IconImage {
        width,
        height,
        bgra,
    }))
}

/// How much of the canvas the artwork has to fill before it is left alone.
const FILL_THRESHOLD: f32 = 0.85;
/// Margin left around an icon that had to be enlarged, as a fraction of its side.
const FILL_MARGIN: f32 = 0.03;
/// Alpha at which a pixel counts as artwork rather than a halo.
///
/// Some programs give the shell a single small logo, and it hands back a
/// 256-pixel image holding that logo at its own size on a nearly transparent
/// plate. Measured at one or two units of alpha that plate *is* the artwork, so
/// the crop finds nothing to crop and a 48-pixel logo is drawn at 48 pixels in
/// a full tile. Half alpha is the line between the two.
const INK_ALPHA: u8 = 128;
/// Faint threshold, used only to catch icons whose every pixel sits below
/// [`INK_ALPHA`] — a soft glow cropped as nothing would lose its picture.
const HALO_ALPHA: u8 = 24;
/// Below this share of the canvas the artwork is a small logo in a big image,
/// and the shell is worth asking again at a smaller size.
const NARROW_INK: f32 = 0.45;
/// No point asking the shell for anything smaller than this.
const MIN_ICON_SIDE: u32 = 24;

/// The box the artwork occupies, measured at [`INK_ALPHA`]. Falls back to the
/// faint threshold when an icon carries nothing solid at all, so a picture
/// drawn entirely in low alpha is cropped rather than ignored.
fn ink_bounds(image: &IconImage) -> Option<(usize, usize, usize, usize)> {
    let bounds = |alpha: u8| -> Option<(usize, usize, usize, usize)> {
        let (width, height) = (image.width as usize, image.height as usize);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0usize, 0usize);
        for y in 0..height {
            let row = y * width * 4;
            for x in 0..width {
                if image.bgra[row + x * 4 + 3] >= alpha {
                    left = left.min(x);
                    top = top.min(y);
                    right = right.max(x);
                    bottom = bottom.max(y);
                }
            }
        }
        (right >= left && bottom >= top).then_some((left, top, right, bottom))
    };
    bounds(INK_ALPHA).or_else(|| bounds(HALO_ALPHA))
}

/// The share of the canvas the artwork spans on its tighter axis.
fn ink(image: &IconImage) -> f32 {
    let Some((left, top, right, bottom)) = ink_bounds(image) else {
        return 0.0;
    };
    let width = image.width as f32;
    let height = image.height as f32;
    (((right - left + 1) as f32) / width).min(((bottom - top + 1) as f32) / height)
}

/// The shell returns some icons at their native size in the middle of a large
/// canvas, a 32-pixel picture in a 256-pixel box, so they draw far smaller
/// than their neighbours. Crops the empty border and scales the artwork up,
/// keeping its proportions.
///
/// The border is measured at [`INK_ALPHA`], not at every non-zero pixel: the
/// same programs often ship a barely visible plate around the logo, and a
/// threshold that counts it leaves nothing to crop.
///
/// Deliberately *not* fitted to a square: stretching each axis to the margin
/// (tried, reverted) makes the wide and tall Windows icons — Terminal's window,
/// Notepad's sheet — fill their slot at the cost of 40 % distortion, and a row
/// of visibly deformed app icons is worse than a row of honest ones. An icon
/// that is genuinely not square stays smaller on one axis, as it is on Windows
/// itself.
fn fit(image: IconImage) -> IconImage {
    let (width, height) = (image.width as usize, image.height as usize);
    let Some((left, top, right, bottom)) = ink_bounds(&image) else {
        return image;
    };
    let (art_width, art_height) = (right - left + 1, bottom - top + 1);
    if art_width as f32 >= width as f32 * FILL_THRESHOLD
        && art_height as f32 >= height as f32 * FILL_THRESHOLD
    {
        return image;
    }
    let room = 1.0 - 2.0 * FILL_MARGIN;
    let scale = (width as f32 * room / art_width as f32)
        .min(height as f32 * room / art_height as f32);
    let (scale_x, scale_y) = (scale, scale);
    let (drawn_width, drawn_height) = (art_width as f32 * scale_x, art_height as f32 * scale_y);
    let (offset_x, offset_y) = (
        (width as f32 - drawn_width) / 2.0,
        (height as f32 - drawn_height) / 2.0,
    );
    let mut bgra = vec![0u8; width * height * 4];
    let sample = |x: usize, y: usize, channel: usize| -> u16 {
        u16::from(image.bgra[(y * width + x) * 4 + channel])
    };
    for y in 0..height {
        let source_y = (y as f32 + 0.5 - offset_y) / scale_y - 0.5 + top as f32;
        for x in 0..width {
            let source_x = (x as f32 + 0.5 - offset_x) / scale_x - 0.5 + left as f32;
            let index = (y * width + x) * 4;
            if source_x < left as f32
                || source_y < top as f32
                || source_x >= (left + art_width) as f32
                || source_y >= (top + art_height) as f32
            {
                continue;
            }
            // Bilinear, clamped to the artwork.
            let (x0, y0) = (
                (source_x.floor().max(0.0) as usize).min(width - 1),
                (source_y.floor().max(0.0) as usize).min(height - 1),
            );
            let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
            let (fx, fy) = (source_x - source_x.floor(), source_y - source_y.floor());
            let (fx, fy) = (fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0));
            for channel in 0..4 {
                let upper = sample(x0, y0, channel) as f32 * (1.0 - fx)
                    + sample(x1, y0, channel) as f32 * fx;
                let lower = sample(x0, y1, channel) as f32 * (1.0 - fx)
                    + sample(x1, y1, channel) as f32 * fx;
                bgra[index + channel] =
                    (upper * (1.0 - fy) + lower * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    IconImage {
        width: image.width,
        height: image.height,
        bgra,
    }
}

/// Icons with a colour channel above their alpha are straight-alpha, and a
/// composition surface that takes premultiplied pixels draws their
/// antialiased edges too bright: a pale rim around the whole picture.
fn premultiplied(mut image: IconImage) -> IconImage {
    let mut partial = 0usize;
    let mut straight = 0usize;
    for pixel in image.bgra.as_chunks::<4>().0 {
        let alpha = pixel[3];
        if alpha > 8 && alpha < 248 {
            partial += 1;
            if pixel[0].max(pixel[1]).max(pixel[2]) > alpha + 2 {
                straight += 1;
            }
        }
    }
    // A handful of rounded pixels is noise; most of the edge means the icon
    // was never multiplied.
    if partial == 0 || straight * 100 < partial {
        return image;
    }
    for pixel in image.bgra.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = (u16::from(*channel) * alpha / 255) as u8;
        }
    }
    image
}
