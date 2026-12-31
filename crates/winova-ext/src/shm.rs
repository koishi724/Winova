//! Named shared memory pixel buffer for extension widget surfaces.
//!
//! Binary layout (little-endian):
//! - `0..4`   : magic `b"WEXT"`
//! - `4..8`   : format version (`u32 = 1`)
//! - `8..12`  : `width: u32` (pixels)
//! - `12..16` : `height: u32` (pixels)
//! - `16..`   : premultiplied `BGRA8` pixel data (`width * height * 4` bytes)

use std::ffi::c_void;

use anyhow::{Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
        System::Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            PAGE_READWRITE, UnmapViewOfFile,
        },
    },
    core::PCWSTR,
};

pub const HEADER_BYTES: usize = 16;
pub const MAGIC: &[u8; 4] = b"WEXT";
pub const SHM_VERSION: u32 = 1;

pub struct ShmSurface {
    pub name: String,
    pub max_w: u32,
    pub max_h: u32,
    byte_len: usize,
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// SAFETY: The mapped region is owned exclusively by this handle and guarded
// externally by the host's mutex / sequential pipe protocol.
unsafe impl Send for ShmSurface {}
unsafe impl Sync for ShmSurface {}

impl ShmSurface {
    pub fn create(name: String, width: u32, height: u32) -> Result<Self> {
        let w = width.clamp(1, 2048);
        let h = height.clamp(1, 2048);
        let byte_len = HEADER_BYTES + (w as usize) * (h as usize) * 4;
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();

        // SAFETY: Valid NUL-terminated mapping name and non-zero size.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                byte_len as u32,
                PCWSTR(wide.as_ptr()),
            )?
        };
        // SAFETY: Valid mapping handle just created above.
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, byte_len) };
        if view.Value.is_null() {
            // SAFETY: Close handle on failure.
            unsafe {
                let _ = CloseHandle(handle);
            }
            bail!("MapViewOfFile failed for {name}");
        }

        // Write header so extensions immediately see valid geometry.
        // SAFETY: `view.Value` points to `byte_len >= 16` writable bytes.
        unsafe {
            let slice = std::slice::from_raw_parts_mut(view.Value.cast::<u8>(), byte_len);
            slice.fill(0);
            slice[0..4].copy_from_slice(MAGIC);
            slice[4..8].copy_from_slice(&SHM_VERSION.to_le_bytes());
            slice[8..12].copy_from_slice(&w.to_le_bytes());
            slice[12..16].copy_from_slice(&h.to_le_bytes());
        }

        Ok(Self {
            name,
            max_w: w,
            max_h: h,
            byte_len,
            handle,
            view,
        })
    }

    /// Reads the current premultiplied BGRA8 frame from shared memory.
    pub fn read_bgra(&self) -> Option<(u32, u32, Vec<u8>)> {
        if self.view.Value.is_null() {
            return None;
        }
        // SAFETY: `view.Value` covers `self.byte_len` bytes for lifetime of `self`.
        let slice = unsafe { std::slice::from_raw_parts(self.view.Value.cast::<u8>(), self.byte_len) };
        if &slice[0..4] != MAGIC {
            return None;
        }
        let ver = u32::from_le_bytes(slice[4..8].try_into().ok()?);
        if ver != SHM_VERSION {
            return None;
        }
        let w = u32::from_le_bytes(slice[8..12].try_into().ok()?);
        let h = u32::from_le_bytes(slice[12..16].try_into().ok()?);
        if w == 0 || h == 0 || w > self.max_w || h > self.max_h {
            return None;
        }
        let needed = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        if HEADER_BYTES + needed > self.byte_len {
            return None;
        }
        let pixels = slice[HEADER_BYTES..HEADER_BYTES + needed].to_vec();
        Some((w, h, pixels))
    }

    pub fn raw_ptr(&self) -> *mut c_void {
        self.view.Value
    }
}

impl Drop for ShmSurface {
    fn drop(&mut self) {
        // SAFETY: Paired with `MapViewOfFile` and `CreateFileMappingW`.
        unsafe {
            if !self.view.Value.is_null() {
                let _ = UnmapViewOfFile(self.view);
            }
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}
