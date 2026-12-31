//! Standalone native wallpaper layer (`WinovaWallpaper`).
//!
//! Draws the user's configured Windows wallpaper directly with Direct2D +
//! DirectComposition + WIC when no external wallpaper engine (Wallpaper Engine)
//! has claimed `Progman`/`WorkerW`. Zero dependency on `explorer.exe`.
//!
//! Strictly coexists with `DesktopHost`: when WPE claims `WorkerW`, this window
//! hides itself cleanly so WPE owns the background unimpeded.

use std::{
    cell::RefCell,
    mem::size_of,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicIsize, Ordering},
};

use anyhow::Result;
use muelle_canvas::{Canvas, Color, Device, Gradient, GradientStop, Paint, Quality, Rect};
use muelle_shell::watch::RegistryWatch;
use windows::{
    UI::Composition::{ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
            Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
                WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
            },
        },
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
            LibraryLoader::GetModuleHandleW,
            Registry::{
                HKEY_CURRENT_USER, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
            },
            WinRT::Composition::ICompositorDesktopInterop,
        },
        UI::{
            Controls::Dialogs::{
                GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST,
                OPENFILENAMEW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, HWND_BOTTOM,
                RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
                SM_YVIRTUALSCREEN, SPI_GETDESKWALLPAPER, SPI_SETDESKWALLPAPER,
                SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SetWindowPos, ShowWindow, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
                SystemParametersInfoW, WM_APP, WM_DISPLAYCHANGE, WM_SETTINGCHANGE, WNDCLASSW,
                WS_CLIPSIBLINGS, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, PCWSTR, w},
};
use windows_numerics::Vector2;

use crate::gfx::Gfx;

const CLASS: PCWSTR = w!("WinovaWallpaper");
const WM_RELOAD: u32 = WM_APP + 95;
const SPI_SETDESKWALLPAPER_U: usize = SPI_SETDESKWALLPAPER.0 as usize;

thread_local! {
    static WALLPAPER: RefCell<Option<Wallpaper>> = const { RefCell::new(None) };
}

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static PAINTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Fill,
    Fit,
    Stretch,
    Tile,
    Center,
    Span,
}

struct DecodedImage {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

struct Wallpaper {
    hwnd: HWND,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    sprite: SpriteVisual,
    canvas: Canvas,
    device: Device,
    origin_x: i32,
    origin_y: i32,
    width: u32,
    height: u32,
    visible: bool,
    _reg_watch: Option<RegistryWatch>,
}

/// True once the standalone wallpaper window exists and has painted a frame.
pub fn is_painted() -> bool {
    PAINTED.load(Ordering::Acquire)
}

/// Starts the standalone wallpaper window (hidden until `set_visible(true)`).
pub fn start(gfx: &Gfx) -> Result<()> {
    stop();
    let (vx, vy, vw, vh) = virtual_bounds();
    let hwnd = create_window(vx, vy, vw as i32, vh as i32)?;
    let c = gfx.compositor.clone();
    let target = unsafe {
        c.cast::<ICompositorDesktopInterop>()?
            .CreateDesktopWindowTarget(hwnd, false)?
    };
    let root = c.CreateContainerVisual()?;
    root.SetSize(Vector2::new(vw as f32, vh as f32))?;
    root.SetIsVisible(true)?;

    let device = gfx.device().clone();
    let canvas = device.canvas(vw, vh)?;
    let brush = canvas.brush(&device)?;
    let sprite = c.CreateSpriteVisual()?;
    sprite.SetSize(Vector2::new(vw as f32, vh as f32))?;
    sprite.SetBrush(&brush)?;
    root.Children()?.InsertAtTop(&sprite)?;
    target.SetRoot(&root)?;

    let reg_watch = RegistryWatch::new(
        w!("Control Panel\\Desktop"),
        false,
        hwnd.0 as isize,
        WM_RELOAD,
    );

    let mut wall = Wallpaper {
        hwnd,
        _target: target,
        root,
        sprite,
        canvas,
        device,
        origin_x: vx,
        origin_y: vy,
        width: vw,
        height: vh,
        visible: false,
        _reg_watch: reg_watch,
    };
    wall.repaint()?;
    WINDOW.store(hwnd.0 as isize, Ordering::Release);
    WALLPAPER.with(|cell| *cell.borrow_mut() = Some(wall));
    Ok(())
}

pub fn stop() {
    WINDOW.store(0, Ordering::Release);
    PAINTED.store(false, Ordering::Release);
    let previous = WALLPAPER.with(|cell| cell.borrow_mut().take());
    if let Some(wall) = previous {
        unsafe {
            let _ = DestroyWindow(wall.hwnd);
        }
    }
}

/// Shows or hides the standalone wallpaper depending on whether Wallpaper Engine
/// has claimed `Progman`/`WorkerW`.
pub fn set_visible(show: bool) {
    WALLPAPER.with(|cell| {
        if let Ok(mut slot) = cell.try_borrow_mut()
            && let Some(wall) = slot.as_mut()
        {
            if wall.visible == show {
                return;
            }
            wall.visible = show;
            unsafe {
                if show {
                    let _ = ShowWindow(wall.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        wall.hwnd,
                        Some(HWND_BOTTOM),
                        wall.origin_x,
                        wall.origin_y,
                        wall.width as i32,
                        wall.height as i32,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                } else {
                    let _ = ShowWindow(wall.hwnd, SW_HIDE);
                }
            }
        }
    });
}

/// Requests an immediate reload of the current Windows wallpaper image.
pub fn reload() {
    let raw = WINDOW.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                Some(HWND(raw as *mut _)),
                WM_RELOAD,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Opens a native file dialog on a background thread so the user can pick a
/// wallpaper image and apply it via Windows' standard `SPI_SETDESKWALLPAPER`.
pub fn pick_and_set_wallpaper() {
    std::thread::Builder::new()
        .name("winova-wallpaper-picker".into())
        .spawn(|| {
            let mut file_buf = vec![0u16; 1024];
            let filter: Vec<u16> =
                "图片文件 (*.jpg;*.jpeg;*.png;*.bmp;*.webp)\0*.jpg;*.jpeg;*.png;*.bmp;*.webp\0所有文件 (*.*)\0*.*\0\0"
                    .encode_utf16()
                    .collect();
            let title: Vec<u16> = "选择桌面壁纸\0".encode_utf16().collect();
            let mut ofn = OPENFILENAMEW {
                lStructSize: size_of::<OPENFILENAMEW>() as u32,
                lpstrFilter: PCWSTR(filter.as_ptr()),
                lpstrFile: windows::core::PWSTR(file_buf.as_mut_ptr()),
                nMaxFile: file_buf.len() as u32,
                lpstrTitle: PCWSTR(title.as_ptr()),
                Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
                ..Default::default()
            };
            let ok = unsafe { GetOpenFileNameW(&mut ofn) }.as_bool();
            if !ok {
                return;
            }
            let len = file_buf.iter().position(|&u| u == 0).unwrap_or(0);
            if len == 0 {
                return;
            }
            let path = String::from_utf16_lossy(&file_buf[..len]);
            let mut wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
            unsafe {
                let _ = SystemParametersInfoW(
                    SPI_SETDESKWALLPAPER,
                    0,
                    Some(wide.as_mut_ptr().cast()),
                    SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
                );
            }
            reload();
        })
        .ok();
}

impl Wallpaper {
    fn relayout(&mut self) -> Result<()> {
        let (vx, vy, vw, vh) = virtual_bounds();
        self.origin_x = vx;
        self.origin_y = vy;
        self.width = vw;
        self.height = vh;
        self.root.SetSize(Vector2::new(vw as f32, vh as f32))?;
        self.sprite.SetSize(Vector2::new(vw as f32, vh as f32))?;
        self.canvas.resize(&self.device, vw, vh)?;
        if self.visible {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_BOTTOM),
                    vx,
                    vy,
                    vw as i32,
                    vh as i32,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        self.repaint()
    }

    fn repaint(&mut self) -> Result<()> {
        let path = resolve_wallpaper_path();
        let decoded = path.as_deref().and_then(decode_wic);
        let fit = read_fit_mode();
        let bg = read_background_color();
        let monitors = monitor_rects();
        let (ox, oy, vw, vh) = (self.origin_x, self.origin_y, self.width as f32, self.height as f32);

        self.canvas.draw(&self.device, |d2d| {
            // Solid background color or tasteful dark gradient fallback when no image exists.
            if let Some(decoded) = decoded.as_ref() {
                d2d.clear(bg);
                let bitmap = d2d.bitmap(&decoded.bgra, decoded.width, decoded.height)?;
                let (iw, ih) = (decoded.width as f32, decoded.height as f32);
                if matches!(fit, Fit::Span) || monitors.is_empty() {
                    let dest = Rect::new(0.0, 0.0, vw, vh);
                    draw_fitted(d2d, &bitmap, iw, ih, dest, fit)?;
                } else {
                    for mon in &monitors {
                        let dest = Rect::new(
                            (mon.left - ox) as f32,
                            (mon.top - oy) as f32,
                            (mon.right - mon.left).max(1) as f32,
                            (mon.bottom - mon.top).max(1) as f32,
                        );
                        d2d.push_clip(dest);
                        draw_fitted(d2d, &bitmap, iw, ih, dest, fit)?;
                        d2d.pop_clip();
                    }
                }
            } else {
                let grad = Gradient::new(
                    vec![
                        GradientStop {
                            at: 0.0,
                            color: Color::from_rgba8(18, 28, 44, 255),
                        },
                        GradientStop {
                            at: 0.55,
                            color: Color::from_rgba8(24, 42, 66, 255),
                        },
                        GradientStop {
                            at: 1.0,
                            color: Color::from_rgba8(14, 22, 34, 255),
                        },
                    ],
                    135.0,
                );
                d2d.fill_rect(Rect::new(0.0, 0.0, vw, vh), &Paint::Linear(grad))?;
            }
            Ok(())
        })?;
        PAINTED.store(true, Ordering::Release);
        Ok(())
    }
}

fn draw_fitted(
    d2d: &muelle_canvas::D2d,
    bitmap: &muelle_canvas::Bitmap,
    iw: f32,
    ih: f32,
    dest: Rect,
    fit: Fit,
) -> Result<()> {
    if iw <= 0.0 || ih <= 0.0 {
        return Ok(());
    }
    match fit {
        Fit::Stretch => d2d.draw_bitmap_with(bitmap, dest, 1.0, Quality::Cubic),
        Fit::Center => {
            let x = dest.x + (dest.width - iw) / 2.0;
            let y = dest.y + (dest.height - ih) / 2.0;
            d2d.draw_bitmap_with(bitmap, Rect::new(x, y, iw, ih), 1.0, Quality::Linear)
        }
        Fit::Fit => {
            let s = (dest.width / iw).min(dest.height / ih);
            let (w, h) = (iw * s, ih * s);
            let x = dest.x + (dest.width - w) / 2.0;
            let y = dest.y + (dest.height - h) / 2.0;
            d2d.draw_bitmap_with(bitmap, Rect::new(x, y, w, h), 1.0, Quality::Cubic)
        }
        Fit::Fill | Fit::Span => {
            let s = (dest.width / iw).max(dest.height / ih);
            let (w, h) = (iw * s, ih * s);
            let x = dest.x + (dest.width - w) / 2.0;
            let y = dest.y + (dest.height - h) / 2.0;
            d2d.draw_bitmap_with(bitmap, Rect::new(x, y, w, h), 1.0, Quality::Cubic)
        }
        Fit::Tile => {
            let mut y = dest.y;
            while y < dest.y + dest.height {
                let mut x = dest.x;
                while x < dest.x + dest.width {
                    d2d.draw_bitmap_with(bitmap, Rect::new(x, y, iw, ih), 1.0, Quality::Linear)?;
                    x += iw;
                }
                y += ih;
            }
            Ok(())
        }
    }
}

fn virtual_bounds() -> (i32, i32, u32, u32) {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32;
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32;
        (x, y, w, h)
    }
}

fn monitor_rects() -> Vec<RECT> {
    let mut rects: Vec<RECT> = Vec::new();
    unsafe extern "system" fn cb(
        _mon: HMONITOR,
        _dc: HDC,
        rc: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        if !rc.is_null() {
            unsafe { (&mut *(data.0 as *mut Vec<RECT>)).push(*rc) };
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(std::ptr::from_mut(&mut rects) as isize),
        );
    }
    rects
}

fn resolve_wallpaper_path() -> Option<PathBuf> {
    let mut buf = vec![0u16; 1024];
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    if ok {
        let len = buf.iter().position(|&u| u == 0).unwrap_or(0);
        if len > 0 {
            let p = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let transcoded = std::env::var_os("APPDATA")
        .map(PathBuf::from)?
        .join("Microsoft")
        .join("Windows")
        .join("Themes")
        .join("TranscodedWallpaper");
    transcoded.is_file().then_some(transcoded)
}

fn read_reg_sz(subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    unsafe {
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, Some(0), KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut size: u32 = 0;
        let _ = RegGetValueW(hkey, None, value, RRF_RT_REG_SZ, None, None, Some(&mut size));
        if size == 0 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize / 2) + 1];
        let res = RegGetValueW(
            hkey,
            None,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() {
            return None;
        }
        let len = buf.iter().position(|&u| u == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

fn read_fit_mode() -> Fit {
    let tile = read_reg_sz(w!("Control Panel\\Desktop"), w!("TileWallpaper"))
        .is_some_and(|v| v.trim() == "1");
    if tile {
        return Fit::Tile;
    }
    match read_reg_sz(w!("Control Panel\\Desktop"), w!("WallpaperStyle"))
        .as_deref()
        .map(str::trim)
    {
        Some("0") => Fit::Center,
        Some("2") => Fit::Stretch,
        Some("6") => Fit::Fit,
        Some("22") => Fit::Span,
        _ => Fit::Fill,
    }
}

fn read_background_color() -> Color {
    if let Some(raw) = read_reg_sz(w!("Control Panel\\Colors"), w!("Background")) {
        let parts: Vec<u8> = raw
            .split_whitespace()
            .filter_map(|s| s.parse::<u8>().ok())
            .collect();
        if parts.len() == 3 {
            return Color::from_rgba8(parts[0], parts[1], parts[2], 255);
        }
    }
    Color::from_rgba8(18, 28, 44, 255)
}

fn decode_wic(path: &Path) -> Option<DecodedImage> {
    let wide: Vec<u16> = path
        .to_string_lossy()
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                PCWSTR(wide.as_ptr()),
                None,
                windows::Win32::Foundation::GENERIC_READ,
                WICDecodeMetadataCacheOnLoad,
            )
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
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return None;
        }
        let stride = width.checked_mul(4)?;
        let len = (stride as usize).checked_mul(height as usize)?;
        let mut bgra = vec![0u8; len];
        converter.CopyPixels(std::ptr::null(), stride, &mut bgra).ok()?;
        Some(DecodedImage {
            width,
            height,
            bgra,
        })
    }
}

fn create_window(x: i32, y: i32, width: i32, height: i32) -> Result<HWND> {
    let hwnd = unsafe {
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wallpaper_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            CLASS,
            w!("Winova Wallpaper"),
            WS_POPUP | WS_CLIPSIBLINGS,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            None,
        )?
    };
    Ok(hwnd)
}

unsafe extern "system" fn wallpaper_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_RELOAD => {
            WALLPAPER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(wall) = slot.as_mut()
                {
                    if let Some(watch) = &mut wall._reg_watch {
                        watch.arm();
                    }
                    let _ = wall.repaint();
                }
            });
            LRESULT(0)
        }
        WM_SETTINGCHANGE if wparam.0 == SPI_SETDESKWALLPAPER_U => {
            reload();
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            WALLPAPER.with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut()
                    && let Some(wall) = slot.as_mut()
                {
                    let _ = wall.relayout();
                }
            });
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
