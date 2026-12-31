//! Empirical live-desktop diagnostic probe for Windows 11 native DComp
//! `CreateHostBackdropBrush()` paired with `DWMWCP_DONOTROUND` +
//! `DWMNCRP_DISABLED` + `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_NONE` +
//! `DWMWA_USE_HOSTBACKDROPBRUSH = TRUE`.

use std::mem::size_of;
use std::thread::sleep;
use std::time::Duration;
use windows::{
    System::DispatcherQueueController,
    UI::Color,
    UI::Composition::{Compositor, Desktop::DesktopWindowTarget},
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DWMWA_SYSTEMBACKDROP_TYPE,
                DWMWA_USE_HOSTBACKDROPBRUSH, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
                DwmFlush, DwmSetWindowAttribute,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
                CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, GetDC,
                ReleaseDC, SRCCOPY, SelectObject,
            },
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            WinRT::{
                Composition::ICompositorDesktopInterop, CreateDispatcherQueueController,
                DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
                RO_INIT_SINGLETHREADED, RoInitialize,
            },
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOPMOST, MSG,
            PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow, TranslateMessage, WNDCLASSW,
            WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

unsafe extern "system" fn test_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn pump_and_flush(ms: u64) {
    unsafe {
        let _ = DwmFlush();
        let mut msg = MSG::default();
        let steps = (ms / 16).max(1);
        for _ in 0..steps {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let _ = DwmFlush();
            sleep(Duration::from_millis(16));
        }
    }
}

fn capture_rect_rgb(x: i32, y: i32, w: i32, h: i32) -> Vec<[u8; 3]> {
    unsafe {
        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm = CreateDIBSection(Some(hdc_mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .expect("CreateDIBSection");
        let old = SelectObject(hdc_mem, hbm.into());
        let _ = BitBlt(hdc_mem, 0, 0, w, h, Some(hdc_screen), x, y, SRCCOPY);
        let count = (w * h) as usize;
        let raw = std::slice::from_raw_parts(bits as *const u8, count * 4);
        let mut out = Vec::with_capacity(count);
        for px in raw.chunks_exact(4) {
            out.push([px[2], px[1], px[0]]);
        }
        SelectObject(hdc_mem, old);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);
        out
    }
}

fn paint_bg_split(hwnd: HWND, w: i32, h: i32, left_bgr: u32, right_bgr: u32) {
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let b1 = CreateSolidBrush(COLORREF(left_bgr));
        let b2 = CreateSolidBrush(COLORREF(right_bgr));
        let r1 = RECT { left: 0, top: 0, right: w / 2, bottom: h };
        let r2 = RECT { left: w / 2, top: 0, right: w, bottom: h };
        FillRect(hdc, &r1, b1);
        FillRect(hdc, &r2, b2);
        let _ = DeleteObject(b1.into());
        let _ = DeleteObject(b2.into());
        ReleaseDC(Some(hwnd), hdc);
    }
}

fn apply_card_backdrop(hwnd: HWND) {
    unsafe {
        let ncrp = DWMNCRP_DISABLED;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&raw const ncrp).cast(),
            size_of::<u32>() as u32,
        );
        let corner = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            size_of::<u32>() as u32,
        );
        let none: u32 = 1; // DWMSBT_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&raw const none).cast(),
            size_of::<u32>() as u32,
        );
        let enable = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&raw const enable).cast(),
            size_of::<BOOL>() as u32,
        );
    }
}

/// Live-desktop visual verification for Windows 11 native DWM `CreateHostBackdropBrush()`:
/// confirms live app-window blur, screenshot visibility (`WDA_NONE`), zero fade-out
/// residue (`opacity = 0`), clean multi-module gaps, and Dock `WS_EX_TRANSPARENT` +
/// empty DComp `input` stacking.
#[test]
#[ignore = "live desktop visual probe — run manually with --ignored --nocapture"]
fn dcomp_host_backdrop_probe() {
    unsafe {
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);
    }
    let dq_opts = DispatcherQueueOptions {
        dwSize: size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_NONE,
    };
    let _dq: DispatcherQueueController =
        unsafe { CreateDispatcherQueueController(dq_opts) }.expect("DispatcherQueueController");
    let compositor = Compositor::new().expect("Compositor");

    let hinst = unsafe { GetModuleHandleW(None).expect("GetModuleHandleW") };
    let cls_name = w!("WinovaAcrylicProbeClass");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(test_wndproc),
        hInstance: hinst.into(),
        lpszClassName: cls_name,
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };

    let (bg_x, bg_y, bg_w, bg_h) = (200, 200, 400, 200);
    let bg_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls_name,
            w!("ProbeBg"),
            WS_POPUP,
            bg_x,
            bg_y,
            bg_w,
            bg_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("bg_hwnd")
    };
    unsafe {
        let _ = ShowWindow(bg_hwnd, SW_SHOWNOACTIVATE);
    }
    paint_bg_split(bg_hwnd, bg_w, bg_h, 0x0000_00FF, 0x00FF_0000);
    pump_and_flush(120);

    let (gl_x, gl_y, gl_w, gl_h) = (bg_x + 40, bg_y + 30, 320, 140);
    let baseline = capture_rect_rgb(gl_x, gl_y, gl_w, gl_h);

    let gl_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TRANSPARENT,
            cls_name,
            w!("ProbeGlass"),
            WS_POPUP,
            gl_x,
            gl_y,
            gl_w,
            gl_h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("gl_hwnd")
    };
    apply_card_backdrop(gl_hwnd);

    let target: DesktopWindowTarget = unsafe {
        compositor
            .cast::<ICompositorDesktopInterop>()
            .expect("interop")
            .CreateDesktopWindowTarget(gl_hwnd, true)
            .expect("target")
    };
    let root = compositor.CreateContainerVisual().expect("root");
    root.SetSize(Vector2::new(gl_w as f32, gl_h as f32)).expect("size");
    let clip_geom = compositor.CreateRoundedRectangleGeometry().expect("geom");
    clip_geom.SetSize(Vector2::new(gl_w as f32, gl_h as f32)).expect("gsize");
    clip_geom.SetCornerRadius(Vector2::new(28.0, 28.0)).expect("radius");
    root.SetClip(&compositor.CreateGeometricClipWithGeometry(&clip_geom).expect("clip"))
        .expect("setclip");

    let bg_sprite = compositor.CreateSpriteVisual().expect("bg_sprite");
    bg_sprite.SetSize(Vector2::new(gl_w as f32, gl_h as f32)).expect("bsize");
    bg_sprite
        .SetBrush(&compositor.CreateHostBackdropBrush().expect("host_backdrop"))
        .expect("setbrush");
    let tint_sprite = compositor.CreateSpriteVisual().expect("tint_sprite");
    tint_sprite.SetSize(Vector2::new(gl_w as f32, gl_h as f32)).expect("tsize");
    tint_sprite
        .SetBrush(
            &compositor
                .CreateColorBrushWithColor(Color { A: 96, R: 246, G: 246, B: 248 })
                .expect("tint"),
        )
        .expect("settint");
    root.Children().expect("ch").InsertAtTop(&bg_sprite).expect("ins1");
    root.Children().expect("ch").InsertAtTop(&tint_sprite).expect("ins2");
    target.SetRoot(&root).expect("setroot");

    unsafe {
        let _ = ShowWindow(gl_hwnd, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(
            gl_hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    pump_and_flush(160);
    let live = capture_rect_rgb(gl_x, gl_y, gl_w, gl_h);
    // Corner outside rounded clip matches unoccluded red background
    assert_eq!(live[2 * 320 + 2], [255, 0, 0]);
    // Split boundary is genuinely blurred (both R and B high near x=158)
    let mid_l = live[70 * 320 + 158];
    assert!(mid_l[0] > 140 && mid_l[2] > 140, "expected blurred split, got {mid_l:?}");

    // Opacity 0 leaves zero residue
    root.SetOpacity(0.0).expect("op0");
    pump_and_flush(160);
    let zero = capture_rect_rgb(gl_x, gl_y, gl_w, gl_h);
    assert_eq!(zero, baseline, "opacity=0 must match baseline pixel-for-pixel");

    // Live update when background changes to green
    root.SetOpacity(1.0).expect("op1");
    paint_bg_split(bg_hwnd, bg_w, bg_h, 0x0000_FF00, 0x0000_FF00);
    pump_and_flush(160);
    let green = capture_rect_rgb(gl_x, gl_y, gl_w, gl_h);
    let center = green[70 * 320 + 160];
    assert!(center[1] > 230 && center[0] < 120, "expected live green glass, got {center:?}");

    // Sub-region pill inside larger window leaves outside pixels untouched
    let outer = compositor.CreateContainerVisual().expect("outer");
    outer.SetSize(Vector2::new(gl_w as f32, gl_h as f32)).expect("osize");
    target.SetRoot(&outer).expect("setouter");
    root.SetSize(Vector2::new(160.0, 60.0)).expect("rsize");
    root.SetOffset(Vector3::new(80.0, 40.0, 0.0)).expect("roff");
    bg_sprite.SetSize(Vector2::new(160.0, 60.0)).expect("bsize2");
    tint_sprite.SetSize(Vector2::new(160.0, 60.0)).expect("tsize2");
    clip_geom.SetSize(Vector2::new(160.0, 60.0)).expect("gsize2");
    outer.Children().expect("och").InsertAtTop(&root).expect("ins_r");
    pump_and_flush(160);
    let sub = capture_rect_rgb(gl_x, gl_y, gl_w, gl_h);
    assert_eq!(sub[10 * 320 + 10], [0, 255, 0], "outside sub-region must be crisp background");

    unsafe {
        let _ = ShowWindow(gl_hwnd, SW_HIDE);
        let _ = ShowWindow(bg_hwnd, SW_HIDE);
    }
    drop(target);
    unsafe {
        let _ = DestroyWindow(gl_hwnd);
        let _ = DestroyWindow(bg_hwnd);
    }
}
