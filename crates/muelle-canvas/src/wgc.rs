//! Hardware-accelerated, borderless monitor capture via `Windows.Graphics.Capture`.
//!
//! Delivers GPU `ID3D11Texture2D` frames directly on DWM's hardware frame-arrived
//! signal: 0% CPU when the desktop is static, zero GDI `BitBlt`, zero CPU copy,
//! and respects `WDA_EXCLUDEFROMCAPTURE` (so the Dock never captures itself).

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Instant;

use anyhow::{Result, bail};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Texture2D},
            Dxgi::IDXGIDevice,
            Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint},
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::WindowsAndMessaging::PostMessageW,
    },
    core::Interface,
};

/// One GPU frame checked out from WGC; releases back to the frame pool on drop.
pub struct CapturedFrame {
    frame: Direct3D11CaptureFrame,
}

impl CapturedFrame {
    pub fn size(&self) -> (u32, u32) {
        self.frame
            .ContentSize()
            .map(|sz| (sz.Width.max(0) as u32, sz.Height.max(0) as u32))
            .unwrap_or((0, 0))
    }

    pub fn texture(&self) -> Result<ID3D11Texture2D> {
        let surface = self.frame.Surface()?;
        let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
        // SAFETY: The surface originates from `Direct3D11CaptureFramePool`.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        Ok(texture)
    }
}

impl Drop for CapturedFrame {
    fn drop(&mut self) {
        let _ = self.frame.Close();
    }
}

struct Shared {
    latest: Mutex<Option<Direct3D11CaptureFrame>>,
    paused: AtomicBool,
    pending_wake: AtomicBool,
    last_wake_ms: AtomicU64,
    epoch: Instant,
}

/// Live borderless WGC monitor capture feeding GPU textures to the shell.
pub struct MonitorCapture {
    _item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    token: i64,
    shared: Arc<Shared>,
    width: i32,
    height: i32,
}

impl MonitorCapture {
    /// Starts borderless capture of the primary monitor on `d3d`.
    ///
    /// Fails cleanly (leaving no session running) if Windows refuses to turn
    /// off the yellow capture border (`IsBorderRequired = false`).
    pub fn start(
        d3d: &ID3D11Device,
        notify_hwnd: isize,
        notify_msg: u32,
        min_interval_ms: u64,
    ) -> Result<Self> {
        let dxgi: IDXGIDevice = d3d.cast()?;
        // SAFETY: `dxgi` is the live DXGI interface of our D3D11 device.
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? };
        let winrt_device: IDirect3DDevice = inspectable.cast()?;

        // SAFETY: Primary monitor query.
        let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
        let interop: IGraphicsCaptureItemInterop =
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: `monitor` is a valid primary `HMONITOR`.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let size = item.Size()?;
        if size.Width <= 0 || size.Height <= 0 {
            bail!("WGC monitor reported empty size");
        }

        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;

        // Never allow a visible yellow capture border on the user's desktop.
        if session.SetIsBorderRequired(false).is_err()
            || session.IsBorderRequired().unwrap_or(true)
        {
            let _ = session.Close();
            let _ = pool.Close();
            bail!("WGC borderless capture is not permitted on this system");
        }
        let _ = session.SetIsCursorCaptureEnabled(false);

        let shared = Arc::new(Shared {
            latest: Mutex::new(None),
            paused: AtomicBool::new(false),
            pending_wake: AtomicBool::new(false),
            last_wake_ms: AtomicU64::new(0),
            epoch: Instant::now(),
        });
        let cb_shared = Arc::clone(&shared);
        let token = pool.FrameArrived(&TypedEventHandler::new(
            move |sender: windows::core::Ref<Direct3D11CaptureFramePool>, _| {
                let Some(pool) = sender.as_ref() else {
                    return Ok(());
                };
                let Ok(frame) = pool.TryGetNextFrame() else {
                    return Ok(());
                };
                if cb_shared.paused.load(Ordering::Acquire) {
                    let _ = frame.Close();
                    return Ok(());
                }
                let now_ms = cb_shared.epoch.elapsed().as_millis() as u64;
                let prev_ms = cb_shared.last_wake_ms.load(Ordering::Relaxed);
                let should_wake =
                    prev_ms == 0 || now_ms.saturating_sub(prev_ms) >= min_interval_ms;

                if let Ok(mut slot) = cb_shared.latest.lock() {
                    if let Some(stale) = slot.replace(frame) {
                        let _ = stale.Close();
                    }
                } else {
                    let _ = frame.Close();
                    return Ok(());
                }

                if should_wake && !cb_shared.pending_wake.swap(true, Ordering::AcqRel) {
                    cb_shared.last_wake_ms.store(now_ms, Ordering::Relaxed);
                    // SAFETY: Posts a value-only notification to our live UI window.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(notify_hwnd as *mut _)),
                            notify_msg,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                Ok(())
            },
        ))?;

        if let Err(err) = session.StartCapture() {
            let _ = pool.RemoveFrameArrived(token);
            let _ = session.Close();
            let _ = pool.Close();
            return Err(err.into());
        }

        Ok(Self {
            _item: item,
            pool,
            session,
            token,
            shared,
            width: size.Width,
            height: size.Height,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let was = self.shared.paused.swap(paused, Ordering::AcqRel);
        if paused && !was {
            if let Ok(mut slot) = self.shared.latest.lock()
                && let Some(stale) = slot.take()
            {
                let _ = stale.Close();
            }
            self.shared.pending_wake.store(false, Ordering::Release);
        }
    }

    /// Takes the newest GPU frame (if any) and clears the wake coalescing flag.
    pub fn take_frame(&self) -> Option<CapturedFrame> {
        self.shared.pending_wake.store(false, Ordering::Release);
        let frame = self.shared.latest.lock().ok()?.take()?;
        Some(CapturedFrame { frame })
    }

    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }
}

impl Drop for MonitorCapture {
    fn drop(&mut self) {
        self.shared.paused.store(true, Ordering::Release);
        let _ = self.pool.RemoveFrameArrived(self.token);
        if let Ok(mut slot) = self.shared.latest.lock()
            && let Some(stale) = slot.take()
        {
            let _ = stale.Close();
        }
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[cfg(test)]
mod probe {
    use super::*;
    use std::time::Duration;
    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice},
        },
        System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
    };

    #[test]
    #[ignore = "interactive Win11 WGC borderless capability probe"]
    fn wgc_borderless_probe() {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let mut d3d: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
            .expect("D3D11CreateDevice");
            let d3d = d3d.unwrap();
            let cap = MonitorCapture::start(&d3d, 0, 0, 16).expect("MonitorCapture::start");
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_millis(500) {
                if let Some(frame) = cap.take_frame() {
                    let _tex = frame.texture().expect("texture");
                    println!(
                        "WGC_CAPTURE_OK size={:?} ms={:.2}",
                        cap.size(),
                        t0.elapsed().as_secs_f64() * 1000.0
                    );
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("no WGC frame received");
        }
    }
}
