//! Can a plain process force itself into the foreground here?
//!
//! Reproduces exactly what the menu owner does, but outside the shell
//! replacement: creates a 1x1 layered window, attaches to the current
//! foreground thread, calls `SetForegroundWindow`, and prints what happened.
//!
//! Run with `cargo run -p win-context-menu --example foreground`.

use std::sync::Once;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::*;

static REGISTER: Once = Once::new();

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

fn class_of(hwnd: HWND) -> String {
    let mut buffer = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

fn main() {
    let class = wide("WinovaForegroundProbe");
    REGISTER.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassExW(&wc);
        }
    });

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            PCWSTR(class.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .expect("create window")
    };
    unsafe {
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }

    let foreground = unsafe { GetForegroundWindow() };
    let foreground_thread = if foreground.is_invalid() {
        0
    } else {
        unsafe { GetWindowThreadProcessId(foreground, None) }
    };
    let this_thread = unsafe { GetCurrentThreadId() };

    println!("our window          = {hwnd:?}");
    println!("IsWindowVisible     = {}", unsafe { IsWindowVisible(hwnd).as_bool() });
    println!("foreground          = {foreground:?} class={:?}", class_of(foreground));
    println!("foreground thread   = {foreground_thread}");
    println!("our thread          = {this_thread}");

    let attached = foreground_thread != 0
        && foreground_thread != this_thread
        && unsafe { AttachThreadInput(this_thread, foreground_thread, true).as_bool() };
    println!("AttachThreadInput   = {attached}");

    let taken = unsafe { SetForegroundWindow(hwnd).as_bool() };
    println!("SetForegroundWindow = {taken}");
    println!(
        "owner is foreground = {}",
        unsafe { GetForegroundWindow() } == hwnd
    );

    if attached {
        unsafe {
            let _ = AttachThreadInput(this_thread, foreground_thread, false);
        }
        println!("detached");
    }
}
