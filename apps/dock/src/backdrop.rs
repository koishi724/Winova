//! The picture behind a popup, taken once and blurred by hand.
//!
//! It used to be DWM's job: `DWMWA_USE_HOSTBACKDROPBRUSH` gives a window the
//! real desktop blurred live behind it, which is exactly the glass the design
//! wants. The trouble is that DWM paints that backdrop as soon as the window
//! exists — before the window's own content has arrived — so the first frame
//! of every popup was a blurred rectangle with nothing in it: the transparent
//! box that appeared a frame before the menu.
//!
//! Taking the picture ourselves costs one `BitBlt` of the panel's rectangle
//! and a blur on a quarter-size copy of it, and it makes the glass part of the
//! panel's pixels. Nothing is drawn by Windows any more, so there is no frame
//! that can hold the glass without the menu.

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM},
        Graphics::{
            Dwm::DwmFlush,
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC,
                CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC,
                SRCCOPY, SelectObject,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetClassNameW, GetWindowDisplayAffinity, GetWindowThreadProcessId,
            IsWindowVisible, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        },
    },
    core::BOOL,
};

/// The window classes of this shell that are drawn *over* the desktop rather
/// than being part of it: cards, menus, flyouts, transient overlays.
///
/// Anything here is invisible to the photographs taken by [`capture`] and
/// [`grab`], because those photographs are meant to show what is behind the
/// card being opened — and a card opened back to back with another one used to
/// photograph the last frames of the one it replaced. That is how a network
/// sheet came up with the control centre baked into its glass.
///
/// The wallpaper stack is deliberately absent: the desktop window paints the
/// picture the glass is supposed to show, so taking it out would leave a black
/// hole where the wallpaper was.
const OVERLAYS: &[&str] = &[
    "WinovaControlCenter",
    "WinovaNetwork",
    "WinovaNotifications",
    "WinovaHud",
    "WinovaMenu",
    "WinovaMenuSettings",
    "WinovaSearch",
    "WinovaLaunchpad",
    "WinovaMultiWindowView",
    "WinovaFlight",
    "WinovaWidgetGallery",
    "WinovaWidgetDrag",
];

/// Every overlay of this process currently on screen, kept out of captures
/// until this guard is dropped.
///
/// `WDA_EXCLUDEFROMCAPTURE` is the only way to be left out of a screen read: it
/// keeps the window exactly as it looks on the monitor and removes it from
/// every capture path, so the rectangle it covers reads as whatever is under
/// it. DWM applies the change on its next composition, hence the flush — the
/// photograph is taken between the flush and the restore.
struct Hidden(Vec<HWND>);

impl Hidden {
    fn new() -> Self {
        let mut found: Vec<HWND> = Vec::new();
        // SAFETY: the callback receives a pointer to `found`, which outlives
        // the call and is not touched by anything else meanwhile.
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM((&raw mut found) as isize));
            let mut changed = false;
            for window in &found {
                // A window that went away or refuses the attribute (layered
                // windows do) is simply left in the picture.
                if SetWindowDisplayAffinity(*window, WDA_EXCLUDEFROMCAPTURE).is_ok() {
                    changed = true;
                }
            }
            if changed {
                let _ = DwmFlush();
            }
        }
        Self(found)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        if self.0.is_empty() {
            return;
        }
        // SAFETY: these handles were live windows of this process a moment
        // ago; one that has closed since just fails the call.
        unsafe {
            for window in &self.0 {
                let _ = SetWindowDisplayAffinity(*window, WDA_NONE);
            }
            let _ = DwmFlush();
        }
    }
}

/// The `EnumWindows` callback behind [`Hidden::new`]: collects the visible
/// overlays of this process.
unsafe extern "system" fn collect(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: `found` is the `&mut Vec<HWND>` handed over by `Hidden::new`.
    let found = unsafe { &mut *(found.0 as *mut Vec<HWND>) };
    // SAFETY: every query below is about a live window handed to us by the
    // enumeration itself.
    let ours = unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&raw mut pid));
        pid == std::process::id()
    };
    if !ours || !unsafe { IsWindowVisible(window).as_bool() } {
        return BOOL::from(true);
    }
    let mut name = [0u16; 64];
    // SAFETY: the buffer is ours and its length is passed with it.
    let length = unsafe { GetClassNameW(window, &mut name) };
    if length <= 0 {
        return BOOL::from(true);
    }
    let class = String::from_utf16_lossy(&name[..length as usize]);
    if class == "WinovaFlight"
        && (crate::flight::is_capturing()
            || window.0 as isize == crate::flight::capturing_stand())
    {
        return BOOL::from(true);
    }
    if OVERLAYS.contains(&class.as_str()) {
        let mut affinity = WDA_NONE.0;
        // SAFETY: as above; the value is a plain `u32`.
        unsafe {
            let _ = GetWindowDisplayAffinity(window, &raw mut affinity);
        }
        // One that is already out of captures is not ours to put back.
        if affinity != WDA_EXCLUDEFROMCAPTURE.0 {
            found.push(window);
        }
    }
    BOOL::from(true)
}

/// Every `DOWNSCALE` pixels of the screen become one pixel of the blur. Four
/// is enough to make the blur cheap and still keep the desktop's shapes — the
/// glass is meant to be unrecognisable, not gone.
const DOWNSCALE: i32 = 4;
/// Two box passes of this radius, on the downscaled copy, read as one blur
/// once it is stretched back; four screen pixels per blur pixel put the reach
/// at about 16 px.
///
/// 6 (then 4, 3 on paper) made the strip a flat grey: whatever the tint did,
/// the wallpaper had no shapes left to show through it, which is why rounds of
/// lowering the tint's alpha changed nothing the eye could see. The user
/// picked 2 off a side-by-side of the same wallpaper at r=6/4/3/2/0 — "透明度
/// 我用 2" — because that is the point where the desktop behind is recognisable
/// as colour *and* shape without the text on top losing its background.
///
/// One step up from that, on 2026-12-13: "所有毛玻璃的模糊度稍微加一档". Steps
/// here are whole pixels of the small copy, so one step is 3. The tint did not
/// move — this is the blur, nothing else.
const BLUR_RADIUS: i32 = 3;
const BLUR_PASSES: usize = 2;

/// A downscaled, blurred picture of a rectangle of the desktop.
pub struct Glass {
    pub bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl Glass {
    /// The part of this picture that lies under `(x, y, width, height)`, in
    /// screen pixels measured from the picture's own top-left.
    ///
    /// The picture is downscaled by [`DOWNSCALE`], so the crop is taken in that
    /// space: a card cut out of a larger shot lines up with the card's own
    /// rectangle to within a blur pixel, which is invisible at this radius and
    /// saves taking one screen copy per card.
    #[must_use]
    pub fn crop(&self, x: i32, y: i32, width: i32, height: i32) -> Option<Glass> {
        let step = DOWNSCALE;
        let x0 = (x.max(0) / step).min(self.width as i32 - 1);
        let y0 = (y.max(0) / step).min(self.height as i32 - 1);
        let w = ((width.max(1) + step - 1) / step).min(self.width as i32 - x0).max(1);
        let h = ((height.max(1) + step - 1) / step).min(self.height as i32 - y0).max(1);
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for row in 0..h {
            let from = (((y0 + row) * self.width as i32 + x0) * 4) as usize;
            let to = (row * w * 4) as usize;
            bgra[to..to + (w * 4) as usize].copy_from_slice(&self.bgra[from..from + (w * 4) as usize]);
        }
        Some(Glass {
            bgra,
            width: w as u32,
            height: h as u32,
        })
    }
}

/// Takes the screen under `(x, y, width, height)` and blurs it.
///
/// `None` when the rectangle is empty or the screen cannot be read; the caller
/// then paints the tint alone, which is what the panel looked like before the
/// glass existed at all.
pub fn capture(x: i32, y: i32, width: i32, height: i32) -> Option<Glass> {
    let shot = grab(x, y, width, height)?;
    Some(blur(&shot.bgra, shot.width, shot.height))
}

/// The same picture, unblurred and at full size.
///
/// A panel that is only a slice of a larger picture needs this: blurring first
/// and cropping after drags the colours of whatever is next to the slice into
/// it — a bright window edge one band above a thin bar washed the whole bar
/// white. Crop first, then [`blur`].
#[must_use]
pub fn grab(x: i32, y: i32, width: i32, height: i32) -> Option<Glass> {
    // Anything this shell itself is showing stays out of its own photograph;
    // see [`Hidden`].
    let _hidden = Hidden::new();
    let (width, height) = (width.max(1), height.max(1));
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    // SAFETY: the DIB is created for exactly this rectangle, the blit writes
    // only inside it, and every handle is released before returning.
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Top down, so the copy out is a straight `memcpy`.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap =
            CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok();
        let Some(bitmap) = bitmap else {
            let _ = DeleteDC(memory);
            let _ = ReleaseDC(None, screen);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(memory);
            let _ = ReleaseDC(None, screen);
            return None;
        }
        let previous = SelectObject(memory, bitmap.into());
        // A failed blit leaves the buffer black, which reads as a dark panel
        // rather than as a missing one; the tint still draws over it.
        let _ = BitBlt(memory, 0, 0, width, height, Some(screen), x, y, SRCCOPY);
        std::ptr::copy_nonoverlapping(bits.cast::<u8>(), pixels.as_mut_ptr(), pixels.len());
        let _ = SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        let _ = ReleaseDC(None, screen);
    }
    Some(Glass {
        bgra: pixels,
        width: width as u32,
        height: height as u32,
    })
}

/// Shrinks `pixels` by [`DOWNSCALE`] and blurs the small copy.
pub(crate) fn blur(pixels: &[u8], width: u32, height: u32) -> Glass {
    let step = DOWNSCALE as u32;
    let small_width = (width / step).max(1);
    let small_height = (height / step).max(1);
    let mut small = vec![0u8; (small_width * small_height * 4) as usize];
    // Box average: one pixel of the small copy is the mean of the block it
    // covers, which is the first half of a blur and the whole of the shrink.
    for y in 0..small_height {
        for x in 0..small_width {
            let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
            let mut count = 0u32;
            for dy in 0..step {
                let sy = (y * step + dy).min(height - 1);
                for dx in 0..step {
                    let sx = (x * step + dx).min(width - 1);
                    let at = ((sy * width + sx) * 4) as usize;
                    b += u32::from(pixels[at]);
                    g += u32::from(pixels[at + 1]);
                    r += u32::from(pixels[at + 2]);
                    count += 1;
                }
            }
            let at = ((y * small_width + x) * 4) as usize;
            small[at] = (b / count) as u8;
            small[at + 1] = (g / count) as u8;
            small[at + 2] = (r / count) as u8;
            // Opaque: the screen has no alpha, and the glass is a background.
            small[at + 3] = 255;
        }
    }
    let mut scratch = vec![0u8; small.len()];
    for _ in 0..BLUR_PASSES {
        box_pass(&small, &mut scratch, small_width, small_height, true);
        box_pass(&scratch, &mut small, small_width, small_height, false);
    }
    Glass {
        bgra: small,
        width: small_width,
        height: small_height,
    }
}

/// One separable box blur pass: along rows when `rows`, down columns otherwise.
///
/// Edges are clamped rather than faded, so the panel's border blurs into the
/// colour next to it instead of into transparent black.
fn box_pass(source: &[u8], target: &mut [u8], width: u32, height: u32, rows: bool) {
    let radius = BLUR_RADIUS;
    let span = (radius * 2 + 1) as u32;
    let (outer, inner) = if rows {
        (height, width)
    } else {
        (width, height)
    };
    for o in 0..outer {
        for i in 0..inner {
            let (mut b, mut g, mut r) = (0u32, 0u32, 0u32);
            for k in -radius..=radius {
                let sample = (i as i32 + k).clamp(0, inner as i32 - 1) as u32;
                let (x, y) = if rows { (sample, o) } else { (o, sample) };
                let at = ((y * width + x) * 4) as usize;
                b += u32::from(source[at]);
                g += u32::from(source[at + 1]);
                r += u32::from(source[at + 2]);
            }
            let (x, y) = if rows { (i, o) } else { (o, i) };
            let at = ((y * width + x) * 4) as usize;
            target[at] = (b / span) as u8;
            target[at + 1] = (g / span) as u8;
            target[at + 2] = (r / span) as u8;
            target[at + 3] = 255;
        }
    }
}

/// Writes a BGRA buffer as a 32-bit BMP, for the one-off diagnostics that need
/// to look at what the plate was made of (`WINOVA_PLATE_DUMP`).
pub(crate) fn write_bmp(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    let image_size = width * height * 4;
    let file_size = 14 + 40 + image_size;
    let mut file = std::fs::File::create(path)?;
    file.write_all(b"BM")?;
    file.write_all(&file_size.to_le_bytes())?;
    file.write_all(&0u16.to_le_bytes())?;
    file.write_all(&0u16.to_le_bytes())?;
    file.write_all(&54u32.to_le_bytes())?;
    file.write_all(&40u32.to_le_bytes())?;
    file.write_all(&(width as i32).to_le_bytes())?;
    // Negative: rows stored top down, which is the order the frames arrive in.
    file.write_all(&(-(height as i32)).to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&32u16.to_le_bytes())?;
    file.write_all(&0u32.to_le_bytes())?;
    file.write_all(&image_size.to_le_bytes())?;
    file.write_all(&[0u8; 16])?;
    file.write_all(pixels)
}
