//! Windows 系统「动画效果」（设置 → 辅助功能 / 性能选项里的"动画效果"），
//! 不是 Winova 的 `reduce_motion`。
//!
//! 即时状态与广播走 `SystemParametersInfoW(SPI_SETCLIENTAREAANIMATION)`；
//! 持久化对齐系统设置页：同时维护 `HKCU\Control Panel\Desktop\UserPreferencesMask`
//! 第 0 字节的 `0x02` 位。读取一律以 SPI 为准。

use windows::{
    Win32::{
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_BINARY, RRF_RT_REG_BINARY,
            RegCloseKey, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
        },
        UI::WindowsAndMessaging::{
            SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETCLIENTAREAANIMATION,
            SystemParametersInfoW,
        },
    },
    core::{PCWSTR, w},
};

const DESKTOP: PCWSTR = w!(r"Control Panel\Desktop");
const MASK: PCWSTR = w!("UserPreferencesMask");
const CLIENT_AREA_ANIMATION_BIT: u8 = 0x02;

/// 当前系统动画是否开启（以 `SPI_GETCLIENTAREAANIMATION` 为准）。
/// 复用 `system::animations_enabled()` 里已封装的 SPI 读取（读失败按开启处理）。
#[must_use]
pub fn enabled() -> bool {
    crate::system::animations_enabled()
}

/// 开启/关闭系统动画：先 SPI（即时生效，并借 `SPIF_SENDCHANGE` 广播
/// `WM_SETTINGCHANGE`），再把 `UserPreferencesMask` 的对应位对齐到目标值。
pub fn set_enabled(on: bool) -> anyhow::Result<()> {
    // SAFETY: MSDN 规定 `SPI_SETCLIENTAREAANIMATION` 的 pvParam 是 BOOL 值本身
    // （`(PVOID)TRUE` / `(PVOID)FALSE`），不是指向 BOOL 的指针：非空=开，空=关。
    // 用 `Option<*mut c_void>` 表达；两个 SPIF_* 常量有 BitOr 实现。
    // Any non-null pointer means TRUE here; the value is never dereferenced.
    let pvparam: Option<*mut core::ffi::c_void> =
        on.then_some(std::ptr::dangling_mut::<core::ffi::c_void>());
    unsafe {
        SystemParametersInfoW(
            SPI_SETCLIENTAREAANIMATION,
            0,
            pvparam,
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
        .map_err(|error| anyhow::anyhow!("无法设置系统动画: {error}"))?;
    }
    update_mask_bit(on)?;
    Ok(())
}

/// 把 `UserPreferencesMask` 第 0 字节的 `0x02` 位设为 `on`，其余字节保持不变。
fn update_mask_bit(on: bool) -> anyhow::Result<()> {
    let mut buffer = [0u8; 256];
    let mut size = buffer.len() as u32;
    // SAFETY: `buffer` 与 `size` 描述有效输出区；`RRF_RT_REG_BINARY` 只接受二进制值。
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            DESKTOP,
            MASK,
            RRF_RT_REG_BINARY,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .map_err(|error| anyhow::anyhow!("无法读取 UserPreferencesMask: {error}"))?;
    }
    let used = (size as usize).min(buffer.len());
    if used == 0 {
        anyhow::bail!("UserPreferencesMask 为空，无法更新动画位");
    }
    if on {
        buffer[0] |= CLIENT_AREA_ANIMATION_BIT;
    } else {
        buffer[0] &= !CLIENT_AREA_ANIMATION_BIT;
    }
    // SAFETY: 键由当前用户拥有，句柄在每条路径上关闭；只回写实际读到的长度。
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            DESKTOP,
            None,
            KEY_READ | KEY_SET_VALUE,
            &raw mut key,
        )
        .ok()
        .map_err(|error| anyhow::anyhow!("无法打开桌面设置: {error}"))?;
        let written = RegSetValueExW(key, MASK, None, REG_BINARY, Some(&buffer[..used]));
        let _ = RegCloseKey(key);
        written
            .ok()
            .map_err(|error| anyhow::anyhow!("无法写入 UserPreferencesMask: {error}"))?;
    }
    Ok(())
}
