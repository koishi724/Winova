//! Windows 系统深浅模式：读写 HKCU 的 `Themes\Personalize` 下两个 DWORD，并广播
//! `WM_SETTINGCHANGE`（lParam = `ImmersiveColorSet`），让整个系统以及 Winova
//! 自己立刻跟随。这是系统级设置，不是 Winova config 里的主题开关。
//!
//! 读侧复用 `system::personalize`，与 `system::transparency_enabled()` 共用
//! 同一套注册表读取；写侧独立实现 `RegSetValueExW`。

use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, RegCloseKey,
            RegOpenKeyExW, RegSetValueExW,
        },
        UI::WindowsAndMessaging::{
            HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
        },
    },
    core::{PCWSTR, w},
};

const PERSONALIZE: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
const APPS_LIGHT: PCWSTR = w!("AppsUseLightTheme");
const SYSTEM_LIGHT: PCWSTR = w!("SystemUsesLightTheme");

/// 广播超时：只通知，绝不因为某个挂起的窗口卡住调用线程。
const BROADCAST_TIMEOUT_MS: u32 = 200;

/// Windows 当前是否为深色模式，以 `AppsUseLightTheme == 0` 为准。
/// 纯读：一次 `RegGetValueW`，不写、不广播、无副作用，可安全地在每条
/// `ImmersiveColorSet` 广播回调里调用。值缺失时 `personalize` 返回 `None`，
/// 按深色兜底，与 `Config::default().dark = true` 一致，避免全新系统上
/// 磁盘默认值与系统方向相反导致反复拉锯。
#[must_use]
pub fn is_dark() -> bool {
    crate::system::personalize(APPS_LIGHT).is_none_or(|v| v == 0)
}

/// 切换系统深浅模式：两个 DWORD 一起写（1=浅色，0=深色）。
///
/// 广播**无条件**发出：即便某个 DWORD 被组策略拒绝写入，也要让监听
/// `ImmersiveColorSet` 的 Dock 重新读取系统状态，把 Winova 的表面拉回与系统
/// 一致；写入错误在广播之后照常返回，由调用方决定是否记录降级日志。
pub fn set_dark(on: bool) -> anyhow::Result<()> {
    let bytes = u32::from(!on).to_le_bytes();
    let apps = write_dword(APPS_LIGHT, &bytes);
    let system = write_dword(SYSTEM_LIGHT, &bytes);
    broadcast_immersive_color_set();
    apps?;
    system?;
    Ok(())
}

/// 广播 `ImmersiveColorSet`：Winova 的菜单栏/控制中心监听这条消息，写完
/// 注册表后它自己也会立刻换肤。用带超时的 `SendMessageTimeoutW` +
/// `SMTO_ABORTIFHUNG`，避免某个挂起窗口把调用线程拖死。
pub(crate) fn broadcast_immersive_color_set() {
    let text = w!("ImmersiveColorSet");
    // SAFETY: `text` 是静态、NUL 结尾的宽字符串，正是 WM_SETTINGCHANGE 的
    // lParam 约定；广播带超时。返回值只表示"是否有窗口应答"，忽略即可。
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(text.0 as isize),
            SMTO_ABORTIFHUNG,
            BROADCAST_TIMEOUT_MS,
            None,
        );
    }
}

/// 写入一个 DWORD。键按系统默认已存在处理：打开失败直接报错，不新建。
fn write_dword(name: PCWSTR, bytes: &[u8; 4]) -> anyhow::Result<()> {
    // SAFETY: 打开的是当前用户拥有的键，句柄在每条路径上关闭，`bytes`
    // 在调用期间有效；所有 Win32 错误都转成中文 anyhow 错误。
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            None,
            KEY_READ | KEY_SET_VALUE,
            &raw mut key,
        )
        .ok()
        .map_err(|error| anyhow::anyhow!("无法打开个性化设置: {error}"))?;
        let written = RegSetValueExW(key, name, None, REG_DWORD, Some(bytes));
        let _ = RegCloseKey(key);
        written
            .ok()
            .map_err(|error| anyhow::anyhow!("无法写入主题设置: {error}"))?;
    }
    Ok(())
}
