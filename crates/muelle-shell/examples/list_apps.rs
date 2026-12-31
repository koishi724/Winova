//! Prints the launcher's app list, id and name, for probing.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

fn main() {
    // SAFETY: first COM call on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    for app in muelle_shell::apps::installed_apps() {
        println!("{}\t{}", app.name, app.id);
    }
    if com.is_ok() {
        // SAFETY: matches the call above.
        unsafe { CoUninitialize() };
    }
}
