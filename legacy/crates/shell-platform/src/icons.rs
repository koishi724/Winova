//! 启动期 IO：发现 Dock 条目 + 取 shell 图标。
//!
//! 只在消息循环跑起来之前调用，运行期不做任何扫描和解码。

use shell_core::AppItem;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, Interface, Result};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};

/// 条目来源优先级：任务栏固定 → 桌面快捷方式 → 开始菜单顶层。
/// 任务栏固定是用户自己选的应用，最适合当 Dock 的默认内容。
fn source_dirs() -> Vec<PathBuf> {
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    let programdata = std::env::var("PROGRAMDATA").unwrap_or_default();
    vec![
        PathBuf::from(&appdata)
            .join("Microsoft")
            .join("Internet Explorer")
            .join("Quick Launch")
            .join("User Pinned")
            .join("TaskBar"),
        PathBuf::from(&profile).join("Desktop"),
        PathBuf::from(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
        PathBuf::from(&programdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    ]
}

pub fn discover_items(max: usize) -> Vec<AppItem> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in source_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                matches!(
                    p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase())
                        .as_deref(),
                    Some("lnk") | Some("url")
                )
            })
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let lower = name.to_lowercase();
            if lower.starts_with("uninstall") || name.starts_with("卸载") {
                continue;
            }
            if !seen.insert(lower) {
                continue;
            }
            out.push(AppItem { name, path });
            if out.len() >= max {
                return out;
            }
        }
    }
    out
}

/// 取 `px` 见方的图标位图。调用方负责 DeleteObject。
pub fn shell_icon(path: &Path, px: i32) -> Result<HBITMAP> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None)?;
        let factory: IShellItemImageFactory = item.cast()?;
        factory.GetImage(
            SIZE { cx: px, cy: px },
            SIIGBF_ICONONLY | SIIGBF_RESIZETOFIT,
        )
    }
}