//! Copying a rectangle of the composed desktop.
//!
//! Each capture allocates an exact-size transient DIB section on the calling
//! thread and releases all GDI handles (`DeleteObject`, `DeleteDC`,
//! `ReleaseDC`) immediately on return. Keeping a static process-wide pool of
//! screen-sized DIBs used to hold 66–132 MB of permanent Private Bytes and
//! violate Win32's same-thread `GetDC`/`ReleaseDC` affinity rule.

use std::{ffi::c_void, mem::size_of};

use windows::Win32::{
    Foundation::RECT,
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ,
        ReleaseDC, SRCCOPY, SelectObject,
    },
};

use crate::icons::IconImage;

/// Same-thread RAII wrapper around a transient screen DC, memory DC, and
/// top-down 32-bpp DIB section sized to the exact capture rectangle.
struct TransientCopier {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl TransientCopier {
    fn new(width: i32, height: i32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative height: top-down rows.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: Every resource allocated here is released either on error
        // below or in `Drop` on the same thread.
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let memory = CreateCompatibleDC(Some(screen));
            if memory.is_invalid() {
                ReleaseDC(None, screen);
                return None;
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap =
                match CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(bmp) => bmp,
                    Err(_) => {
                        let _ = DeleteDC(memory);
                        ReleaseDC(None, screen);
                        return None;
                    }
                };
            if bits.is_null() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(memory);
                ReleaseDC(None, screen);
                return None;
            }
            let previous = SelectObject(memory, bitmap.into());
            Some(Self {
                screen,
                memory,
                bitmap,
                previous,
                bits,
                width,
                height,
            })
        }
    }

    fn grab(&self, left: i32, top: i32) -> Option<IconImage> {
        // SAFETY: `bits` backs a `width × height` top-down 32-bpp DIB valid
        // for the lifetime of `self`.
        unsafe {
            BitBlt(
                self.memory,
                0,
                0,
                self.width,
                self.height,
                Some(self.screen),
                left,
                top,
                SRCCOPY | CAPTUREBLT,
            )
            .ok()?;
            let byte_len = (self.width as usize)
                .checked_mul(self.height as usize)?
                .checked_mul(4)?;
            let mut bgra = vec![0u8; byte_len];
            std::ptr::copy_nonoverlapping(self.bits.cast::<u8>(), bgra.as_mut_ptr(), byte_len);
            // GDI leaves the alpha byte undefined.
            bgra.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .for_each(|pixel| pixel[3] = 255);
            Some(IconImage {
                width: self.width as u32,
                height: self.height as u32,
                bgra,
            })
        }
    }
}

impl Drop for TransientCopier {
    fn drop(&mut self) {
        // SAFETY: All handles were created in `new` on this thread and are
        // released once here.
        unsafe {
            SelectObject(self.memory, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.memory);
            ReleaseDC(None, self.screen);
        }
    }
}

/// Retained for API compatibility. Transient exact-size DIBs are now created
/// on demand so the shell does not keep 66–132 MB of idle full-screen DIBs
/// permanently mapped in RAM.
pub fn prewarm(_screen: RECT) {}

/// Captures `rect` (screen coordinates) as opaque BGRA pixels, top row first.
#[must_use]
pub fn capture(rect: RECT) -> Option<IconImage> {
    let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
    if width <= 0 || height <= 0 {
        return None;
    }
    let copier = TransientCopier::new(width, height)?;
    copier.grab(rect.left, rect.top)
}
