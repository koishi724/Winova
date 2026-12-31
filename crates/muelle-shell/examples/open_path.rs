//! Opens a path with the resolved handler, the way the dock does.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = std::path::Path::new(&args[0]);
    // SAFETY: first COM call on this thread, matched by the call below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let result = muelle_shell::open::open(path);
    if com.is_ok() {
        // SAFETY: matches the initialization above.
        unsafe { CoUninitialize() };
    }
    match result {
        Ok(pid) => println!("abierto: {} (pid {pid})", path.display()),
        Err(error) => println!("error: {error:#}"),
    }
}
