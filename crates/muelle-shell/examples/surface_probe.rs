//! Prints every top-level window of the shell's UI programs and what the
//! Start/Search rule makes of it. Run while the search panel or Start is up.

use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, RECT},
    System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
        IsWindowVisible,
    },
};
use windows::core::BOOL;

fn info(hwnd: HWND) -> (String, String, bool, String) {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut name = String::from("?");
    unsafe {
        if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buffer = [0u16; 1024];
            let mut length = buffer.len() as u32;
            if QueryFullProcessImageNameW(
                process,
                Default::default(),
                windows::core::PWSTR(buffer.as_mut_ptr()),
                &raw mut length,
            )
            .is_ok()
            {
                let full = String::from_utf16_lossy(&buffer[..length as usize]);
                name = std::path::Path::new(&full)
                    .file_name()
                    .map(|it| it.to_string_lossy().into_owned())
                    .unwrap_or(full);
            }
            let _ = CloseHandle(process);
        }
    }
    let mut buffer = [0u16; 256];
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    let class = if length > 0 {
        String::from_utf16_lossy(&buffer[..length as usize])
    } else {
        format!("<class failed, len={length}>")
    };
    let mut rect = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut rect);
    }
    (
        name,
        class,
        unsafe { IsWindowVisible(hwnd).as_bool() },
        format!("{},{},{},{}", rect.left, rect.top, rect.right, rect.bottom),
    )
}

fn main() {
    unsafe extern "system" fn visit(hwnd: HWND, _: LPARAM) -> BOOL {
        let (process, class, visible, rect) = info(hwnd);
        let lower = process.to_lowercase();
        if lower.contains("shellappruntime")
            || lower.contains("startmenu")
            || lower.contains("searchhost")
        {
            println!(
                "hwnd={:<8} {:<26} {:<34} vis={:<5} rect={}",
                hwnd.0 as isize, process, class, visible, rect
            );
        }
        true.into()
    }
    println!("--- windows ---");
    unsafe {
        let _ = EnumWindows(Some(visit), LPARAM(0));
    }
    let front = unsafe { GetForegroundWindow() };
    let (process, class, _, _) = info(front);
    println!("front: {process} / {class}");
    println!("in_front(): {}", muelle_shell::start_menu::in_front());
    println!("dismiss():  {}", muelle_shell::start_menu::dismiss());
}
