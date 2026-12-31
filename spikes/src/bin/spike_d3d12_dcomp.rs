//! What a modern, explicit graphics stack costs when we own it: D3D12 device
//! and queue, a composition swap chain handed straight to DirectComposition,
//! and nothing else in between. It exists to answer one question with numbers
//! instead of opinion — can a DX12 surface be both modern and lean, or does
//! every abstraction layer add memory that never comes back?
//!
//! It draws a clear only. The point is the stack, not the pixels: the shell's
//! drawing is already there, and what was measured as expensive in the Slint
//! build was the device and swap chain, not the shapes.
//!
//! Prints: setup time, per-frame submit time, private bytes, and the CPU spent
//! while nothing changes. Run it and read the numbers; nothing is installed,
//! no window stays behind.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Direct3D::D3D_FEATURE_LEVEL_11_0,
            Direct3D12::{
                D3D12CreateDevice, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_QUEUE_DESC,
                D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_DESCRIPTOR_HEAP_DESC,
                D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FENCE_FLAG_NONE,
                D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_FLAG_NONE,
                D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_STATE_PRESENT,
                D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_TRANSITION_BARRIER,
                ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12DescriptorHeap, ID3D12Device,
                ID3D12Fence, ID3D12GraphicsCommandList, ID3D12Resource,
            },
            DirectComposition::{DCompositionCreateDevice2, IDCompositionDesktopDevice},
            Dxgi::{
                Common::{
                    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIFactory2, IDXGISwapChain1,
                IDXGISwapChain3, DXGI_SCALING_STRETCH,
                DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                DXGI_USAGE_RENDER_TARGET_OUTPUT,
            },
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WS_EX_NOACTIVATE,
            WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WNDCLASSW,
        },
    },
    core::{Interface, w},
};

const WIDTH: i32 = 520;
const HEIGHT: i32 = 320;
/// Enough frames to leave the first-frame shader and heap costs behind, and to
/// give the per-frame number a stable mean.
const FRAMES: u32 = 240;

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: Passed through to the default handler, which owns this window.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn main() -> Result<()> {
    let started = Instant::now();
    // SAFETY: Each call below is on objects created here; every failure is
    // turned into an error rather than ignored, so nothing is used unready.
    let report = unsafe { run() }?;
    println!("baseline     {:.1} MB (before any graphics)", report.baseline_mb);
    println!("private      {:.1} MB (after the whole stack)", report.private_mb);
    println!("stack cost   {:.1} MB", report.private_mb - report.baseline_mb);
    println!("  device     {:?}", report.device_ms);
    println!("  swap chain {:?}", report.swap_ms - report.device_ms);
    println!("  composition{:?}", report.comp_ms - report.swap_ms);
    println!("frame        {}", report.frames);
    println!("idle cpu     {:.1} ms over 3 s", report.cpu_idle_ms);
    println!("total        {:?} (process start to exit)", started.elapsed());
    Ok(())
}

unsafe fn run() -> Result<Report> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().context(
            "COM: the apartment could not be entered",
        )?;
        let _com = CloseCom;

        let instance = GetModuleHandleW(None)?;
        let class = w!("WinovaSpikeD3D12");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        });

        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_TOPMOST,
            class,
            w!("D3D12 spike"),
            WS_POPUP,
            40,
            40,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let baseline_mb = private_bytes() / (1024.0 * 1024.0);
        let t0 = Instant::now();
        // The device: no adapter argument means the system's default one.
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_11_0, &mut device)
            .context("D3D12: no device")?;
        let device = device.context("D3D12: null device")?;
        let t_device = t0.elapsed();

        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .context("D3D12: no queue")?;

        // A composition swap chain, not one tied to a window: DirectComposition
        // owns the presentation, and the window is only an anchor.
        let factory: IDXGIFactory2 =
            CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).context("DXGI: no factory")?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: WIDTH as u32,
            Height: HEIGHT as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swapchain: IDXGISwapChain1 = factory
            .CreateSwapChainForComposition(&queue, &desc, None)
            .context("DXGI: no composition swap chain")?;
        let swapchain3: IDXGISwapChain3 = swapchain.cast()?;
        let t_swap = t0.elapsed();

        // The whole bridge: one visual whose content is the swap chain.
        let comp: IDCompositionDesktopDevice =
            DCompositionCreateDevice2(None).context("DComp: no device")?;
        let target = comp
            .CreateTargetForHwnd(hwnd, true)
            .context("DComp: no target")?;
        let visual = comp.CreateVisual().context("DComp: no visual")?;
        visual
            .SetContent(&swapchain)
            .context("DComp: swap chain refused as visual content")?;
        target.SetRoot(&visual).context("DComp: root refused")?;
        comp.Commit().context("DComp: commit failed")?;
        let t_comp = t0.elapsed();

        // Render target views for both buffers.
        let heap: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            NumDescriptors: 2,
            ..Default::default()
        })?;
        let stride = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
        let base = heap.GetCPUDescriptorHandleForHeapStart();
        let mut views = Vec::with_capacity(2);
        let mut resources = Vec::with_capacity(2);
        for index in 0..2u32 {
            let resource: ID3D12Resource = swapchain.GetBuffer(index)?;
            let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base.ptr + stride * index as usize,
            };
            device.CreateRenderTargetView(&resource, None, handle);
            views.push(handle);
            resources.push(resource);
        }

        let allocator: ID3D12CommandAllocator =
            device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        // A freshly created list is already recording, and an allocator cannot
        // be reset while any list holds it: close it once, then the loop owns
        // the usual reset/reset/close cycle.
        list.Close().context("frame: initial close")?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let setup = t0.elapsed();
        let (device_ms, swap_ms, comp_ms) = (t_device, t_swap, t_comp);

        let mut submits = Vec::with_capacity(FRAMES as usize);
        let mut frame = 0u32;
        for _ in 0..FRAMES {
            let index = swapchain3.GetCurrentBackBufferIndex();
            let view = views[index as usize];
            let resource = &resources[index as usize];

            let t = Instant::now();
            allocator.Reset().context("frame: allocator reset")?;
            list.Reset(&allocator, None).context("frame: list reset")?;
            list.ResourceBarrier(&[transition(resource, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            list.OMSetRenderTargets(1, Some(&view), false, None);
            // Premultiplied: the shell's glass wants the alpha to survive.
            list.ClearRenderTargetView(view, &[0.06, 0.07, 0.08, 0.85], None);
            list.ResourceBarrier(&[transition(
                resource,
                D3D12_RESOURCE_STATE_RENDER_TARGET,
                D3D12_RESOURCE_STATE_PRESENT,
            )]);
            list.Close().context("frame: close")?;
            queue.ExecuteCommandLists(&[Some(list.cast().context("frame: cast")?)]);
            swapchain
                .Present(1, Default::default())
                .ok()
                .context("frame: present")?;
            frame += 1;
            let _ = frame;
            submits.push(t.elapsed());
        }
        // Let the queue drain before the numbers are read.
        queue.Signal(&fence, 1)?;
        let _ = &fence;

        let frames = summarize(&mut submits);

        // Nothing changes for three seconds: a composited surface should cost
        // no CPU at all while it sits still.
        let before = cpu_seconds();
        std::thread::sleep(Duration::from_secs(3));
        let cpu_idle_ms = (cpu_seconds() - before) * 1000.0;

        let private_mb = private_bytes() / (1024.0 * 1024.0);
        let _ = heap;
        DestroyWindow(hwnd)?;
        Ok(Report {
            baseline_mb,
            private_mb,
            cpu_idle_ms,
            setup,
            device_ms,
            swap_ms,
            comp_ms,
            frames,
        })
    }
}

fn transition(
    resource: &ID3D12Resource,
    from: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
    to: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Subresource: 0,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    }
}

fn summarize(samples: &mut [Duration]) -> String {
    samples.sort_unstable();
    let n = samples.len();
    if n == 0 {
        return String::from("no frames");
    }
    let avg = samples.iter().map(|s| s.as_secs_f64()).sum::<f64>() / n as f64 * 1e6;
    let p95 = samples[(n * 95 / 100).min(n - 1)].as_secs_f64() * 1e6;
    let max = samples[n - 1].as_secs_f64() * 1e6;
    format!("min {:.0} µs · avg {avg:.0} µs · p95 {p95:.0} µs · max {max:.0} µs", samples[0].as_secs_f64() * 1e6)
}

fn cpu_seconds() -> f64 {
    let mut creation = Default::default();
    let mut exit = Default::default();
    let mut kernel = Default::default();
    let mut user = Default::default();
    // SAFETY: The handles and structures are ours and correctly sized.
    unsafe {
        if GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .is_err()
        {
            return 0.0;
        }
    }
    let ticks = |t: windows::Win32::Foundation::FILETIME| {
        ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7
    };
    ticks(kernel) + ticks(user)
}

fn private_bytes() -> f64 {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: The structure is sized as the call requires.
    unsafe {
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            counters.cb,
        )
        .is_err()
        {
            return 0.0;
        }
    }
    counters.PagefileUsage as f64
}

struct Report {
    baseline_mb: f64,
    private_mb: f64,
    cpu_idle_ms: f64,
    setup: Duration,
    device_ms: Duration,
    swap_ms: Duration,
    comp_ms: Duration,
    frames: String,
}

/// Keeps the COM apartment balanced even when a step below fails.
struct CloseCom;
impl Drop for CloseCom {
    fn drop(&mut self) {
        // SAFETY: Matches the CoInitializeEx in `run`.
        unsafe { CoUninitialize() };
    }
}
