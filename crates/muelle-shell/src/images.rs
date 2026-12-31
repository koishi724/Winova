//! Image decoding for surfaces that do not come from the shell's icon cache
//! (the album art of the now-playing session, for one).
//!
//! WIC is the system decoder, so every format Windows can show — JPEG, PNG,
//! WebP through the store codecs, HEIF where installed — arrives as the same
//! premultiplied BGRA buffer the compositor wants. Decoding happens on the
//! caller's worker thread, never on the UI thread.

use std::path::Path;

use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Graphics::Imaging::{
            CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
            WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
            WICDecodeMetadataCacheOnDemand,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Shell::{
            PropertiesSystem::{
                GPS_FASTPROPERTIESONLY, IPropertyStore, SHGetPropertyStoreFromParsingName,
            },
            SHCreateMemStream,
        },
    },
    core::{GUID, HSTRING},
};

use crate::icons::IconImage;

/// Longest side kept for compact album art covers.
const MAX_SIDE: u32 = 128;

/// Decodes an in-memory picture into premultiplied BGRA, scaled down to
/// `MAX_SIDE`. Returns `None` for anything the system cannot decode.
pub fn decode(bytes: &[u8]) -> Option<IconImage> {
    decode_scaled(bytes, MAX_SIDE)
}

/// Decodes an in-memory picture (JPEG, PNG, WebP, HEIC, TIFF, BMP, ICO, GIF,
/// etc. — anything Windows WIC supports) into premultiplied BGRA, scaling the
/// longest side down to at most `max_side` pixels.
pub fn decode_scaled(bytes: &[u8], max_side: u32) -> Option<IconImage> {
    if bytes.is_empty() || max_side == 0 {
        return None;
    }
    // SAFETY: Every COM object is created and released inside this call; the
    // stream owns its own copy of `bytes`.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Option<IconImage> {
            let stream = SHCreateMemStream(Some(bytes))?;
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;

            let (mut width, mut height) = (0u32, 0u32);
            converter.GetSize(&mut width, &mut height).ok()?;
            if width == 0 || height == 0 {
                return None;
            }

            let (scaled_width, scaled_height) = fit(width, height, max_side);
            let stride = scaled_width * 4;
            let mut bgra = vec![0u8; (stride * scaled_height) as usize];
            if (scaled_width, scaled_height) == (width, height) {
                converter
                    .CopyPixels(std::ptr::null(), stride, &mut bgra)
                    .ok()?;
            } else {
                let scaler = factory.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(
                        &converter,
                        scaled_width,
                        scaled_height,
                        WICBitmapInterpolationModeFant,
                    )
                    .ok()?;
                scaler
                    .CopyPixels(std::ptr::null(), stride, &mut bgra)
                    .ok()?;
            }
            Some(IconImage {
                width: scaled_width,
                height: scaled_height,
                bgra,
            })
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        result
    }
}

/// Center-crops to a square, the shape a cover tile is drawn in. Players
/// normally send square art; this only guards the odd wide one.
pub fn square(image: IconImage) -> IconImage {
    let side = image.width.min(image.height);
    if side == 0 || (image.width == side && image.height == side) {
        return image;
    }
    let left = (image.width - side) / 2;
    let top = (image.height - side) / 2;
    let mut bgra = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        let start = (((top + y) * image.width + left) * 4) as usize;
        bgra.extend_from_slice(&image.bgra[start..start + (side * 4) as usize]);
    }
    IconImage {
        width: side,
        height: side,
        bgra,
    }
}

fn fit(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_side {
        return (width, height);
    }
    let scale = max_side as f32 / longest as f32;
    (
        ((width as f32 * scale).round() as u32).max(1),
        ((height as f32 * scale).round() as u32).max(1),
    )
}

/// Lightweight metadata extracted from Windows Shell Property Store for Quick
/// Look (video duration/resolution/fps, audio artist/album/bitrate, image size).
#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub duration_secs: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f32>,
    pub bitrate_kbps: Option<u32>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub title: Option<String>,
}

const PKEY_MEDIA_DURATION: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03),
    pid: 3,
};
const PKEY_AUDIO_BITRATE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440490_4c8b_11d1_8b70_080036b11a03),
    pid: 4,
};
const PKEY_VIDEO_WIDTH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4c8b_11d1_8b70_080036b11a03),
    pid: 3,
};
const PKEY_VIDEO_HEIGHT: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4c8b_11d1_8b70_080036b11a03),
    pid: 4,
};
const PKEY_VIDEO_FPS: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x64440491_4c8b_11d1_8b70_080036b11a03),
    pid: 6,
};
const PKEY_IMAGE_WIDTH: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x6444048f_4c8b_11d1_8b70_080036b11a03),
    pid: 3,
};
const PKEY_IMAGE_HEIGHT: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x6444048f_4c8b_11d1_8b70_080036b11a03),
    pid: 4,
};
const PKEY_MUSIC_ARTIST: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x56a3372e_ce9c_11d2_9f0e_006097c686f6),
    pid: 2,
};
const PKEY_MUSIC_ALBUM: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x56a3372e_ce9c_11d2_9f0e_006097c686f6),
    pid: 4,
};
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9),
    pid: 2,
};

/// Reads fast shell properties (video duration, frame dimensions, fps, audio
/// tags, image dimensions) without opening a heavy media pipeline.
#[must_use]
pub fn media_info(path: &Path) -> Option<MediaInfo> {
    let wide = HSTRING::from(path.as_os_str());
    // SAFETY: COM apartment is initialized and balanced; property store is read-only.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Option<MediaInfo> {
            let store: IPropertyStore =
                SHGetPropertyStoreFromParsingName(&wide, None, GPS_FASTPROPERTIESONLY).ok()?;

            let get_u64 = |key: &PROPERTYKEY| -> Option<u64> {
                let pv = store.GetValue(key).ok()?;
                u64::try_from(&pv)
                    .ok()
                    .or_else(|| u32::try_from(&pv).ok().map(u64::from))
                    .filter(|&v| v > 0)
            };
            let get_u32 = |key: &PROPERTYKEY| -> Option<u32> {
                let pv = store.GetValue(key).ok()?;
                u32::try_from(&pv).ok().filter(|&v| v > 0)
            };
            let get_str = |key: &PROPERTYKEY| -> Option<String> {
                let pv = store.GetValue(key).ok()?;
                let s = pv.to_string();
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            };

            let duration_secs = get_u64(&PKEY_MEDIA_DURATION).map(|ticks| ticks as f64 / 10_000_000.0);
            let width = get_u32(&PKEY_VIDEO_WIDTH).or_else(|| get_u32(&PKEY_IMAGE_WIDTH));
            let height = get_u32(&PKEY_VIDEO_HEIGHT).or_else(|| get_u32(&PKEY_IMAGE_HEIGHT));
            let fps = get_u32(&PKEY_VIDEO_FPS).map(|mfps| mfps as f32 / 1000.0);
            let bitrate_kbps = get_u32(&PKEY_AUDIO_BITRATE).map(|bps| bps / 1000);
            let artist = get_str(&PKEY_MUSIC_ARTIST);
            let album = get_str(&PKEY_MUSIC_ALBUM);
            let title = get_str(&PKEY_TITLE);

            if duration_secs.is_none()
                && width.is_none()
                && height.is_none()
                && artist.is_none()
                && album.is_none()
            {
                return None;
            }
            Some(MediaInfo {
                duration_secs,
                width,
                height,
                fps,
                bitrate_kbps,
                artist,
                album,
                title,
            })
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        result
    }
}
