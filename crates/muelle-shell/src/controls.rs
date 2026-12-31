//! 「超级搜索」行内控件的统一门面：把系统底层能力包装成滑块 / 开关 /
//! 设备列表三种只读快照，以及对应的写入函数。
//!
//! 所有查询都是一次性的（不注册回调、不持有窗口句柄）；需要 COM 的调用由
//! 本模块按需初始化并在离开时反初始化，因此从任意线程调用都安全。
//! Winova 自己的毛玻璃开关不在这里，由面板直接读写 config。

use windows::{
    Win32::{
        Media::Audio::{
            Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia,
            eRender,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
    },
};

#[derive(Clone, Debug)]
pub struct Slider {
    /// 0.0..=1.0，不可用时为 0.0
    pub value: f32,
    pub available: bool,
    /// 可用时为 ""；不可用时为中文原因
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct Toggle {
    pub on: bool,
    pub available: bool,
    pub reason: &'static str,
}

#[derive(Clone, Debug)]
pub struct Devices {
    pub names: Vec<String>,
    pub ids: Vec<String>,
    /// 当前默认设备下标；找不到时为 usize::MAX
    pub active: usize,
    pub available: bool,
    pub reason: &'static str,
}

/* --------------------------------------------------------------- 主音量 */

#[must_use]
pub fn master_volume() -> Slider {
    let _com = ComScope::new();
    let Some(endpoint) = render_endpoint() else {
        return Slider {
            value: 0.0,
            available: false,
            reason: "没有可用的扬声器",
        };
    };
    // SAFETY: 对活动 COM 接口的标量读取。
    let level = unsafe { endpoint.GetMasterVolumeLevelScalar() }
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    Slider {
        value: level,
        available: true,
        reason: "",
    }
}

pub fn set_master_volume(value: f32) -> anyhow::Result<()> {
    if !value.is_finite() {
        anyhow::bail!("音量不是有效数字");
    }
    let level = value.clamp(0.0, 1.0);
    let _com = ComScope::new();
    let endpoint = render_endpoint().ok_or_else(|| anyhow::anyhow!("没有可用的扬声器"))?;
    // SAFETY: 对活动 COM 接口的写入；事件上下文为空表示不携带自定义通知上下文。
    unsafe {
        endpoint
            .SetMasterVolumeLevelScalar(level, std::ptr::null())
            .map_err(|error| anyhow::anyhow!("无法设置主音量: {error}"))?;
    }
    Ok(())
}

/* --------------------------------------------------------- 单个应用音量 */

#[must_use]
pub fn app_volume(app: &str) -> Slider {
    let query = normalize(app);
    if query.is_empty() {
        return Slider {
            value: 0.0,
            available: false,
            reason: "该应用未在播放",
        };
    }
    let _com = ComScope::new();
    match matching_sessions(&query).into_iter().next() {
        Some(session) => Slider {
            value: session.volume.clamp(0.0, 1.0),
            available: true,
            reason: "",
        },
        None => Slider {
            value: 0.0,
            available: false,
            reason: "该应用未在播放",
        },
    }
}

pub fn set_app_volume(app: &str, value: f32) -> anyhow::Result<()> {
    if !value.is_finite() {
        anyhow::bail!("音量不是有效数字");
    }
    let level = value.clamp(0.0, 1.0);
    let query = normalize(app);
    if query.is_empty() {
        anyhow::bail!("该应用未在播放");
    }
    let _com = ComScope::new();
    let keys: Vec<String> = matching_sessions(&query)
        .into_iter()
        .map(|session| session.key)
        .collect();
    if keys.is_empty() {
        anyhow::bail!("该应用未在播放");
    }
    let mut written = false;
    for key in &keys {
        if crate::audio_sessions::set_volume(key, level) {
            written = true;
        }
    }
    if !written {
        anyhow::bail!("无法设置该应用音量");
    }
    Ok(())
}

/* --------------------------------------------------------------- 静音 */

#[must_use]
pub fn mute() -> Toggle {
    let _com = ComScope::new();
    let Some(endpoint) = render_endpoint() else {
        return Toggle {
            on: false,
            available: false,
            reason: "没有可用的扬声器",
        };
    };
    // SAFETY: 对活动 COM 接口的标量读取。
    let muted = unsafe { endpoint.GetMute() }
        .map(|flag| flag.as_bool())
        .unwrap_or(false);
    Toggle {
        on: muted,
        available: true,
        reason: "",
    }
}

pub fn set_mute(on: bool) -> anyhow::Result<()> {
    let _com = ComScope::new();
    let endpoint = render_endpoint().ok_or_else(|| anyhow::anyhow!("没有可用的扬声器"))?;
    // SAFETY: 对活动 COM 接口的写入；事件上下文为空。
    unsafe {
        endpoint
            .SetMute(on, std::ptr::null())
            .map_err(|error| anyhow::anyhow!("无法设置静音: {error}"))?;
    }
    Ok(())
}

/* ----------------------------------------------------------- 输出设备 */

#[must_use]
pub fn output_devices() -> Devices {
    let _com = ComScope::new();
    let outputs = crate::audio_devices::outputs();
    if outputs.is_empty() {
        return Devices {
            names: Vec::new(),
            ids: Vec::new(),
            active: usize::MAX,
            available: false,
            reason: "没有可用的输出设备",
        };
    }
    let active = outputs
        .iter()
        .position(|device| device.default)
        .unwrap_or(usize::MAX);
    let (names, ids): (Vec<String>, Vec<String>) = outputs
        .into_iter()
        .map(|device| (device.name, device.id))
        .unzip();
    Devices {
        names,
        ids,
        active,
        available: true,
        reason: "",
    }
}

pub fn set_output_device(index: usize) -> anyhow::Result<()> {
    let _com = ComScope::new();
    let outputs = crate::audio_devices::outputs();
    let Some(device) = outputs.get(index) else {
        anyhow::bail!("输出设备序号超出范围");
    };
    if !crate::audio_devices::set_default(&device.id) {
        anyhow::bail!("无法切换输出设备");
    }
    Ok(())
}

/* --------------------------------------------------------------- 亮度 */

#[must_use]
pub fn brightness() -> Slider {
    let Some(display) = crate::brightness::Display::open() else {
        return Slider {
            value: 0.0,
            available: false,
            reason: "此显示器不支持调节",
        };
    };
    Slider {
        value: (f32::from(display.percent()) / 100.0).clamp(0.0, 1.0),
        available: true,
        reason: "",
    }
}

pub fn set_brightness(value: f32) -> anyhow::Result<()> {
    if !value.is_finite() {
        anyhow::bail!("亮度不是有效数字");
    }
    let percent = (value.clamp(0.0, 1.0) * 100.0).round() as u8;
    let mut display = crate::brightness::Display::open()
        .ok_or_else(|| anyhow::anyhow!("此显示器不支持调节"))?;
    display.set(percent);
    Ok(())
}

/* ------------------------------------------------- 四项系统级开关 */

#[must_use]
pub fn dark_mode() -> Toggle {
    Toggle {
        on: crate::darkmode::is_dark(),
        available: true,
        reason: "",
    }
}

pub fn set_dark_mode(on: bool) -> anyhow::Result<()> {
    crate::darkmode::set_dark(on)
}

#[must_use]
pub fn system_animation() -> Toggle {
    Toggle {
        on: crate::animation::enabled(),
        available: true,
        reason: "",
    }
}

pub fn set_system_animation(on: bool) -> anyhow::Result<()> {
    crate::animation::set_enabled(on)
}

#[must_use]
pub fn windows_transparency() -> Toggle {
    Toggle {
        on: crate::transparency::enabled(),
        available: true,
        reason: "",
    }
}

pub fn set_windows_transparency(on: bool) -> anyhow::Result<()> {
    crate::transparency::set_enabled(on)
}

#[must_use]
pub fn mic_mute() -> Toggle {
    let state = crate::mic::state();
    Toggle {
        on: state.muted,
        available: state.available,
        reason: state.reason,
    }
}

pub fn set_mic_mute(on: bool) -> anyhow::Result<()> {
    crate::mic::set_mute(on)
}

/* ---------------------------------------------------------------- 内部 */

/// 默认扬声器（eRender / eMultimedia）的音量接口，一次性获取。
fn render_endpoint() -> Option<IAudioEndpointVolume> {
    // SAFETY: COM 由调用方持有的 `ComScope` 初始化；接口在返回前释放。
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

/// 按应用名做不区分大小写的包含匹配（去掉 .exe 后缀再比）。
fn matching_sessions(query: &str) -> Vec<crate::audio_sessions::Session> {
    crate::audio_sessions::sessions()
        .into_iter()
        .filter(|session| session_matches(session, query))
        .collect()
}

fn session_matches(session: &crate::audio_sessions::Session, query: &str) -> bool {
    let name = normalize(&session.name);
    let exe = normalize(&exe_stem(&session.exe));
    (!name.is_empty() && name.contains(query)) || (!exe.is_empty() && exe.contains(query))
}

fn normalize(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_owned()
}

fn exe_stem(exe: &str) -> String {
    std::path::Path::new(exe)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 把 COM 初始化/反初始化限制在本次调用内。UI 线程通常已初始化为 STA：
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
