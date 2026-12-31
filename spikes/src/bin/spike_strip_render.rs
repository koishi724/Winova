//! Part two of the strip probe: does a matrix expression actually bend pixels?
//!
//! Part one (`spike_strip`) showed that WinRT refuses a scalar or vector4
//! animation on `TransformMatrix` with "does not match animating property type",
//! but *accepts* an expression whose result is a matrix. It also showed that the
//! property getter is a local copy — a `Size` animation reads back unchanged — so
//! acceptance is not proof the compositor evaluates it.
//!
//! This one renders. A solid red square on a compositor-backed window is drawn
//! three ways and photographed each time:
//!
//!   a-identity    no transform at all — the control
//!   b-static      the same square with a perspective matrix set directly
//!   c-expression  the same matrix, but handed over as an expression animation
//!
//! If c matches b, matrix expressions work and the strips can be trapezoids
//! without leaving the compositor. If c looks like a, the expression is accepted
//! and then ignored, and the only paths left are per-frame writes from the UI
//! thread or a move to DirectComposition.
//!
//! Run: `cargo run -p spikes --bin spike_strip_render`, then look at the three
//! BMPs it writes to `G:/Coding/tmp`. Delete the window when done.

use std::{io, thread::sleep, time::Duration};

use muelle_shell::screen;
use windows::{
    Foundation::TimeSpan,
    UI::{
        Color,
        Composition::{
            CompositionAnimation, Compositor, ContainerVisual, Desktop::DesktopWindowTarget,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            WinRT::{
                Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
                DQTAT_COM_STA, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
            },
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE,
                PeekMessageW, RegisterClassW, SW_SHOW, ShowWindow, WNDCLASSW, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{Error, Interface, Result, h, w},
};
use windows_numerics::{Matrix4x4, Vector2, Vector3};

const ORIGIN_X: i32 = 80;
const ORIGIN_Y: i32 = 80;
const WIDTH: i32 = 600;
const HEIGHT: i32 = 400;
const SIDE: f32 = 180.0;
const OUT: &str = "G:/Coding/tmp";

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: default handling for a probe window we own.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn describe(error: &Error) -> String {
    format!("0x{:08X} {}", error.code().0 as u32, error.message())
}

fn diag(m11: f32, m22: f32, m33: f32, m44: f32) -> Matrix4x4 {
    Matrix4x4 { M11: m11, M22: m22, M33: m33, M44: m44, ..Default::default() }
}

/// Runs the message pump for `ms`: the dispatcher queue steps the animations.
fn pump(ms: u64) {
    let mut msg = MSG::default();
    let rounds = ms / 5;
    for _ in 0..rounds {
        // SAFETY: standard pump on the thread that owns the window.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        sleep(Duration::from_millis(5));
    }
}

/// 24-bit BMP, bottom-up. `IconImage` is BGRA; BMP wants BGR.
fn write_bmp(path: &str, image: &muelle_shell::icons::IconImage) -> io::Result<()> {
    let (width, height) = (image.width, image.height);
    let stride = (width * 3).div_ceil(4) * 4;
    let pixels = stride
        .checked_mul(height)
        .ok_or_else(|| io::Error::other("image too large"))?;
    let mut out = Vec::with_capacity(54 + pixels as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + pixels).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&pixels.to_le_bytes());
    out.extend_from_slice(&[0; 16]);
    for y in (0..height).rev() {
        let mut line = Vec::with_capacity(stride as usize);
        for x in 0..width {
            let i = ((y * width + x) * 4) as usize;
            line.extend_from_slice(&image.bgra[i..i + 3]);
        }
        line.resize(stride as usize, 0);
        out.extend_from_slice(&line);
    }
    std::fs::write(path, out)
}

fn shot(name: &str) {
    let rect = RECT {
        left: ORIGIN_X,
        top: ORIGIN_Y,
        right: ORIGIN_X + WIDTH,
        bottom: ORIGIN_Y + HEIGHT,
    };
    // The pool starts empty: without this the first capture hands back nothing.
    screen::prewarm(rect);
    match screen::capture(rect) {
        Some(image) => match write_bmp(&format!("{OUT}/strip-{name}.bmp"), &image) {
            Ok(()) => println!("  wrote strip-{name}.bmp ({}x{})", image.width, image.height),
            Err(e) => println!("  strip-{name}: write failed: {e}"),
        },
        None => println!("  strip-{name}: capture returned nothing"),
    }
}

fn main() {
    // SAFETY: one initialisation each, on the thread that owns everything below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if com.is_err() {
        return println!("CoInitializeEx: 0x{:08X}", com.0 as u32);
    }
    let queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
    };
    let _queue = match queue {
        Ok(q) => q,
        Err(e) => return println!("no dispatcher queue: {}", describe(&e)),
    };
    // SAFETY: before any window exists, which is when DPI awareness must be set.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let window = match unsafe {
        let instance = windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
            .map(|m| m.into());
        let instance = match instance {
            Ok(i) => i,
            Err(e) => return println!("no module handle: {}", describe(&e)),
        };
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: w!("WinovaStripProbe"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return println!("class registration failed");
        }
        CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("WinovaStripProbe"),
            w!("strip probe"),
            WS_POPUP,
            ORIGIN_X,
            ORIGIN_Y,
            WIDTH,
            HEIGHT,
            None,
            None,
            Some(instance),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => return println!("no window: {}", describe(&e)),
    };
    // SAFETY: our own window, shown once.
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
    }
    pump(200);

    let built = (|| -> Result<(Compositor, DesktopWindowTarget, ContainerVisual)> {
        let compositor = Compositor::new()?;
        // SAFETY: `window` is the live window created above, and the target is
        // handed the visual tree two lines down.
        let target = unsafe {
            compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(window, true)?
        };
        let root = compositor.CreateContainerVisual()?;
        root.SetSize(Vector2 { X: WIDTH as f32, Y: HEIGHT as f32 })?;
        target.SetRoot(&root)?;
        Ok((compositor, target, root))
    })();
    let (compositor, _target, root) = match built {
        Ok(t) => t,
        Err(e) => {
            println!("no composition tree: {}", describe(&e));
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(window);
            }
            return;
        }
    };

    let square = match (|| -> Result<windows::UI::Composition::SpriteVisual> {
        // A white plate under everything: the window is transparent to the
        // desktop otherwise, and every measurement below would pick up the
        // wallpaper and whatever else happens to be on screen.
        let plate = compositor.CreateSpriteVisual()?;
        plate.SetSize(Vector2 { X: WIDTH as f32, Y: HEIGHT as f32 })?;
        let plate_brush = compositor.CreateColorBrush()?;
        plate_brush.SetColor(Color { A: 255, R: 255, G: 255, B: 255 })?;
        plate.SetBrush(&plate_brush)?;
        root.Children()?.InsertAtTop(&plate)?;

        let sprite = compositor.CreateSpriteVisual()?;
        sprite.SetSize(Vector2 { X: SIDE, Y: SIDE })?;
        sprite.SetOffset(Vector3 { X: 180.0, Y: 80.0, Z: 0.0 })?;
        let brush = compositor.CreateColorBrush()?;
        // Green: nothing else on this desktop is, so the scan is unambiguous.
        brush.SetColor(Color { A: 255, R: 0, G: 190, B: 60 })?;
        sprite.SetBrush(&brush)?;
        root.Children()?.InsertAtTop(&sprite)?;
        Ok(sprite)
    })() {
        Ok(s) => s,
        Err(e) => {
            println!("no square: {}", describe(&e));
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(window);
            }
            return;
        }
    };

    // The bottom edge should pull in to about two thirds of the top: `w` grows
    // with the local y, so x divides by more than one as the square descends.
    let mut perspective = diag(1.0, 1.0, 1.0, 1.0);
    perspective.M24 = 0.5 / SIDE;

    pump(400);
    shot("a-identity");

    if let Err(e) = square.SetTransformMatrix(perspective) {
        println!("static matrix refused: {}", describe(&e));
    }
    pump(400);
    shot("b-static");

    if let Err(e) = square.SetTransformMatrix(diag(1.0, 1.0, 1.0, 1.0)) {
        println!("reset refused: {}", describe(&e));
    }
    pump(200);
    match (|| -> Result<()> {
        let animation = compositor.CreateExpressionAnimation()?;
        animation.SetExpression(h!("m"))?;
        animation.SetMatrix4x4Parameter(h!("m"), perspective)?;
        // An expression has no timeline: it evaluates to `m` every frame, so a
        // quarter second is plenty for it to take effect — or not.
        let base = animation.cast::<CompositionAnimation>()?;
        square.StartAnimation(h!("TransformMatrix"), &base)?;
        Ok(())
    })() {
        Ok(()) => {
            pump(400);
            shot("c-expression");
        }
        Err(e) => println!("expression refused: {}", describe(&e)),
    }


    // A real flight cannot hand over a fixed matrix: every strip's trapezoid
    // changes each frame. Two more cases decide whether that is possible —
    // whether the expression language can *build* a matrix, and whether one of
    // its cells can come from a scalar parameter the compositor animates.
    let per_pixel = 0.5f32 / SIDE;

    if let Err(e) = square.StopAnimation(h!("TransformMatrix")) {
        println!("stop refused: {}", describe(&e));
    }
    match (|| -> Result<()> {
        let animation = compositor.CreateExpressionAnimation()?;
        animation.SetExpression(h!(
            "Matrix4x4(1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0.0027777778,0,1)"
        ))?;
        square.StartAnimation(h!("TransformMatrix"), &animation.cast::<CompositionAnimation>()?)?;
        Ok(())
    })() {
        Ok(()) => {
            pump(400);
            shot("d-literal");
        }
        Err(e) => println!("literal matrix refused: {}", describe(&e)),
    }

    if let Err(e) = square.StopAnimation(h!("TransformMatrix")) {
        println!("stop refused: {}", describe(&e));
    }
    match (|| -> Result<()> {
        let animation = compositor.CreateExpressionAnimation()?;
        animation.SetExpression(h!("Matrix4x4(1,0,0,0, 0,1,0,0, 0,0,1,0, 0,p,0,1)"))?;
        animation.SetScalarParameter(h!("p"), per_pixel)?;
        square.StartAnimation(h!("TransformMatrix"), &animation.cast::<CompositionAnimation>()?)?;
        Ok(())
    })() {
        Ok(()) => {
            pump(400);
            shot("e-parameter");
        }
        Err(e) => println!("parameterised matrix refused: {}", describe(&e)),
    }


    // `SetScalarParameter` left the cell at zero, so the parameter route is not
    // what `flight.rs` uses. It hands the expression a property set and reads
    // `d.bend` from it — the same shape a real trapezoid needs. One case with a
    // value big enough to see (M11 doubles, so the square doubles), then one
    // where the compositor animates that value.
    let drive = match compositor.CreatePropertySet() {
        Ok(d) => d,
        Err(e) => return println!("no property set: {}", describe(&e)),
    };
    if let Err(e) = drive.InsertScalar(h!("p"), 1.0) {
        println!("insert refused: {}", describe(&e));
    }
    if let Err(e) = square.StopAnimation(h!("TransformMatrix")) {
        println!("stop refused: {}", describe(&e));
    }
    match (|| -> Result<()> {
        let animation = compositor.CreateExpressionAnimation()?;
        animation.SetExpression(h!("Matrix4x4(1+d.p,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1)"))?;
        animation.SetReferenceParameter(h!("d"), &drive)?;
        square.StartAnimation(h!("TransformMatrix"), &animation.cast::<CompositionAnimation>()?)?;
        Ok(())
    })() {
        Ok(()) => {
            pump(400);
            shot("f-property");
        }
        Err(e) => println!("property-driven matrix refused: {}", describe(&e)),
    }

    match (|| -> Result<()> {
        let scalar = compositor.CreateScalarKeyFrameAnimation()?;
        scalar.SetDuration(TimeSpan { Duration: 1_000_000 })?;
        scalar.InsertKeyFrame(0.0, 0.0)?;
        scalar.InsertKeyFrame(1.0, 1.0)?;
        drive.StartAnimation(h!("p"), &scalar)?;
        Ok(())
    })() {
        Ok(()) => {
            // Halfway through a one second animation: the square should sit at
            // 1.5x, i.e. between the plain square and the doubled one.
            pump(500);
            shot("g-animated");
        }
        Err(e) => println!("animated property refused: {}", describe(&e)),
    }

    println!("Look at strip-a..g.bmp: f should double the width, g should sit between.");
    println!("Close by pressing Enter.");
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    // SAFETY: our own window, destroyed once.
    unsafe {
        let _ = DestroyWindow(window);
    }
}
