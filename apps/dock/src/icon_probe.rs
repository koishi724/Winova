//! Spike: one small DirectComposition window per desktop icon.
//!
//! The full-screen `WS_EX_LAYERED` layer loses its composited surface whenever
//! the foreground changes, which is what made the icons blink on every click.
//! The proposed replacement is a window *per icon*: no full-screen window, no
//! `WS_EX_LAYERED`, and the empty desktop is left with no window at all so the
//! wallpaper engine keeps receiving the mouse.
//!
//! This probe exists only to answer one question before the rewrite: do small
//! `NOREDIRECTIONBITMAP` + DirectComposition windows keep their content across
//! a foreground change? Run it, click the desktop, and look at the squares.

use anyhow::Result;
use windows::{
    UI::Color,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{
                Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
                DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
            },
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW,
            TranslateMessage, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        },
    },
    core::{Interface, w},
};
use windows_numerics::Vector2;

use crate::gfx::Gfx;

const SIDE: i32 = 150;
const GAP: i32 = 160;

pub fn run(count: usize) -> Result<()> {
    // The WinRT compositor needs a dispatcher queue on this thread.
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    let gfx = Gfx::new()?;
    let instance = unsafe { GetModuleHandleW(None)? };
    // SAFETY: Class registration is idempotent; a duplicate name merely fails.
    unsafe {
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(instance.0),
            lpszClassName: w!("WinovaIconProbe"),
            ..Default::default()
        });
    }

    let mut kept = Vec::new();
    for index in 0..count {
        // SAFETY: Class registered above; static strings; no parent.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("WinovaIconProbe"),
                w!("probe"),
                WS_POPUP | WS_VISIBLE,
                60 + index as i32 * GAP,
                140,
                SIDE,
                SIDE,
                None,
                None,
                None,
                None,
            )
        }?;
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, false)?
        };
        let root = gfx.compositor.CreateContainerVisual()?;
        root.SetSize(Vector2::new(SIDE as f32, SIDE as f32))?;
        target.SetRoot(&root)?;
        let square = gfx.compositor.CreateSpriteVisual()?;
        square.SetSize(Vector2::new(SIDE as f32, SIDE as f32))?;
        square.SetBrush(&gfx.compositor.CreateColorBrushWithColor(Color {
            A: 255,
            R: 40 + index as u8 * 60,
            G: 190,
            B: 120,
        })?)?;
        root.Children()?.InsertAtTop(&square)?;
        kept.push((hwnd, target, root));
    }
    println!("probe: {count} window(s) up; click the desktop and check the squares");

    let mut message = MSG::default();
    // SAFETY: Standard message loop for this thread's windows.
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

unsafe extern "system" fn wndproc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Default handling for a probe window with no custom messages.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
