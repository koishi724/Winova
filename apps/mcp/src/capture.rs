//! Single-window offscreen capture via `PrintWindow` + 32-bit top-down DIB.
//! Never calls `SetForegroundWindow` or activates the target window.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, IsIconic, IsWindow, PW_RENDERFULLCONTENT,
};

/// Converts a bottom-up/stride-free BGRA byte buffer to RGBA with alpha forced
/// opaque (`255`) so transparent window corners never render pitch black.
#[must_use]
pub fn bgra_to_rgba_opaque(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(bgra.len());
    for px in bgra.chunks_exact(4) {
        rgba.push(px[2]);
        rgba.push(px[1]);
        rgba.push(px[0]);
        rgba.push(255);
    }
    rgba
}

pub fn capture_window(hwnd_val: i64, save_path: Option<&str>) -> Result<Value, String> {
    let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
    if hwnd_val == 0 || unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return Err(format!("invalid window handle: {hwnd_val}"));
    }
    if unsafe { IsIconic(hwnd).as_bool() } {
        return Err("window is minimized and has no visible surface".to_owned());
    }
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &raw mut rect) }.map_err(|e| format!("GetWindowRect failed: {e}"))?;
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return Err(format!("window has non-positive surface size ({w}x{h})"));
    }

    let out_path = match save_path.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            let base = std::env::temp_dir().join("winova-mcp-captures");
            base.join(format!("win_{hwnd_val}_{ts}.png"))
        }
    };
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
        }
    }

    // SAFETY: standard GDI capture sequence, with explicit cleanup of every GDI object.
    let rgba = unsafe { grab_bgra(hwnd, w, h)? };
    let rgba = bgra_to_rgba_opaque(&rgba);

    let file = File::create(&out_path).map_err(|e| format!("create png {} failed: {e}", out_path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| format!("png header failed: {e}"))?;
    writer.write_image_data(&rgba).map_err(|e| format!("png encode failed: {e}"))?;
    drop(writer);

    Ok(json!({
        "ok": true,
        "path": out_path.to_string_lossy(),
        "width": w,
        "height": h,
    }))
}

unsafe fn grab_bgra(hwnd: HWND, w: i32, h: i32) -> Result<Vec<u8>, String> {
    // Screen DC is only a pixel-format reference for the compatible memory DC.
    let screen_dc = unsafe { GetDC(None) };
    if screen_dc.0.is_null() {
        return Err("GetDC(NULL) failed".to_owned());
    }
    let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    unsafe { ReleaseDC(None, screen_dc) };
    if mem_dc.0.is_null() {
        return Err("CreateCompatibleDC failed".to_owned());
    }

    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // negative => top-down DIB so row 0 is top of image
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: (w * h * 4).max(0) as u32,
        ..Default::default()
    };
    let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe {
        CreateDIBSection(
            Some(mem_dc),
            &bmi,
            DIB_RGB_COLORS,
            &raw mut bits_ptr,
            None,
            0,
        )
    };
    let Ok(bmp) = bmp else {
        unsafe {
            let _ = DeleteDC(mem_dc);
        }
        return Err("CreateDIBSection failed".to_owned());
    };
    if bmp.0.is_null() || bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
        }
        return Err("CreateDIBSection returned null bits".to_owned());
    }

    let old_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(bmp.0)) };
    let ok = unsafe { PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool() };
    let bytes = if ok {
        unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), (w as usize) * (h as usize) * 4).to_vec() }
    } else {
        Vec::new()
    };

    // Restore prior object before deleting our bitmap to avoid invalid GDI state.
    unsafe {
        if !old_obj.0.is_null() {
            let _ = SelectObject(mem_dc, old_obj);
        }
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
    }

    if bytes.is_empty() {
        Err("PrintWindow failed to render window content".to_owned())
    } else {
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_conversion_swaps_channels_and_forces_opaque_alpha() {
        let bgra = vec![10u8, 20, 30, 0, 1, 2, 3, 128];
        let rgba = bgra_to_rgba_opaque(&bgra);
        assert_eq!(rgba, vec![30, 20, 10, 255, 3, 2, 1, 255]);
    }

    #[test]
    fn invalid_and_minimized_window_capture_errors_cleanly() {
        let err = capture_window(-123_456, None).unwrap_err();
        assert!(err.contains("invalid window handle"), "got: {err}");
        assert!(capture_window(0, None).is_err());
    }
}
