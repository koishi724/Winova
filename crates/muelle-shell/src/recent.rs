//! Shared reader for Windows "Recent" items (`%APPDATA%\Microsoft\Windows\Recent`).
//!
//! Used by both `winova-fileman` (sidebar "最近使用" view) and `Win+S` Super
//! Search so recently opened documents and folders resolve through one clean,
//! non-blocking COM helper.

use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
    },
    core::{HSTRING, Interface},
};

/// One resolved entry from the Windows Recent folder.
#[derive(Clone, Debug)]
pub struct RecentFile {
    pub name: String,
    pub path: PathBuf,
    pub accessed: SystemTime,
    pub is_dir: bool,
    pub size: u64,
}

/// Returns up to `limit` recently used files/folders, newest first.
///
/// Safe to call from any background worker thread (initializes and uninitializes
/// COM locally if the thread does not already have an apartment). Network UNC
/// paths (`\\server\...`) are skipped so offline shares never stall enumeration.
#[must_use]
pub fn recent_files(limit: usize) -> Vec<RecentFile> {
    if limit == 0 {
        return Vec::new();
    }
    let Some(dir) = recent_dir() else {
        return Vec::new();
    };
    let Ok(read) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut links: Vec<(SystemTime, PathBuf)> = read
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
            {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, path))
        })
        .collect();
    // Newest shortcuts first; only inspect enough shortcuts to fill `limit`.
    links.sort_by(|a, b| b.0.cmp(&a.0));

    // SAFETY: Paired with `CoUninitialize` below only when this call initialized COM.
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let own_com = com_hr.is_ok();

    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(limit.min(links.len()));
    let max_scan = (limit * 3).max(60);

    for (accessed, lnk) in links.into_iter().take(max_scan) {
        if out.len() >= limit {
            break;
        }
        let Some(target) = resolve_link_raw(&lnk) else {
            continue;
        };
        // Skip UNC network shares so sleeping/disconnected servers never hang `metadata()`.
        if target.starts_with(r"\\") {
            continue;
        }
        let key = target.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let path = PathBuf::from(&target);
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let is_dir = meta.is_dir();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| target.clone());
        out.push(RecentFile {
            name,
            path,
            accessed,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
        });
    }

    if own_com {
        // SAFETY: Balances our own `CoInitializeEx` above on this thread.
        unsafe { CoUninitialize() };
    }
    out
}

fn recent_dir() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join(r"Microsoft\Windows\Recent"))
}

/// Reads the target path stored inside a `.lnk` without invoking `Resolve()`
/// (which could trigger Windows Installer or network share probes).
fn resolve_link_raw(link: &Path) -> Option<String> {
    // SAFETY: Standard ShellLink COM read on a local `.lnk` path; interface
    // pointers are owned and released by RAII wrappers.
    unsafe {
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = shell_link.cast().ok()?;
        let wide = HSTRING::from(link.as_os_str());
        persist.Load(&wide, STGM_READ).ok()?;
        let mut buf = [0u16; 1024];
        shell_link
            .GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_dir_points_under_appdata() {
        let dir = recent_dir().expect("APPDATA must exist on Windows");
        let s = dir.to_string_lossy().to_ascii_lowercase();
        assert!(s.ends_with(r"microsoft\windows\recent"));
    }

    #[test]
    fn zero_limit_returns_empty_immediately() {
        assert!(recent_files(0).is_empty());
    }
}
