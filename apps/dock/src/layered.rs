//! A window whose whole content is handed to Windows in one call.
//!
//! Every other surface in the shell is a composition visual: the compositor
//! takes the tree a frame after the window it belongs to has been composed for
//! the first time, so a brand new window shows one frame of its own frame —
//! DWM's backdrop, no content — before the tree lands. For a window that is
//! already on screen that frame is a blink; for a popup it is the transparent
//! box the user sees first, and no ordering of "wait, then show" removes it,
//! because the wait *is* that frame.
//!
//! `UpdateLayeredWindow` has no such frame. The bitmap and the visibility are
//! one call: the first time the window is composited, the pixels are already
//! the panel. That is what a menu needs, and it is why this file exists next
//! to the composition path rather than replacing it — panels that animate
//! (the Launchpad, the control centre) keep the visual tree, and popups that
//! must arrive whole use this.

use anyhow::{Context, Result};
use std::ptr::null_mut;
use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, SIZE},
    Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
        HDC, HGDIOBJ, ReleaseDC, SelectObject,
    },
    UI::WindowsAndMessaging::{
        SW_HIDE, SW_SHOWNA, ShowWindow, ULW_ALPHA, UPDATE_LAYERED_WINDOW_FLAGS, UpdateLayeredWindow,
    },
};

/// A layered window and the DIB its pixels are written through.
///
/// The bitmap is kept between frames: a menu repaints whenever the highlight
/// moves, and rebuilding the DIB on every repaint would allocate a surface
/// per mouse move for no reason but a resize.
pub struct Layered {
    hwnd: HWND,
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

/// A DIB section, cancelled out of `HGDIOBJ` for `SelectObject`.
type HBITMAP = windows::Win32::Graphics::Gdi::HBITMAP;

impl Layered {
    /// Takes over a window created with `WS_EX_LAYERED`, and gives it a bitmap
    /// to be painted through.
    pub fn new(hwnd: HWND) -> Result<Self> {
        // SAFETY: the screen DC is borrowed for the two calls that need it,
        // and every GDI object made here is released by `Drop`.
        unsafe {
            let screen = GetDC(None);
            let memory = CreateCompatibleDC(Some(screen));
            let mut layered = Self {
                hwnd,
                screen,
                memory,
                bitmap: HBITMAP::default(),
                previous: HGDIOBJ::default(),
                bits: null_mut(),
                width: 0,
                height: 0,
            };
            layered.reshape(1, 1)?;
            Ok(layered)
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Gives the window `pixels` — premultiplied BGRA, rows top down — at
    /// `(x, y)`, and shows it. One call: there is no moment in between when
    /// the window exists on screen without them.
    pub fn present(&mut self, x: i32, y: i32, width: i32, height: i32, pixels: &[u8]) -> Result<()> {
        self.present_alpha(x, y, width, height, pixels, 255)
    }

    /// Same as [`Self::present`] with an explicit whole-window opacity `alpha`
    /// (`0..=255`) for smooth 60fps fade-in/out entrance animations.
    pub fn present_alpha(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        pixels: &[u8],
        alpha: u8,
    ) -> Result<()> {
        let (width, height) = (width.max(1), height.max(1));
        self.reshape(width, height)?;
        let needed = (width * height * 4) as usize;
        let source = &pixels[..pixels.len().min(needed)];
        // SAFETY: the DIB is at least `width * height * 4` bytes and is only
        // written to while no other thread reads it.
        unsafe {
            std::ptr::copy_nonoverlapping(source.as_ptr(), self.bits, source.len());
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: every handle passed here is live and owned by this struct;
        // the destination point and size outlive the call.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                Some(self.screen),
                Some(&POINT { x, y }),
                Some(&SIZE {
                    cx: width,
                    cy: height,
                }),
                Some(self.memory),
                Some(&POINT { x: 0, y: 0 }),
                COLORREF(0),
                Some(&blend),
                UPDATE_LAYERED_WINDOW_FLAGS(ULW_ALPHA.0),
            )
            .map_err(|error| {
                anyhow::anyhow!("UpdateLayeredWindow {width}x{height} at {x},{y}: {error}")
            })?;
        }
        // Shown after the bitmap, never before: a layered window's visible
        // content *is* its bitmap, so this is the step that makes the panel
        // appear, and it appears finished.
        // SAFETY: our own window; visibility only.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNA);
        }
        Ok(())
    }

    /// Hides the window. Its bitmap stays, so the next `present` is a copy and
    /// a call rather than a surface to build.
    pub fn hide(&self) {
        // SAFETY: our own window.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Rebuilds the DIB when — and only when — the size actually changed.
    fn reshape(&mut self, width: i32, height: i32) -> Result<()> {
        if (width, height) == (self.width, self.height) {
            return Ok(());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: rows top down, the order every other buffer here
                // is in, so a copy never has to be flipped.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // SAFETY: the header is initialized, the pointer is written by the
        // call, and the objects replace the ones released below.
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = SelectObject(self.memory, self.previous);
                let _ = DeleteObject(self.bitmap.into());
            }
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(Some(self.screen), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .context("a layered window needs a DIB to paint through")?;
            self.previous = SelectObject(self.memory, bitmap.into());
            self.bitmap = bitmap;
            self.bits = bits.cast();
            self.width = width;
            self.height = height;
        }
        Ok(())
    }
}

impl Drop for Layered {
    fn drop(&mut self) {
        // SAFETY: all three are GDI objects this struct created and still owns;
        // the screen DC is returned once.
        unsafe {
            if !self.bitmap.is_invalid() {
                let _ = SelectObject(self.memory, self.previous);
                let _ = DeleteObject(self.bitmap.into());
            }
            let _ = DeleteDC(self.memory);
            let _ = ReleaseDC(None, self.screen);
        }
    }
}
