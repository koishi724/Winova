//! Direct3D11 → Direct2D → DirectComposition 渲染管线。
//!
//! 关键点：内容画到 composition surface 上，之后由 DWM 合成。
//! 静止时不再提交任何东西，进程完全不参与合成。

use shell_core::DockFrame;
use windows::core::{Interface, Result, HSTRING};
use windows::Foundation::Numerics::Vector2;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT, D2D1CreateFactory, ID2D1Bitmap,
    ID2D1DeviceContext, ID2D1Factory1, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Texture2D,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionSurface, IDCompositionTarget,
    IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGISurface};
use windows::Win32::Graphics::Gdi::{DeleteObject, HBITMAP, HGDIOBJ, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICBitmapUseAlpha,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

/// Dock 底板的配色与几何（第一版写死，后面进 theme）。
#[derive(Debug, Clone, Copy)]
pub struct Backdrop {
    pub color: D2D1_COLOR_F,
    pub radius: f32,
    pub inset: f32,
}

impl Backdrop {
    /// 由主题参数构造，避免上层接触 D2D 类型。
    pub fn new(alpha: f32, radius: f32) -> Self {
        let mut b = Self::default();
        b.color.a = alpha.clamp(0.0, 1.0);
        b.radius = radius;
        b
    }
}

impl Default for Backdrop {
    fn default() -> Self {
        Self {
            // 近黑、略偏冷、半透明
            color: D2D1_COLOR_F {
                r: 0.055,
                g: 0.062,
                b: 0.075,
                a: 0.86,
            },
            radius: 24.0,
            inset: 0.5,
        }
    }
}

struct Surface {
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    surface: IDCompositionSurface,
    width: i32,
    height: i32,
}

pub struct Renderer {
    factory: ID2D1Factory1,
    ctx: ID2D1DeviceContext,
    wic: IWICImagingFactory,
    dwrite: IDWriteFactory,
    dcomp: IDCompositionDevice,
    surfaces: Vec<Surface>,
    icons: Vec<ID2D1Bitmap>,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        unsafe {
            let probe = |tag: &str, e: windows::core::Error| {
                eprintln!("[render] {tag} -> 0x{:08X}", e.code().0 as u32);
                e
            };

            let mut device = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .map_err(|e| probe("D3D11CreateDevice", e))?;
            let device = device.unwrap();
            let dxgi_device: IDXGIDevice = device.cast().map_err(|e| probe("cast IDXGIDevice", e))?;

            let factory: ID2D1Factory1 =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| probe("D2D1CreateFactory", e))?;
            let d2d_device = factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| probe("D2D CreateDevice", e))?;
            let ctx = d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| probe("CreateDeviceContext", e))?;
            let wic: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| probe("WIC factory", e))?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| probe("DWriteCreateFactory", e))?;

            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi_device)
                .map_err(|e| probe("DCompositionCreateDevice", e))?;

            Ok(Self {
                factory,
                ctx,
                wic,
                dwrite,
                dcomp,
                surfaces: Vec::new(),
                icons: Vec::new(),
            })
        }
    }

    /// 给一个窗口建 composition target + surface。返回 surface 下标。
    pub fn add_window(&mut self, hwnd: HWND, width: i32, height: i32) -> Result<usize> {
        unsafe {
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = self.dcomp.CreateVisual()?;
            target.SetRoot(&visual)?;
            let surface = self.dcomp.CreateSurface(
                width as u32,
                height as u32,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ALPHA_MODE_PREMULTIPLIED,
            )?;
            visual.SetContent(&surface)?;
            self.dcomp.Commit()?;
            self.surfaces.push(Surface {
                _target: target,
                _visual: visual,
                surface,
                width,
                height,
            });
            Ok(self.surfaces.len() - 1)
        }
    }

    /// 启动期把 shell 图标位图转成常驻 GPU 纹理，之后运行期不再解码。
    /// 传入的 HBITMAP 所有权转给本函数，转换后释放。
    pub fn add_icons(&mut self, bitmaps: &[HBITMAP]) -> Result<()> {
        unsafe {
            for &h in bitmaps {
                let src = self
                    .wic
                    .CreateBitmapFromHBITMAP(h, HPALETTE::default(), WICBitmapUseAlpha)?;
                let converter = self.wic.CreateFormatConverter()?;
                converter.Initialize(
                    &src,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )?;
                let bitmap: ID2D1Bitmap = self
                    .ctx
                    .CreateBitmapFromWicBitmap(&converter, None)?
                    .cast()?;
                self.icons.push(bitmap);
                let _ = DeleteObject(HGDIOBJ(h.0));
            }
        }
        Ok(())
    }

    /// 按帧清单重画 Dock 的 surface：底板 + 图标。只在状态变化时调用。
    pub fn draw_scene(
        &mut self,
        index: usize,
        backdrop: &Backdrop,
        frame: &DockFrame,
    ) -> Result<()> {
        unsafe {
            let (width, height) = {
                let s = &self.surfaces[index];
                (s.width, s.height)
            };
            let mut offset = POINT::default();
            let dirty = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let tex: ID3D11Texture2D =
                self.surfaces[index].surface.BeginDraw(Some(&dirty), &mut offset)?;
            let dxgi_surface: IDXGISurface = tex.cast()?;
            let bitmap = self
                .ctx
                .CreateBitmapFromDxgiSurface(&dxgi_surface, None)?;
            self.ctx.SetTarget(&bitmap);
            self.ctx.BeginDraw();
            self.ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let i = backdrop.inset;
            let b = frame.backdrop;
            let geometry = self
                .factory
                .CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: b.x + i,
                        top: b.y + i,
                        right: b.x + b.w - i,
                        bottom: b.y + b.h - i,
                    },
                    radiusX: backdrop.radius,
                    radiusY: backdrop.radius,
                })?;
            let brush: ID2D1SolidColorBrush = self
                .ctx
                .CreateSolidColorBrush(&backdrop.color, None)?;
            self.ctx.FillGeometry(&geometry, &brush, None);

            for (slot, rect) in frame.icons.iter().enumerate() {
                if let Some(icon) = self.icons.get(slot) {
                    self.ctx.DrawBitmap(
                        icon,
                        Some(&D2D_RECT_F {
                            left: rect.x,
                            top: rect.y,
                            right: rect.x + rect.w,
                            bottom: rect.y + rect.h,
                        }),
                        1.0,
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        None,
                        None,
                    );
                }
            }

            self.ctx.EndDraw(None, None)?;
            self.ctx.SetTarget(None);
            self.surfaces[index].surface.EndDraw()?;
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    /// 画顶部菜单栏：整条半透明底板 + 左侧应用名 + 右侧时钟。
    /// 只在应用名或分钟变化时调用，文字布局不参与每一帧。
    pub fn draw_bar(
        &mut self,
        index: usize,
        alpha: f32,
        font_size: f32,
        padding: f32,
        app: &str,
        clock: &str,
    ) -> Result<()> {
        unsafe {
            let (width, height) = {
                let s = &self.surfaces[index];
                (s.width, s.height)
            };
            let mut offset = POINT::default();
            let dirty = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let tex: ID3D11Texture2D =
                self.surfaces[index].surface.BeginDraw(Some(&dirty), &mut offset)?;
            let dxgi_surface: IDXGISurface = tex.cast()?;
            let bitmap = self.ctx.CreateBitmapFromDxgiSurface(&dxgi_surface, None)?;
            self.ctx.SetTarget(&bitmap);
            self.ctx.BeginDraw();
            self.ctx.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let full = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: width as f32,
                bottom: height as f32,
            };
            let bg = self.ctx.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.055,
                    g: 0.062,
                    b: 0.075,
                    a: alpha.clamp(0.0, 1.0),
                },
                None,
            )?;
            self.ctx.FillRectangle(&full, &bg);

            // 底部 1px 高光，让栏和窗口内容分开。
            let hair = self.ctx.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.08,
                },
                None,
            )?;
            self.ctx.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: (height - 1) as f32,
                    right: width as f32,
                    bottom: height as f32,
                },
                &hair,
            );

            let text = self.ctx.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                    a: 0.92,
                },
                None,
            )?;
            let face = HSTRING::from("Segoe UI");
            let locale = HSTRING::from("");

            if !app.is_empty() {
                let fmt = self.dwrite.CreateTextFormat(
                    &face,
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font_size,
                    &locale,
                )?;
                fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
                let units: Vec<u16> = app.encode_utf16().collect();
                let layout = self.dwrite.CreateTextLayout(
                    &units,
                    &fmt,
                    (width as f32 * 0.6).max(80.0),
                    height as f32,
                )?;
                self.ctx.DrawTextLayout(
                    Vector2 {
                        X: padding,
                        Y: 0.0,
                    },
                    &layout,
                    &text,
                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                );
            }

            let cfmt = self.dwrite.CreateTextFormat(
                &face,
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size,
                &locale,
            )?;
            cfmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            cfmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            cfmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let units: Vec<u16> = clock.encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(
                &units,
                &cfmt,
                width as f32,
                height as f32,
            )?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            self.ctx.DrawTextLayout(
                Vector2 {
                    X: width as f32 - padding - metrics.width,
                    Y: 0.0,
                },
                &layout,
                &text,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );

            self.ctx.EndDraw(None, None)?;
            self.ctx.SetTarget(None);
            self.surfaces[index].surface.EndDraw()?;
            self.dcomp.Commit()?;
        }
        Ok(())
    }
}
