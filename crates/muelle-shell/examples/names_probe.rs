//! Prints what the dock would label each of these executables.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

fn main() {
    // SAFETY: first COM call on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    for path in std::env::args().skip(1) {
        println!("{}\t{}", muelle_shell::names::display_name(&path), path);
    }
    if com.is_ok() {
        // SAFETY: matches the call above.
        unsafe { CoUninitialize() };
    }
}
