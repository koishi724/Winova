//! 无边框、不进任务栏、不抢焦点、无重定向位图的顶层窗口。

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 声明进程为 per-monitor DPI aware v2。
///
/// 不做这一步，Windows 会把我们创建的窗口当成 96dpi 的位图再整体放大：
/// 尺寸对不上、位置有偏移、文字发虚。外壳层必须自己处理 DPI。
pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 系统 DPI 相对 96 的倍数。1.0 = 100%，1.5 = 150%。
pub fn system_scale() -> f32 {
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

pub struct DockWindow {
    hwnd: HWND,
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    let slot = GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        as *mut &mut dyn FnMut(u32, WPARAM, LPARAM) -> Option<LRESULT>;
    if !slot.is_null() {
        if let Some(result) = (*slot)(msg, wparam, lparam) {
            return result;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

impl DockWindow {
    fn create_raw(
        class_name: PCWSTR,
        title: PCWSTR,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        extra_ex: WINDOW_EX_STYLE,
    ) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            // WNDCLASSW 里的 hInstance 是 HINSTANCE，GetModuleHandleW 返回 HMODULE，
            // 两者都是 *mut c_void 的透明包装，需要显式转换。
            let instance = HINSTANCE(module.0);

            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_NOREDIRECTIONBITMAP
                    | extra_ex,
                class_name,
                title,
                WS_POPUP,
                x,
                y,
                width,
                height,
                None,
                None,
                Some(instance),
                None,
            )?;

            Ok(Self { hwnd })
        }
    }

    /// 创建一个贴屏幕底部居中的 Dock 窗口。`bottom_margin` 是底边离屏幕底的距离。
    pub fn create(width: i32, height: i32, bottom_margin: i32) -> Result<Self> {
        unsafe {
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            Self::create_raw(
                w!("AdvancedUI.DockShell"),
                w!("AdvancedUI Dock"),
                (screen_w - width) / 2,
                screen_h - height - bottom_margin,
                width,
                height,
                WINDOW_EX_STYLE(0),
            )
        }
    }

    /// 贴屏幕顶部的全宽菜单栏。第一版点击穿透，避免挡住窗口标题栏。
    pub fn create_top_bar(width: i32, height: i32) -> Result<Self> {
        Self::create_raw(
            w!("AdvancedUI.MenuBar"),
            w!("AdvancedUI Menu Bar"),
            0,
            0,
            width,
            height,
            WS_EX_TRANSPARENT,
        )
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 显示窗口但不激活它（不抢焦点），并强制提到 topmost 带的最上层。
    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// 把消息处理器挂到窗口上。调用方必须保证 `handler` 活到 `detach`。
    pub fn attach(&self, handler: &mut dyn FnMut(u32, WPARAM, LPARAM) -> Option<LRESULT>) {
        unsafe {
            // fat pointer 不能直接塞进 GWLP_USERDATA，box 一层存薄指针。
            let slot = Box::into_raw(Box::new(handler));
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, slot as isize);
        }
    }

    pub fn detach(&self) {
        unsafe {
            let slot = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA)
                as *mut &mut dyn FnMut(u32, WPARAM, LPARAM) -> Option<LRESULT>;
            if !slot.is_null() {
                SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(slot));
            }
        }
    }

    /// 阻塞式消息循环。没有消息时线程完全睡眠，这是「空闲 CPU 为 0」的来源。
    pub fn run_message_loop() -> i32 {
        unsafe {
            let mut msg = MSG::default();
            loop {
                let ret = GetMessageW(&mut msg, None, 0, 0);
                if ret.0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            msg.wParam.0 as i32
        }
    }
}
