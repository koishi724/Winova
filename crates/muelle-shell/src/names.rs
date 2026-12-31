//! Human-readable names for apps or shell items, used in dock labels.

use std::{collections::HashMap, ffi::c_void, path::Path, sync::RwLock};

use windows::{
    Win32::{
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::Com::CoTaskMemFree,
        UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY},
    },
    core::{HSTRING, PCWSTR, w},
};

/// Display name: the shell's own name for the app (which is what the Start
/// menu and the taskbar show), then the executable description, then the shell
/// name, or finally the file name without its extension.
///
/// Requires COM to be initialized on the calling thread.
#[must_use]
pub fn display_name(parsing_name: &str) -> String {
    localized_name(parsing_name)
        .or_else(|| version_name(parsing_name))
        .or_else(|| shell_name(parsing_name))
        .map(|name| name.trim().trim_end_matches(".exe").to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            Path::new(parsing_name).file_stem().map_or_else(
                || parsing_name.to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            )
        })
}

/// The name the shell lists `path` under, keyed by executable.
///
/// This is the one source that is localized the way the user's Start menu is:
/// a program whose version resource only carries an English description (the
/// rule rather than the exception for Chinese software) still has a Chinese
/// name here, because the shell takes it from the manifest or from the shortcut
/// the installer registered.
///
/// Built from the app list the launcher already read, and cached: the lookup
/// happens while drawing icons. Nothing is cached when the list has not been
/// read yet, so a call before then simply falls through to the description.
/// Lowercase executable path → the name the shell lists it under.
static NAMES: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);

fn localized_name(path: &str) -> Option<String> {
    let key = path.to_ascii_lowercase();
    if let Ok(slot) = NAMES.read()
        && let Some(names) = slot.as_ref()
    {
        return names.get(&key).cloned();
    }
    let built = crate::apps::names_by_executable();
    if built.is_empty() {
        return None;
    }
    let name = built.get(&key).cloned();
    if let Ok(mut slot) = NAMES.write() {
        *slot = Some(built);
    }
    name
}

/// Drops the cached shell names, for when the app list is rescanned.
pub fn forget_localized_names() {
    if let Ok(mut slot) = NAMES.write() {
        *slot = None;
    }
}

/// Whether the shell's name table has been read.
///
/// The icon cache asks before it writes a name to disk: an executable's own
/// resource says “NetEase Cloud Music” forever, and caching that while the
/// shell list was still unread is what kept the dock English after the list
/// itself had the Chinese name.
pub fn have_localized_names() -> bool {
    if let Ok(slot) = NAMES.read()
        && slot.is_some()
    {
        return true;
    }
    !crate::apps::names_by_executable().is_empty()
}

/// A name from the executable's version resource, preferring the one written
/// in CJK characters.
///
/// Chinese software routinely ships `FileDescription` in English and keeps the
/// Chinese name in `ProductName`: 剪映 has `JianyingPro` in the description and
/// `剪映专业版` in the product. Reading only the description left those apps
/// with an English label on the dock while every other Windows surface called
/// them by their Chinese name.
fn version_name(path: &str) -> Option<String> {
    let (description, product) = version_names(path);
    match (description, product) {
        (Some(description), Some(product)) => Some(if !has_cjk(&description) && has_cjk(&product) {
            product
        } else {
            description
        }),
        (description, product) => description.or(product),
    }
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            u32::from(c),
            0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF66..=0xFF9F
        )
    })
}

/// `FileDescription` and `ProductName` from the first translation table that
/// fills them. One read of the resource block serves both fields.
fn version_names(path: &str) -> (Option<String>, Option<String>) {
    let path = HSTRING::from(path);
    // SAFETY: The buffer has the size requested by the API, and pointers
    // returned by VerQueryValueW refer to it while it remains alive.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return (None, None);
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).is_err() {
            return (None, None);
        }

        let mut value: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(
            data.as_ptr().cast(),
            w!("\\VarFileInfo\\Translation"),
            &mut value,
            &mut len,
        )
        .as_bool()
            || len < 4
        {
            return (None, None);
        }
        // Each translation is a pair of 16-bit language and code-page values.
        let pairs = std::slice::from_raw_parts(value.cast::<u16>(), len as usize / 2);
        let mut description = None;
        let mut product = None;
        for pair in pairs.chunks_exact(2) {
            for (field, slot) in [
                ("FileDescription", &mut description),
                ("ProductName", &mut product),
            ] {
                if slot.is_some() {
                    continue;
                }
                let key = HSTRING::from(format!(
                    "\\StringFileInfo\\{:04x}{:04x}\\{field}",
                    pair[0], pair[1]
                ));
                let mut value: *mut c_void = std::ptr::null_mut();
                let mut len = 0u32;
                if VerQueryValueW(data.as_ptr().cast(), &key, &mut value, &mut len).as_bool()
                    && len > 0
                    && let Ok(text) = PCWSTR(value.cast()).to_string()
                    && !text.trim().is_empty()
                {
                    *slot = Some(text);
                }
            }
            if description.is_some() && product.is_some() {
                break;
            }
        }
        (description, product)
    }
}

fn shell_name(parsing_name: &str) -> Option<String> {
    // SAFETY: The shell-returned string is copied and then freed with
    // the allocator that created it.
    unsafe {
        let item: IShellItem =
            SHCreateItemFromParsingName(&HSTRING::from(parsing_name), None).ok()?;
        let raw = item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?;
        let name = raw.to_string().ok();
        CoTaskMemFree(Some(raw.as_ptr().cast()));
        name
    }
}
