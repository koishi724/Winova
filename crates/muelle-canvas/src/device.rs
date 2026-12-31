//! The one Direct3D and Direct2D device every Winova surface is drawn with.
//!
//! DirectComposition's contract for a visual is a single `ICompositionSurface`.
//! It does not care whether Direct2D, a compute pass, or a swap chain produced
//! it. Keeping device creation in one place is what makes that substitution a
//! local change later instead of a rewrite: a future glass or ray traced layer
//! asks this device for a surface and fills it its own way.

use anyhow::{Context, Result};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Measured, Rect, TextStyle};
use windows::{
    Foundation::Size,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    UI::Composition::{
        CompositionDrawingSurface, CompositionGraphicsDevice, CompositionSurfaceBrush, Compositor,
    },
    Win32::{
        Foundation::{HMODULE, POINT},
        Graphics::{
            Direct2D::{
                CLSID_D2D1Crop, CLSID_D2D1GaussianBlur,
                Common::{
                    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_COPY,
                    D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
                },
                D2D1CreateDevice, D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET,
                D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_ROUND, D2D1_CROP_PROP_RECT, D2D1_DASH_STYLE_SOLID, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED, D2D1_GAUSSIANBLUR_PROP_BORDER_MODE,
                D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION, D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION,
                D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINE_JOIN_ROUND, D2D1_PROPERTY_TYPE_ENUM,
                D2D1_PROPERTY_TYPE_FLOAT, D2D1_PROPERTY_TYPE_VECTOR4,
                D2D1_STROKE_STYLE_PROPERTIES, ID2D1Device, ID2D1DeviceContext, ID2D1Factory,
                ID2D1StrokeStyle,
            },
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device, ID3D11Multithread, ID3D11Texture2D,
            },
            DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory},
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice, IDXGISurface},
        },
        System::WinRT::Composition::{ICompositorInterop, ICompositionDrawingSurfaceInterop},
    },
    core::Interface,
};
use windows_numerics::Matrix3x2;

use crate::d2d::{D2d, Text};
use crate::paint::Color;
use crate::svg::Shapes;

/// Set the first time Direct2D or DXGI reports that the device behind it is gone.
static DEVICE_LOST: AtomicBool = AtomicBool::new(false);

const D2DERR_RECREATE_TARGET: i32 = 0x8899_000C_u32 as i32;
const DXGI_ERROR_DEVICE_REMOVED: i32 = 0x887A_0005_u32 as i32;
const DXGI_ERROR_DEVICE_RESET: i32 = 0x887A_0006_u32 as i32;
const DXGI_ERROR_DEVICE_HUNG: i32 = 0x887A_0007_u32 as i32;
const DXGI_ERROR_DRIVER_INTERNAL_ERROR: i32 = 0x887A_0020_u32 as i32;

fn note_if_device_lost(error: &windows::core::Error) {
    if is_device_lost_code(error.code().0) {
        DEVICE_LOST.store(true, Ordering::Release);
    }
}

fn is_device_lost_code(code: i32) -> bool {
    matches!(
        code,
        D2DERR_RECREATE_TARGET
            | DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// Whether the graphics device has been taken away since this process started.
pub fn device_lost() -> bool {
    DEVICE_LOST.load(Ordering::Acquire)
}

/// Which adapter class ended up backing the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// A real GPU. Drawing is rasterised by the driver and composited by DWM.
    Hardware,
    /// WARP, the software rasteriser.
    Warp,
}

impl Backend {
    pub fn is_hardware(self) -> bool {
        matches!(self, Self::Hardware)
    }
}

#[derive(Clone)]
pub struct Device {
    /// Public because surfaces are attached to visuals, and visuals belong to
    /// the window layer, not to the drawing layer.
    pub compositor: Compositor,
    graphics: CompositionGraphicsDevice,
    // Kept so GPU capture (WGC) and D2D share one physical D3D11 device.
    d3d: ID3D11Device,
    // Surfaces depend on this device, so it must outlive them.
    d2d: ID2D1Device,
    write: IDWriteFactory,
    factory: ID2D1Factory,
    shapes: Shapes,
    stroke: ID2D1StrokeStyle,
    backend: Backend,
    text: Text,
}

impl Device {
    pub fn new() -> Result<Self> {
        let compositor = Compositor::new()?;
        let (d3d, backend) = create_d3d()?;
        // SAFETY: the DXGI device is the same object Direct2D consumes, and it
        // is kept alive by `d2d` for as long as the surfaces need it.
        let d2d = unsafe {
            let dxgi: IDXGIDevice = d3d.cast()?;
            D2D1CreateDevice(&dxgi, None)?
        };
        // SAFETY: the compositor reads the Direct2D device only, and the
        // resulting graphics device outlives every surface made from it.
        let graphics = unsafe {
            compositor
                .cast::<ICompositorInterop>()?
                .CreateGraphicsDevice(&d2d)?
        };
        // SAFETY: DirectWrite's shared factory is process-wide and thread-safe.
        let write = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        // SAFETY: the Direct2D device is a resource, so it can name the factory
        // that made it; the factory outlives every geometry and stroke style.
        let (factory, stroke) = unsafe {
            let factory: ID2D1Factory = d2d.GetFactory()?;
            let properties = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 1.0,
                dashStyle: D2D1_DASH_STYLE_SOLID,
                dashOffset: 0.0,
            };
            let stroke = factory.CreateStrokeStyle(&properties, None)?;
            (factory, stroke)
        };
        Ok(Self {
            compositor,
            graphics,
            d3d,
            d2d,
            write,
            factory,
            shapes: Shapes::new(),
            stroke,
            backend,
            text: Text::new(),
        })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub fn hardware(&self) -> bool {
        self.backend.is_hardware()
    }

    pub fn d3d(&self) -> &ID3D11Device {
        &self.d3d
    }

    pub fn graphics(&self) -> &CompositionGraphicsDevice {
        &self.graphics
    }

    pub fn direct2d(&self) -> &ID2D1Device {
        &self.d2d
    }

    pub fn write(&self) -> &IDWriteFactory {
        &self.write
    }

    pub fn text_layouts(&self) -> usize {
        self.text.layouts()
    }

    pub fn text_formats(&self) -> usize {
        self.text.formats()
    }

    pub fn measure(&self, text: &str, bounds: Rect, style: &TextStyle) -> Result<Measured> {
        self.text.measure(&self.write, text, bounds, style)
    }

    pub fn surface(&self, width: u32, height: u32) -> Result<CompositionDrawingSurface> {
        let surface = self
            .graphics
            .CreateDrawingSurface(
                Size {
                    Width: width as f32,
                    Height: height as f32,
                },
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                DirectXAlphaMode::Premultiplied,
            )
            .inspect_err(note_if_device_lost)?;
        Ok(surface)
    }

    pub fn paint_surface(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&D2d) -> Result<()>,
    ) -> Result<CompositionDrawingSurface> {
        let surface = self.surface(width, height)?;
        let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
        draw(&interop, self, 1.0, paint)?;
        Ok(surface)
    }

    pub fn canvas(&self, width: u32, height: u32) -> Result<Canvas> {
        Canvas::new(self, width, height)
    }

    pub fn brush(&self, surface: &CompositionDrawingSurface) -> Result<CompositionSurfaceBrush> {
        let brush = self
            .compositor
            .CreateSurfaceBrushWithSurface(surface)
            .inspect_err(note_if_device_lost)?;
        Ok(brush)
    }

    pub fn paint(
        &self,
        width: u32,
        height: u32,
        paint: impl FnOnce(&D2d) -> Result<()>,
    ) -> Result<CompositionSurfaceBrush> {
        let surface = self.paint_surface(width, height, paint)?;
        self.brush(&surface)
    }

    /// Draws a frame and returns its pixels: premultiplied BGRA, rows top down.
    pub fn paint_pixels(
        &self,
        width: u32,
        height: u32,
        scale: f32,
        origin: (f32, f32),
        paint: impl FnOnce(&D2d) -> Result<()>,
    ) -> Result<Vec<u8>> {
        use windows::Win32::Graphics::Direct2D::{
            D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_MAP_OPTIONS_READ,
        };
        let (width, height) = (width.max(1), height.max(1));
        let size = D2D_SIZE_U { width, height };
        let pixel_format = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };
        let target_properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        let read_properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: pixel_format,
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        // SAFETY: every object below is created by, and used with, the same
        // device context; the draw is closed before anything is read.
        let context = unsafe {
            self.d2d
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .inspect_err(note_if_device_lost)?
        };
        let target = unsafe {
            context
                .CreateBitmap(size, None, 0, &target_properties)
                .inspect_err(note_if_device_lost)?
        };
        let canvas = {
            unsafe {
                context.SetTarget(&target);
                context.SetDpi(96.0, 96.0);
                context.SetTransform(&Matrix3x2 {
                    M11: scale,
                    M12: 0.0,
                    M21: 0.0,
                    M22: scale,
                    M31: origin.0,
                    M32: origin.1,
                });
                context.BeginDraw();
            }
            D2d::new(
                context.clone(),
                self.write.clone(),
                self.text.clone(),
                self.factory.clone(),
                self.shapes.clone(),
                self.stroke.clone(),
            )
        };
        canvas.clear(Color::TRANSPARENT);
        let painted = paint(&canvas);
        unsafe { context.EndDraw(None, None).inspect_err(note_if_device_lost)? };
        painted?;
        unsafe { context.SetTarget(None) };
        let readback = unsafe {
            context
                .CreateBitmap(size, None, 0, &read_properties)
                .inspect_err(note_if_device_lost)?
        };
        unsafe {
            readback
                .CopyFromBitmap(None, &target, None)
                .inspect_err(note_if_device_lost)?
        };
        let mapped = unsafe {
            readback
                .Map(D2D1_MAP_OPTIONS_READ)
                .inspect_err(note_if_device_lost)?
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let stride = width as usize * 4;
        for y in 0..height as usize {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    mapped.bits.add(y * mapped.pitch as usize),
                    pixels.as_mut_ptr().add(y * stride),
                    stride,
                );
            }
        }
        unsafe { readback.Unmap()? };
        Ok(pixels)
    }
}

fn draw(
    interop: &ICompositionDrawingSurfaceInterop,
    device: &Device,
    scale: f32,
    paint: impl FnOnce(&D2d) -> Result<()>,
) -> Result<()> {
    unsafe {
        let mut offset = POINT::default();
        let context: ID2D1DeviceContext = match interop.BeginDraw(None, &mut offset) {
            Ok(context) => context,
            Err(error) => {
                note_if_device_lost(&error);
                return Err(error.into());
            }
        };
        context.SetDpi(96.0, 96.0);
        context.SetTransform(
            &(Matrix3x2::scale(scale, scale)
                * Matrix3x2::translation(offset.x as f32, offset.y as f32)),
        );
        let canvas = D2d::new(
            context,
            device.write.clone(),
            device.text.clone(),
            device.factory.clone(),
            device.shapes.clone(),
            device.stroke.clone(),
        );
        canvas.clear(Color::TRANSPARENT);
        let painted = paint(&canvas);
        if let Err(error) = interop.EndDraw() {
            note_if_device_lost(&error);
            return Err(error.into());
        }
        painted
    }
}

/// A surface that is drawn into many times.
pub struct Canvas {
    surface: CompositionDrawingSurface,
    interop: ICompositionDrawingSurfaceInterop,
    width: u32,
    height: u32,
    scale: f32,
}

impl Canvas {
    pub fn new(device: &Device, width: u32, height: u32) -> Result<Self> {
        let surface = device.surface(width, height)?;
        let interop = surface.cast()?;
        Ok(Self {
            surface,
            interop,
            width,
            height,
            scale: 1.0,
        })
    }

    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.max(0.25);
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn surface(&self) -> &CompositionDrawingSurface {
        &self.surface
    }

    pub fn resize(&mut self, device: &Device, width: u32, height: u32) -> Result<bool> {
        if (width, height) == (self.width, self.height) {
            return Ok(false);
        }
        let surface = device.surface(width, height)?;
        let interop = surface.cast()?;
        self.surface = surface;
        self.interop = interop;
        self.width = width;
        self.height = height;
        Ok(true)
    }

    pub fn draw(&self, device: &Device, paint: impl FnOnce(&D2d) -> Result<()>) -> Result<()> {
        draw(&self.interop, device, self.scale, paint)
    }

    pub fn brush(&self, device: &Device) -> Result<CompositionSurfaceBrush> {
        device.brush(&self.surface)
    }

    /// Crops `(src_x, src_y, src_w, src_h)` from a GPU `ID3D11Texture2D`,
    /// applies a GPU Direct2D Gaussian blur (`sigma` in physical pixels,
    /// `HARD` border clamp), and draws directly into this DComp surface.
    /// Zero CPU copies, zero GDI handles, zero software blur.
    pub fn draw_blurred_texture(
        &self,
        source: &ID3D11Texture2D,
        src_x: f32,
        src_y: f32,
        src_w: f32,
        src_h: f32,
        sigma: f32,
    ) -> Result<()> {
        let mut offset = POINT::default();
        // SAFETY: `BeginDraw`/`EndDraw` bracket all D2D calls; COM interfaces
        // live only inside this scope.
        let dc: ID2D1DeviceContext = unsafe {
            self.interop
                .BeginDraw(None, &mut offset)
                .inspect_err(note_if_device_lost)?
        };
        let painted = (|| -> Result<()> {
            unsafe {
                dc.SetDpi(96.0, 96.0);
                let sx = if src_w > 0.0 {
                    self.width as f32 / src_w
                } else {
                    1.0
                };
                let sy = if src_h > 0.0 {
                    self.height as f32 / src_h
                } else {
                    1.0
                };
                dc.SetTransform(
                    &(Matrix3x2::scale(sx, sy)
                        * Matrix3x2::translation(offset.x as f32, offset.y as f32)),
                );
                let dxgi_surface: IDXGISurface = source.cast()?;
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    ..Default::default()
                };
                let bitmap = dc.CreateBitmapFromDxgiSurface(&dxgi_surface, Some(&props))?;

                let crop = dc.CreateEffect(&CLSID_D2D1Crop)?;
                crop.SetInput(0, &bitmap, true);
                let rect = [src_x, src_y, src_x + src_w, src_y + src_h];
                let rect_bytes =
                    std::slice::from_raw_parts(rect.as_ptr().cast::<u8>(), size_of_val(&rect));
                crop.SetValue(
                    D2D1_CROP_PROP_RECT.0 as u32,
                    D2D1_PROPERTY_TYPE_VECTOR4,
                    rect_bytes,
                )?;

                let image_rect = D2D_RECT_F {
                    left: src_x,
                    top: src_y,
                    right: src_x + src_w,
                    bottom: src_y + src_h,
                };
                let origin = windows_numerics::Vector2 { X: 0.0, Y: 0.0 };
                let cropped = crop.GetOutput()?;
                if sigma > 0.01 {
                    let blur = dc.CreateEffect(&CLSID_D2D1GaussianBlur)?;
                    blur.SetInput(0, &cropped, true);
                    blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_STANDARD_DEVIATION.0 as u32,
                        D2D1_PROPERTY_TYPE_FLOAT,
                        &sigma.to_le_bytes(),
                    )?;
                    // D2D1_BORDER_MODE_HARD = 1
                    blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_BORDER_MODE.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &1u32.to_le_bytes(),
                    )?;
                    blur.SetValue(
                        D2D1_GAUSSIANBLUR_PROP_OPTIMIZATION.0 as u32,
                        D2D1_PROPERTY_TYPE_ENUM,
                        &(D2D1_GAUSSIANBLUR_OPTIMIZATION_SPEED.0 as u32).to_le_bytes(),
                    )?;
                    let output = blur.GetOutput()?;
                    dc.DrawImage(
                        &output,
                        Some(&origin),
                        Some(&image_rect),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_COPY,
                    );
                } else {
                    dc.DrawImage(
                        &cropped,
                        Some(&origin),
                        Some(&image_rect),
                        D2D1_INTERPOLATION_MODE_LINEAR,
                        D2D1_COMPOSITE_MODE_SOURCE_COPY,
                    );
                }
            }
            Ok(())
        })();
        let ended = unsafe { self.interop.EndDraw().inspect_err(note_if_device_lost) };
        painted?;
        ended?;
        Ok(())
    }
}

fn create_d3d() -> Result<(ID3D11Device, Backend)> {
    // Omit `SINGLETHREADED` and enable `ID3D11Multithread` protection so WGC
    // free-threaded capture callbacks and D2D share one physical GPU device.
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    let attempt = |kind| unsafe {
        let mut device = None;
        D3D11CreateDevice(
            None,
            kind,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map(|()| device)
    };

    let enable_mt = |dev: &ID3D11Device| {
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
    };

    if let Ok(Some(device)) = attempt(D3D_DRIVER_TYPE_HARDWARE) {
        enable_mt(&device);
        return Ok((device, Backend::Hardware));
    }
    let device = attempt(D3D_DRIVER_TYPE_WARP)
        .ok()
        .flatten()
        .context("no Direct3D device: hardware and WARP both failed")?;
    enable_mt(&device);
    Ok((device, Backend::Warp))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_loss_codes_cover_removal_reset_and_hang() {
        assert!(is_device_lost_code(D2DERR_RECREATE_TARGET));
        assert!(is_device_lost_code(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_device_lost_code(DXGI_ERROR_DEVICE_RESET));
        assert!(is_device_lost_code(DXGI_ERROR_DEVICE_HUNG));
        assert!(is_device_lost_code(DXGI_ERROR_DRIVER_INTERNAL_ERROR));
        assert!(!is_device_lost_code(0));
        assert!(!is_device_lost_code(0x8007_0057_u32 as i32));
    }
}
