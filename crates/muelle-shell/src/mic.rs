//! 默认输入设备（麦克风）的静音状态。与扬声器一样走
//! `IMMDeviceEnumerator` / `IAudioEndpointVolume`，但方向是 `eCapture`。
//! 同时给出设备友好名；没有输入设备时标记不可用，设备名留空。

use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::{
            Endpoints::IAudioEndpointVolume, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
            eCapture, eMultimedia,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, STGM_READ, StructuredStorage::PROPVARIANT,
            },
            Variant::VT_LPWSTR,
        },
    },
};

/// 一次麦克风查询的结果。`reason` 仅在 `available == false` 时非空。
#[derive(Clone, Debug)]
pub struct MicState {
    pub name: String,
    pub muted: bool,
    pub available: bool,
    pub reason: &'static str,
}

/// 读取默认麦克风的静音状态与友好名。一次性查询，不注册回调。
#[must_use]
pub fn state() -> MicState {
    let _com = ComScope::new();
    // SAFETY: COM 由 `ComScope` 在本作用域初始化；所有接口与字符串在返回前释放。
    unsafe {
        let Ok(enumerator) = CoCreateInstance::<_, IMMDeviceEnumerator>(
            &MMDeviceEnumerator,
            None,
            CLSCTX_ALL,
        ) else {
            return unavailable("无法访问音频设备");
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eCapture, eMultimedia) else {
            return unavailable("没有麦克风");
        };
        let name = friendly_name(&device).unwrap_or_else(|| "默认麦克风".to_owned());
        let Ok(endpoint) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
            return unavailable("无法访问麦克风");
        };
        let Ok(muted) = endpoint.GetMute() else {
            return unavailable("无法读取麦克风静音状态");
        };
        MicState {
            name,
            muted: muted.as_bool(),
            available: true,
            reason: "",
        }
    }
}

/// 设置默认麦克风静音。
pub fn set_mute(on: bool) -> anyhow::Result<()> {
    let _com = ComScope::new();
    // SAFETY: COM 由 `ComScope` 初始化；接口在返回前释放，事件上下文为空表示
    // 不携带自定义通知上下文。所有 Win32/COM 错误转成中文 anyhow 错误。
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|error| anyhow::anyhow!("无法访问音频设备: {error}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eCapture, eMultimedia)
            .map_err(|error| anyhow::anyhow!("没有麦克风: {error}"))?;
        let endpoint = device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .map_err(|error| anyhow::anyhow!("无法访问麦克风: {error}"))?;
        endpoint
            .SetMute(on, std::ptr::null())
            .map_err(|error| anyhow::anyhow!("无法设置麦克风静音: {error}"))?;
    }
    Ok(())
}

fn unavailable(reason: &'static str) -> MicState {
    MicState {
        name: String::new(),
        muted: false,
        available: false,
        reason,
    }
}

/// 设备友好名；拿不到时由调用方回退到「默认麦克风」。
fn friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: 属性存储与取回的 PROPVARIANT 都在此作用域内使用。这里与
    // `audio_devices::friendly_name` 保持完全一致：PROPVARIANT 的生命周期由
    // windows crate 管理，不能再手动 `CoTaskMemFree(pwszVal)` —— 那会二次
    // 释放并让整个进程静默退出（release 配置为 panic = "abort"）。
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let value: PROPVARIANT = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        if value.Anonymous.Anonymous.vt != VT_LPWSTR {
            return None;
        }
        let raw = value.Anonymous.Anonymous.Anonymous.pwszVal;
        if raw.is_null() {
            return None;
        }
        let mut length = 0;
        while *raw.0.add(length) != 0 {
            length += 1;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(raw.0, length)))
    }
}

/// 把 COM 初始化/反初始化限制在本次调用内。UI 线程通常已经初始化为 STA：
/// 此时 `CoInitializeEx` 返回 `S_FALSE`（仍是成功、引用计数 +1），必须同样
/// `CoUninitialize` 配平；若线程已是 MTA，调用返回 `RPC_E_CHANGED_MODE`，
/// COM 仍可用，就不做反初始化。与 `system.rs` 的处理一致。
struct ComScope {
    initialized: bool,
}

impl ComScope {
    fn new() -> Self {
        // SAFETY: 初始化与反初始化严格配对，见类型注释。
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
        Self { initialized }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: 与 `new` 中成功的初始化一一对应。
            unsafe { CoUninitialize() };
        }
    }
}
