//! Windows「透明效果」：`Themes\Personalize\EnableTransparency` DWORD，写入后
//! 广播 `ImmersiveColorSet` 让 DWM、任务栏与 Winova 立刻跟随。
//!
//! 注意：这不是 Winova 自己的毛玻璃开关；那个由搜索面板直接读写 config，
//! 本模块不实现。读侧复用 `system::personalize`，与 `system::transparency_enabled()`
//! 走同一个辅助函数。

use windows::{
    Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
        RegSetValueExW,
    },
    core::{PCWSTR, w},
};

const PERSONALIZE: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
const ENABLE_TRANSPARENCY: PCWSTR = w!("EnableTransparency");

/// 透明效果是否开启。Windows 从未写过该值时按默认（开启）处理。
#[must_use]
pub fn enabled() -> bool {
    crate::system::personalize(ENABLE_TRANSPARENCY) != Some(0)
}

/// 设置透明效果，并广播 `ImmersiveColorSet`。广播无条件发出，写失败也会让
/// 监听方刷新一次系统状态。
pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    let result = write(&u32::from(on).to_le_bytes());
    crate::darkmode::broadcast_immersive_color_set();
    result
}

/// 写入 DWORD；键按系统默认已存在处理，打开失败直接报错，不新建。
fn write(bytes: &[u8; 4]) -> anyhow::Result<()> {
    // SAFETY: 打开的是当前用户拥有的键，句柄在每条路径上关闭，`bytes`
    // 在调用期间有效；Win32 错误转成中文 anyhow 错误。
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
        let written = RegSetValueExW(key, ENABLE_TRANSPARENCY, None, REG_DWORD, Some(bytes));
        let _ = RegCloseKey(key);
        written
            .ok()
            .map_err(|error| anyhow::anyhow!("无法写入透明效果设置: {error}"))?;
    }
    Ok(())
}
