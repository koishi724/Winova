//! The wash behind the top menu bar.
//!
//! It used to be painted inside the bar's own composition. That made the bar's
//! window a full-width, 72 px tall, topmost surface: it covered the top of
//! every application window, and because a topmost window takes the mouse
//! first, a window dragged to the top of the screen could not be dragged at
//! all — the bar's hit test could only hand the click to another window of
//! its own thread.
//!
//! The wash lives in a window of its own, **one layer above the wallpaper**:
//! directly under the desktop drawing layer, which is itself under the icons'
//! hit proxy, under the cards and under every application window. It is a
//! layered window, so it never takes the mouse.
//!
//! That position is the whole contract. Above the cards, the tint darkens the
//! widgets; above an application it tints the user's window whenever one is
//! dragged onto the bar. Both were reported, and both came from the same line:
//! `set_visible` passed `None` as the insert target — `HWND_TOP` — on every
//! refresh.

use anyhow::Result;
use muelle_shell::system::{self, TOP_SCRIM_HEIGHT};
use std::{mem::size_of, ptr::null_mut};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
            HDC, ReleaseDC, SelectObject,
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, FindWindowW, RegisterClassW, SetWindowPos,
            UpdateLayeredWindow, ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, SWP_HIDEWINDOW, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
        },
    },
    core::w,
};

/// A window that only paints the fade under the bar.
pub struct TopScrim {
    hwnd: HWND,
    /// The window the wash hangs under, when the caller knows it. Resolved by
    /// class when it does not — the bar is created before the desktop layer is.
    anchor: Option<HWND>,
    screen: RECT,
    width: i32,
    height: i32,
    /// The screen's device context, the source of the layered update.
    dc: HDC,
    memory: HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    previous: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut core::ffi::c_void,
}

unsafe extern "system" fn scrim_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Standard forwarding for our own window.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

impl TopScrim {
    /// Creates the window and paints the first fade.
    ///
    /// The window is created hidden and placed under the desktop layer before
    /// it is shown, so it never flashes above the windows.
    pub fn create(screen: RECT, scale: f32) -> Result<Self> {
        let width = (screen.right - screen.left).max(1);
        let height = ((TOP_SCRIM_HEIGHT * scale).round() as i32).max(1);
        // SAFETY: A class and a window are created on the UI thread; the
        // window lives until the process exits.
        let hwnd = unsafe {
            let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)?;
            let class = w!("WinovaTopScrim");
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(scrim_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                // Layered and transparent: the window is excluded from hit
                // testing, so it never keeps the mouse from the windows
                // below. This is the one thing a topmost bar cannot do.
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class,
                w!("Winova Top Scrim"),
                WS_POPUP,
                screen.left,
                screen.top,
                width,
                height,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };

        // SAFETY: The GDI objects are released by `Drop`.
        let (dc, memory, bitmap, previous, bits) = unsafe {
            let screen_dc = GetDC(None);
            let memory_dc = CreateCompatibleDC(Some(screen_dc));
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
            let mut bits: *mut core::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(Some(screen_dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let previous = SelectObject(memory_dc, bitmap.into());
            (screen_dc, memory_dc, bitmap, previous, bits)
        };

        let mut scrim = Self {
            hwnd,
            anchor: None,
            screen,
            width,
            height,
            dc,
            memory,
            bitmap,
            previous,
            bits,
        };
        scrim.paint(false)?;
        Ok(scrim)
    }

    /// Repaints the fade. `white` picks a white wash (for a light backdrop);
    /// a black wash is the default.
    pub fn paint(&mut self, white: bool) -> Result<()> {
        // SAFETY: The buffer belongs to our own bitmap and is `width` by
        // `height` pixels of four bytes.
        unsafe {
            let pixels = self.bits.cast::<u8>();
            for y in 0..self.height {
                let offset = if self.height > 1 {
                    y as f32 / (self.height - 1) as f32
                } else {
                    0.0
                };
                let alpha = system::top_scrim_alpha(offset);
                // A layered window is composited with premultiplied alpha.
                let (r, g, b) = if white { (alpha, alpha, alpha) } else { (0, 0, 0) };
                for x in 0..self.width {
                    let pixel = pixels.add((y * self.width + x) as usize * 4);
                    *pixel = b;
                    *pixel.add(1) = g;
                    *pixel.add(2) = r;
                    *pixel.add(3) = alpha;
                }
            }
        }

        let destination = POINT {
            x: self.screen.left,
            y: self.screen.top,
        };
        let size = SIZE {
            cx: self.width as i32,
            cy: self.height as i32,
        };
        let source = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: AC_SRC_ALPHA as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: Our own window and our own bitmap.
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                Some(self.dc),
                Some(&destination),
                Some(&size),
                Some(self.memory),
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
        }
        Ok(())
    }

    /// Puts the wash under the given window, which is how it ends up below
    /// every application window: the desktop layer is already under all of
    /// them.
    pub fn place_below(&mut self, anchor: Option<HWND>) {
        self.anchor = anchor;
        self.restack();
    }

    /// The layer the wash hangs under: the desktop drawing layer.
    fn anchor_window(&self) -> Option<HWND> {
        self.anchor.or_else(|| {
            // SAFETY: Read-only class lookups; the handles are only used as a
            // Z-order reference.
            unsafe { FindWindowW(w!("WinovaDesktop"), None) }
                .ok()
                .or_else(|| unsafe { FindWindowW(w!("WinovaDesktopHit"), None) }.ok())
        })
    }

    /// Puts the wash directly under the desktop layer, if it is not there.
    ///
    /// One Z-order call, and the pairing it enforces is the whole point of
    /// this window: under the drawing layer means over the wallpaper and under
    /// everything else — the icons, the cards, the bar and every application.
    /// `SetWindowPos` with an insert target puts the window *below* it, so the
    /// drawing layer is the correct reference for "just above the wallpaper".
    fn restack(&mut self) {
        let Some(insert) = self.anchor_window() else {
            return;
        };
        // SAFETY: Our own live window; Z-order only.
        unsafe {
            let above = windows::Win32::UI::WindowsAndMessaging::GetWindow(
                self.hwnd,
                windows::Win32::UI::WindowsAndMessaging::GW_HWNDPREV,
            )
            .unwrap_or_default();
            if above.0 == insert.0 {
                return;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(insert),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// Shows or hides the wash with the bar.
    ///
    /// Showing must not touch the Z order. The insert target `None` means
    /// `HWND_TOP`, and this runs on every refresh — which is how the wash kept
    /// climbing back to the top of the band: a window dragged to the bar got
    /// the tint drawn over it, and the next try did not, because the last thing
    /// that ran was a placement instead of a show.
    pub fn set_visible(&mut self, visible: bool) {
        if visible {
            self.restack();
        }
        // SAFETY: Our own live window.
        unsafe {
            let flags = if visible { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
            let _ = SetWindowPos(
                self.hwnd,
                None,
                self.screen.left,
                self.screen.top,
                self.width,
                self.height,
                flags | SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }
}

impl Drop for TopScrim {
    fn drop(&mut self) {
        // SAFETY: Everything created here is ours; the handles are still live.
        unsafe {
            let _ = SelectObject(self.memory, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.memory);
            ReleaseDC(None, self.dc);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}
