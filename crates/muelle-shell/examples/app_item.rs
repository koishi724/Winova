//! Prints what a `shell:AppsFolder` entry resolves to, for probing.
//!
//! Usage: `cargo run --example app_item -p muelle-shell -- shell:AppsFolder\\<AUMID>`

use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::Shell::{
            IShellItem2,
            PropertiesSystem::{GPS_DEFAULT, IPropertyStore, PSGetNameFromPropertyKey},
            SHCreateItemFromParsingName, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_FILESYSPATH,
            SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, SIGDN_URL,
        },
    },
    core::HSTRING,
};

fn main() {
    // SAFETY: first COM call on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    for arg in std::env::args().skip(1) {
        let path = HSTRING::from(arg.as_str());
        println!("=== {arg}");
        // SAFETY: the shell writes only through the returned interface.
        let item: Result<IShellItem2, _> = unsafe { SHCreateItemFromParsingName(&path, None) };
        let Ok(item) = item else {
            println!("  <cannot create item>");
            continue;
        };
        for (label, sigdn) in [
            ("normal", SIGDN_NORMALDISPLAY),
            ("relative", SIGDN_PARENTRELATIVEPARSING),
            ("absolute", SIGDN_DESKTOPABSOLUTEPARSING),
            ("filesys", SIGDN_FILESYSPATH),
            ("url", SIGDN_URL),
        ] {
            // SAFETY: the returned string is owned by the shell allocator.
            let text = unsafe { item.GetDisplayName(sigdn) }.ok().map(|raw| {
                if raw.is_null() {
                    return String::from("<null>");
                }
                // SAFETY: non-null PWSTR produced above.
                let text = unsafe { raw.to_string() }.unwrap_or_default();
                // SAFETY: same pointer, freed once.
                unsafe { CoTaskMemFree(Some(raw.0.cast())) };
                text
            });
            println!("  {label:9}: {text:?}");
        }
        // SAFETY: read-only property store on a live item.
        let store: Result<IPropertyStore, _> = unsafe {
            item.GetPropertyStore(GPS_DEFAULT)
        };
        match store {
            Ok(store) => {
                let count = unsafe { store.GetCount() }.unwrap_or_default();
                for index in 0..count {
                    let mut key = PROPERTYKEY::default();
                    if unsafe { store.GetAt(index, &mut key) }.is_err() {
                        continue;
                    }
                    let name = unsafe { PSGetNameFromPropertyKey(&key) }
                        .ok()
                        .map(|raw| {
                            // SAFETY: shell-allocated string, freed once.
                            let text = unsafe { raw.to_string() }.unwrap_or_default();
                            unsafe { CoTaskMemFree(Some(raw.0.cast())) };
                            text
                        })
                        .unwrap_or_else(|| "<?>".to_owned());
                    let value = unsafe { store.GetValue(&key) }
                        .map(|variant| format!("{variant:?}"))
                        .unwrap_or_else(|error| format!("<{error}>"));
                    println!("  prop     : {name} = {}", short(&value));
                }
            }
            Err(error) => println!("  props    : <{error}>"),
        }
    }
    if com.is_ok() {
        // SAFETY: matches the call above.
        unsafe { CoUninitialize() };
    }
}

fn short(text: &str) -> String {
    const LIMIT: usize = 200;
    let flat = text.replace('\n', " ");
    if flat.chars().count() > LIMIT {
        let cut: String = flat.chars().take(LIMIT).collect();
        format!("{cut}…")
    } else {
        flat
    }
}
