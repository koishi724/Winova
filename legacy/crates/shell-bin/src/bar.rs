//! 顶部菜单栏的数据源：前台应用名、时钟、分钟边界定时。
//!
//! 全部事件驱动：前台切换走 `SetWinEventHook`，时钟只在下个整分钟唤醒一次。

use std::sync::atomic::{AtomicIsize, Ordering};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SetTimer, WM_APP,
};

pub const CLOCK_TIMER: usize = 2;
pub const WM_FOREGROUND_CHANGED: u32 = WM_APP + 1;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;

static BAR_HWND: AtomicIsize = AtomicIsize::new(0);

pub struct BarState {
    pub app: String,
    pub clock: String,
}

impl BarState {
    pub fn new() -> Self {
        Self {
            app: foreground_app(),
            clock: clock_text(),
        }
    }
}

pub fn clock_text() -> String {
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}", t.wHour, t.wMinute)
}

/// 把下一次刷新排到整分钟之后，而不是每秒轮询。
pub fn schedule_minute_tick(hwnd: HWND) {
    let t = unsafe { GetLocalTime() };
    let elapsed = t.wSecond as u32 * 1000 + t.wMilliseconds;
    let delay = (60_000 - elapsed + 100).max(1_000);
    unsafe {
        SetTimer(Some(hwnd), CLOCK_TIMER, delay, None);
    }
}

/// 当前前台窗口所属进程名，用作菜单栏左侧的应用名。
pub fn foreground_app() -> String {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return "Desktop".into();
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return "Desktop".into();
        };
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(process);
        if !ok {
            return "Desktop".into();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(path);
        prettify(&stem)
    }
}

fn prettify(stem: &str) -> String {
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Desktop".into(),
    }
}

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND {
        return;
    }
    let raw = BAR_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        let _ = PostMessageW(
            HWND(raw as *mut core::ffi::c_void),
            WM_FOREGROUND_CHANGED,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

/// 监听前台窗口切换；钩子只在系统事件时回调，不轮询。
pub fn install_foreground_hook(hwnd: HWND) {
    BAR_HWND.store(hwnd.0 as isize, Ordering::Relaxed);
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
    }
}
