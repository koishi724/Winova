//! Winova settings: a separate process that exists only while its window is
//! open. It edits the configuration file and tells the dock to reload it.
//!
//! With `--update` it opens no window: the dock starts it that way once a
//! day, while the user is away, to install a newer version if there is one.
//! It exits as soon as it knows there is none.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod extensions;

use std::{
    env,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use muelle_config::{Config, Language, UpdateSource};
use muelle_shell::{autostart, ble_lock, dock_link, launcher, sound};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindowBuilder};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The dock owns the pinned and recent apps; this app never overwrites them
/// with a stale copy.
fn merged_with_disk(config: Config) -> Config {
    match muelle_config::load(&muelle_config::default_path()) {
        Ok(Some(disk)) => Config {
            pinned: disk.pinned,
            recent: disk.recent,
            taskbar_pins: disk.taskbar_pins,
            icon_plate_overrides: disk.icon_plate_overrides,
            ..config
        },
        _ => config,
    }
}

/// The dock is installed next to this app.
fn dock_exe() -> io::Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name("winova.exe"))
}

struct InitialSection(Mutex<Option<String>>);

fn parse_section_arg(args: &[String]) -> Option<String> {
    for pair in args.windows(2) {
        if pair[0] == "--section" {
            let id = pair[1].as_str();
            let normalized = match id {
                "smart" => Some("phone"),
                "dock" | "menubar" | "windows" | "sound" | "phone" | "ai" | "extensions"
                | "system" => Some(id),
                _ => None,
            };
            if let Some(target) = normalized {
                return Some(target.to_string());
            }
        }
    }
    None
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellModeStatus {
    /// `"replace"` when Winova is registered as the login shell, `"coexist"` otherwise.
    mode: String,
    explorer_running: bool,
}

#[tauri::command]
fn get_shell_mode() -> ShellModeStatus {
    let installed = dock_exe()
        .ok()
        .is_some_and(|p| muelle_shell::shell_startup::is_ours(&p.to_string_lossy()));
    let explorer_running = muelle_shell::shell_startup::explorer_running();
    ShellModeStatus {
        mode: if installed {
            "replace".to_owned()
        } else {
            "coexist".to_owned()
        },
        explorer_running,
    }
}

#[tauri::command]
async fn set_shell_mode(mode: String) -> Result<ShellModeStatus, String> {
    let arg = match mode.as_str() {
        "replace" => "--install-shell",
        "coexist" => "--restore-shell",
        _ => return Err("不支持的运行模式".into()),
    };
    let dock = dock_exe().map_err(|e| e.to_string())?;
    let status = tauri::async_runtime::spawn_blocking(move || {
        Command::new(&dock)
            .arg(arg)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("切换运行模式失败：{e}"))?;
    if !status.success() {
        return Err(format!("切换运行模式未成功（退出码 {:?}）", status.code()));
    }
    Ok(get_shell_mode())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OtpHelperInfo {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    url: String,
    #[serde(default)]
    apk_cached: bool,
    #[serde(default)]
    apk_file_name: String,
    #[serde(default)]
    sms_webhook_url: String,
}

/// Calls `winova-drop`'s loopback `POST /api/local/otp-helper` endpoint to
/// download/cache the open-source Android SMS forwarder APK and immediately
/// display the native QR setup card on screen.
#[tauri::command]
async fn trigger_otp_helper(port: u16) -> Result<OtpHelperInfo, String> {
    if port < 1024 {
        return Err("端口无效".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(35))
            .build()
            .map_err(|e| format!("初始化请求失败：{e}"))?;
        let url = format!("http://127.0.0.1:{port}/api/local/otp-helper");
        let resp = client
            .post(&url)
            .header("Content-Type", "application/json")
            .body("{}")
            .send()
            .map_err(|_| "请先开启「局域网闪传与验证码接收」开关".to_owned())?;
        if !resp.status().is_success() {
            return Err(format!("本地服务返回异常：HTTP {}", resp.status()));
        }
        resp.json::<OtpHelperInfo>()
            .map_err(|e| format!("解析响应失败：{e}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn get_initial_section(state: State<'_, InitialSection>) -> Option<String> {
    state.0.lock().ok().and_then(|slot| slot.clone())
}

#[tauri::command]
fn get_config() -> Config {
    muelle_config::load(&muelle_config::default_path())
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// The defaults live in `muelle-config`; the window asks for them to reset.
#[tauri::command]
fn default_config() -> Config {
    Config::default()
}

#[tauri::command]
fn set_config(config: Config) -> Result<Config, String> {
    let config = merged_with_disk(config.sanitized());
    muelle_config::save(&muelle_config::default_path(), &config)
        .map_err(|error| error.to_string())?;
    dock_link::notify_config_changed();
    Ok(config)
}

#[tauri::command]
fn get_autostart() -> bool {
    autostart::is_enabled()
}

#[tauri::command]
fn set_autostart(enabled: bool) -> Result<(), String> {
    let dock = dock_exe().map_err(|error| error.to_string())?;
    let target = enabled.then(|| dock.to_string_lossy().into_owned());
    autostart::set(target.as_deref()).map_err(|error| error.to_string())
}

const GITHUB_OWNER: &str = "koishi724";
const GITHUB_REPO: &str = "Winova";
const RELEASES: &str = "https://github.com/koishi724/Winova/releases/";
const GITHUB_API_LATEST: &str = "https://api.github.com/repos/koishi724/Winova/releases/latest";
const GITHUB_LATEST_MANIFEST: &str =
    "https://github.com/koishi724/Winova/releases/latest/download/latest.json";
const CHINA_MIRROR_PREFIXES: &[&str] = &["https://gh-proxy.com/", "https://ghfast.top/"];

#[derive(Clone, Debug)]
struct PendingRelease {
    version: String,
    notes_url: Option<String>,
    changelog: String,
    published_at: Option<String>,
    direct_download_url: String,
}

/// The update found by the last check, kept until the user installs it.
#[derive(Default)]
struct PendingUpdate(Mutex<Option<PendingRelease>>);

/// What the window shows about an available update.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateInfo {
    version: String,
    /// The release page, when the manifest points at one.
    notes: Option<String>,
    /// Markdown release notes shown directly inside the Settings update panel.
    changelog: String,
    /// Optional ISO-8601 publish date/time.
    published_at: Option<String>,
}

/// Download progress, sent to the window as `update-progress`.
#[derive(Clone, Serialize)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split('-').next()?;
    let mut parts = core.split('.');
    let maj = parts.next()?.parse().ok()?;
    let min = parts.next()?.parse().ok()?;
    let pat = parts.next().unwrap_or("0").parse().ok()?;
    Some((maj, min, pat))
}

fn is_newer_version(remote: &str, current: &str) -> bool {
    match (parse_semver(remote), parse_semver(current)) {
        (Some(r), Some(c)) => r > c,
        _ => false,
    }
}

fn prefers_china_mirror(config: &Config) -> bool {
    match config.update_source {
        UpdateSource::Mirror => true,
        UpdateSource::Github => false,
        UpdateSource::Auto => {
            if config.language == Language::Zh {
                return true;
            }
            // Also detect Simplified Chinese / PRC system locale when language == Auto.
            if config.language == Language::Auto {
                if let Ok(lang) = env::var("LANG")
                    && lang.to_ascii_lowercase().starts_with("zh")
                {
                    return true;
                }
                // Check Windows UTC+8 bias via powershell-free std/OS: default to China mirror on zh UI systems.
                let sys_zh = muelle_shell::system::system_is_zh_cn();
                if sys_zh {
                    return true;
                }
            }
            false
        }
    }
}

fn build_download_candidates(direct_url: &str, source: UpdateSource, prefer_mirror: bool) -> Vec<String> {
    let mut urls = Vec::new();
    match source {
        UpdateSource::Github => {
            urls.push(direct_url.to_owned());
        }
        UpdateSource::Mirror => {
            for prefix in CHINA_MIRROR_PREFIXES {
                urls.push(format!("{prefix}{direct_url}"));
            }
            urls.push(direct_url.to_owned());
        }
        UpdateSource::Auto => {
            if prefer_mirror {
                for prefix in CHINA_MIRROR_PREFIXES {
                    urls.push(format!("{prefix}{direct_url}"));
                }
                urls.push(direct_url.to_owned());
            } else {
                urls.push(direct_url.to_owned());
                for prefix in CHINA_MIRROR_PREFIXES {
                    urls.push(format!("{prefix}{direct_url}"));
                }
            }
        }
    }
    urls
}

fn fetch_latest_release(config: &Config) -> Result<Option<PendingRelease>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent(format!("Winova/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败：{e}"))?;

    let prefer_mirror = prefers_china_mirror(config);
    let current = env!("CARGO_PKG_VERSION");

    // 1. Try mirrored `latest.json` first when China mirror is preferred (zero GitHub API rate limit & fast in China).
    if prefer_mirror {
        for prefix in CHINA_MIRROR_PREFIXES {
            let url = format!("{prefix}{GITHUB_LATEST_MANIFEST}");
            if let Ok(resp) = client.get(&url).send()
                && resp.status().is_success()
                && let Ok(body) = resp.json::<serde_json::Value>()
                && let Some(rel) = parse_latest_json(&body)
            {
                return Ok(is_newer_version(&rel.version, current).then_some(rel));
            }
        }
    }

    // 2. Query GitHub Releases API (`https://api.github.com/repos/koishi724/Winova/releases/latest`).
    match client
        .get(GITHUB_API_LATEST)
        .header("Accept", "application/vnd.github+json")
        .send()
    {
        Ok(resp) if resp.status().is_success() => {
            let body: serde_json::Value = resp
                .json()
                .map_err(|e| format!("解析 GitHub Release 响应失败：{e}"))?;
            if let Some(rel) = parse_github_release_api(&body) {
                return Ok(is_newer_version(&rel.version, current).then_some(rel));
            }
            Ok(None)
        }
        Ok(resp) if resp.status().as_u16() == 404 => {
            // Repository has no published Release yet: treat as already up to date.
            Ok(None)
        }
        Ok(resp) => {
            // Fallback to direct `latest.json` if API rate-limited.
            if let Ok(r2) = client.get(GITHUB_LATEST_MANIFEST).send()
                && r2.status().is_success()
                && let Ok(body) = r2.json::<serde_json::Value>()
                && let Some(rel) = parse_latest_json(&body)
            {
                return Ok(is_newer_version(&rel.version, current).then_some(rel));
            }
            Err(format!("检查更新失败：HTTP {}", resp.status()))
        }
        Err(err) => {
            // If direct GitHub failed while in Auto (non-China) mode, also try mirrors as fallback.
            if config.update_source == UpdateSource::Auto && !prefer_mirror {
                for prefix in CHINA_MIRROR_PREFIXES {
                    let url = format!("{prefix}{GITHUB_LATEST_MANIFEST}");
                    if let Ok(resp) = client.get(&url).send()
                        && resp.status().is_success()
                        && let Ok(body) = resp.json::<serde_json::Value>()
                        && let Some(rel) = parse_latest_json(&body)
                    {
                        return Ok(is_newer_version(&rel.version, current).then_some(rel));
                    }
                }
            }
            Err(format!("连接更新源失败：{err}"))
        }
    }
}

fn parse_latest_json(body: &serde_json::Value) -> Option<PendingRelease> {
    let version = body.get("version")?.as_str()?.trim().trim_start_matches('v').to_owned();
    let direct_download_url = body
        .get("url")
        .or_else(|| body.get("downloadUrl"))
        .and_then(|v| v.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/v{version}/Winova-{version}-x64-setup.exe"
            )
        });
    let notes_url = body
        .get("notes")
        .and_then(|v| v.as_str())
        .filter(|u| is_release_page(u))
        .map(str::to_owned)
        .or_else(|| Some(format!("{RELEASES}tag/v{version}")));
    let changelog = body
        .get("changelog")
        .or_else(|| body.get("body"))
        .or_else(|| body.get("releaseNotes"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    let published_at = body
        .get("publishedAt")
        .or_else(|| body.get("published_at"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    Some(PendingRelease {
        version,
        notes_url,
        changelog,
        published_at,
        direct_download_url,
    })
}

fn parse_github_release_api(body: &serde_json::Value) -> Option<PendingRelease> {
    let tag = body.get("tag_name")?.as_str()?;
    let version = tag.trim().trim_start_matches(['v', 'V']).to_owned();
    let notes_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|u| is_release_page(u))
        .map(str::to_owned)
        .or_else(|| Some(format!("{RELEASES}tag/{tag}")));
    let changelog = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_owned();
    let published_at = body
        .get("published_at")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let asset_url = body
        .get("assets")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|item| {
                let name = item.get("name")?.as_str()?;
                if name.to_ascii_lowercase().ends_with("-setup.exe")
                    || name.to_ascii_lowercase().ends_with(".exe")
                {
                    item.get("browser_download_url")
                        .and_then(|u| u.as_str())
                        .map(str::to_owned)
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| {
            format!(
                "https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/Winova-{version}-x64-setup.exe"
            )
        });
    Some(PendingRelease {
        version,
        notes_url,
        changelog,
        published_at,
        direct_download_url: asset_url,
    })
}

/// Checks `github.com/koishi724/Winova` Releases (with automatic China mirror
/// acceleration or manual source choice). Only runs while Settings is open.
#[tauri::command]
async fn check_update(
    _app: tauri::AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<UpdateInfo>, String> {
    let config = get_config();
    let found = tauri::async_runtime::spawn_blocking(move || fetch_latest_release(&config))
        .await
        .map_err(|e| e.to_string())??;
    let info = found.as_ref().map(|rel| UpdateInfo {
        version: rel.version.clone(),
        notes: rel.notes_url.clone(),
        changelog: rel.changelog.clone(),
        published_at: rel.published_at.clone(),
    });
    *pending.0.lock().map_err(|error| error.to_string())? = found;
    Ok(info)
}

/// Only links pointing to our repository's Releases page may be opened.
fn is_release_page(url: &str) -> bool {
    url.starts_with(RELEASES) && !url.contains(char::is_whitespace)
}

#[tauri::command]
fn open_release_notes(url: String) -> Result<(), String> {
    if !is_release_page(&url) {
        return Err("enlace no permitido".into());
    }
    launcher::open(&url).map_err(|error| error.to_string())
}

/// Opens the local `winova-drop` web page in the default browser (loopback only).
#[tauri::command]
fn open_local_drop(port: u16) -> Result<(), String> {
    if port < 1024 {
        return Err("puerto no permitido".into());
    }
    let url = format!("http://127.0.0.1:{port}/drop");
    launcher::open(&url).map_err(|error| error.to_string())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QrInfo {
    #[serde(alias = "dropUrl", default)]
    url: String,
    #[serde(default)]
    lan_ip: String,
    #[serde(default)]
    sms_webhook_url: String,
    #[serde(default)]
    call_webhook_url: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    qr_svg: String,
}

/// Fetches the live pairing URL + inline SVG QR directly from `winova-drop`
/// over loopback so the user can scan without ever launching a browser.
#[tauri::command]
async fn get_qr_info(port: u16) -> Result<QrInfo, String> {
    if port < 1024 {
        return Err("puerto inválido".into());
    }
    tauri::async_runtime::spawn_blocking(move || fetch_local_qr_info(port))
        .await
        .map_err(|e| e.to_string())?
}

fn fetch_local_qr_info(port: u16) -> Result<QrInfo, String> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800))
        .map_err(|e| format!("winova-drop 未运行 ({e})"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1200)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
    let req = format!(
        "GET /api/local/qr-info HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    let _ = stream.read_to_end(&mut buf);
    let raw = String::from_utf8_lossy(&buf);
    let Some((_, body)) = raw.split_once("\r\n\r\n") else {
        return Err("respuesta HTTP inválida".into());
    };
    serde_json::from_str::<QrInfo>(body.trim()).map_err(|e| e.to_string())
}

/// Scans nearby Bluetooth LE advertisements for 3.5 seconds so the user can
/// pick their phone/watch for proximity auto-lock.
#[tauri::command]
async fn scan_ble_devices() -> Result<Vec<ble_lock::BleDevice>, String> {
    tauri::async_runtime::spawn_blocking(|| ble_lock::scan_nearby(3500))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn preview_ringtone(preset: String, custom_path: String, volume: u8) {
    let custom = if preset == "custom" {
        custom_path.as_str()
    } else {
        ""
    };
    sound::preview_ringtone(&preset, custom, volume);
}

#[tauri::command]
fn stop_ringtone() {
    sound::stop_ringtone();
}

/// Native Win32 file picker for custom `.wav` / `.mp3` ringtones.
#[tauri::command]
async fn pick_audio_file() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(open_audio_file_dialog)
        .await
        .map_err(|e| e.to_string())
}

fn open_audio_file_dialog() -> Option<String> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct OpenFileNameW {
        lStructSize: u32,
        hwndOwner: isize,
        hInstance: isize,
        lpstrFilter: *const u16,
        lpstrCustomFilter: *mut u16,
        nMaxCustFilter: u32,
        nFilterIndex: u32,
        lpstrFile: *mut u16,
        nMaxFile: u32,
        lpstrFileTitle: *mut u16,
        nMaxFileTitle: u32,
        lpstrInitialDir: *const u16,
        lpstrTitle: *const u16,
        Flags: u32,
        nFileOffset: u16,
        nFileExtension: u16,
        lpstrDefExt: *const u16,
        lCustData: isize,
        lpfnHook: isize,
        lpTemplateName: *const u16,
        pvReserved: *mut core::ffi::c_void,
        dwReserved: u32,
        FlagsEx: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    let filter: Vec<u16> = "Audio (*.wav;*.mp3)\0*.wav;*.mp3\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "选择来电铃声 / Select Ringtone\0".encode_utf16().collect();
    let mut file_buf = vec![0u16; 4096];

    let mut ofn = OpenFileNameW {
        lStructSize: std::mem::size_of::<OpenFileNameW>() as u32,
        hwndOwner: 0,
        hInstance: 0,
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: std::ptr::null(),
        lpstrTitle: title.as_ptr(),
        // OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR
        Flags: 0x0000_1808,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: std::ptr::null(),
        lCustData: 0,
        lpfnHook: 0,
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };

    // SAFETY: Properly sized OPENFILENAMEW with valid UTF-16 buffers.
    let ok = unsafe { GetOpenFileNameW(&raw mut ofn) } != 0;
    if !ok {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..len]);
    if path.trim().is_empty() {
        None
    } else {
        Some(path)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairedBtDevice {
    address: u64,
    address_hex: String,
    name: String,
    connected: bool,
    has_hfp: bool,
    has_map: bool,
    has_pbap: bool,
    has_ble: bool,
    has_ancs: bool,
}

fn bt_exe() -> io::Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name("winova-bt.exe"))
}

/// Lists system-paired Bluetooth devices and their supported phone profiles
/// (HFP / MAP / PBAP / BLE / ANCS) by invoking sibling `winova-bt.exe --list-devices`.
#[tauri::command]
async fn list_paired_bt_devices() -> Result<Vec<PairedBtDevice>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let exe = bt_exe().map_err(|e| e.to_string())?;
        let out = Command::new(&exe)
            .arg("--list-devices")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("无法启动 winova-bt.exe: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            return Err(if err.is_empty() {
                format!("winova-bt --list-devices 失败 ({})", out.status)
            } else {
                err
            });
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str::<Vec<PairedBtDevice>>(stdout.trim()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookStatus {
    tool: String,
    detected: bool,
    installed: bool,
    config_path: String,
}

fn run_dock_hook_cli(args: &[&str]) -> Result<Vec<HookStatus>, String> {
    let exe = dock_exe().map_err(|e| e.to_string())?;
    let out = Command::new(&exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("winova {:?} failed ({})", args, out.status)
        } else {
            err
        });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<Vec<HookStatus>>(stdout.trim()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_agent_hook_statuses() -> Result<Vec<HookStatus>, String> {
    tauri::async_runtime::spawn_blocking(|| run_dock_hook_cli(&["--hook-status"]))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_agent_hook(tool: String) -> Result<Vec<HookStatus>, String> {
    tauri::async_runtime::spawn_blocking(move || run_dock_hook_cli(&["--hook-install", &tool]))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn uninstall_agent_hook(tool: String) -> Result<Vec<HookStatus>, String> {
    tauri::async_runtime::spawn_blocking(move || run_dock_hook_cli(&["--hook-uninstall", &tool]))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContentSearchStatus {
    running: bool,
    indexed: u64,
    scanning: bool,
}

#[tauri::command]
async fn get_content_search_status() -> ContentSearchStatus {
    tauri::async_runtime::spawn_blocking(|| {
        let st = muelle_shell::content_client::status();
        ContentSearchStatus {
            running: st.running,
            indexed: st.indexed,
            scanning: st.scanning,
        }
    })
    .await
    .unwrap_or(ContentSearchStatus {
        running: false,
        indexed: 0,
        scanning: false,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpClientStatus {
    client: String,
    config_path: String,
    exists: bool,
    configured: bool,
}

fn mcp_exe() -> io::Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name("winova-mcp.exe"))
}

fn run_mcp_cli(args: &[&str]) -> Result<serde_json::Value, String> {
    let exe = mcp_exe().map_err(|e| e.to_string())?;
    let out = Command::new(&exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法启动 winova-mcp.exe: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() {
            format!("winova-mcp {:?} failed ({})", args, out.status)
        } else {
            err
        });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str::<serde_json::Value>(stdout.trim()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn get_mcp_client_statuses() -> Result<Vec<McpClientStatus>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let v = run_mcp_cli(&["--status"])?;
        serde_json::from_value::<Vec<McpClientStatus>>(v).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_mcp_client(client: String) -> Result<Vec<McpClientStatus>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let res = run_mcp_cli(&["--install-client", &client])?;
        if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
            return Err(err.to_owned());
        }
        let v = run_mcp_cli(&["--status"])?;
        serde_json::from_value::<Vec<McpClientStatus>>(v).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn uninstall_mcp_client(client: String) -> Result<Vec<McpClientStatus>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let res = run_mcp_cli(&["--uninstall-client", &client])?;
        if let Some(err) = res.get("error").and_then(|v| v.as_str()) {
            return Err(err.to_owned());
        }
        let v = run_mcp_cli(&["--status"])?;
        serde_json::from_value::<Vec<McpClientStatus>>(v).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Downloads the signed installer and runs it; the installer stops the dock,
/// replaces both apps and starts the dock again. This process exits.
#[tauri::command]
async fn install_update(
    app: tauri::AppHandle,
    pending: State<'_, PendingUpdate>,
) -> Result<(), String> {
    let release = pending
        .0
        .lock()
        .map_err(|error| error.to_string())?
        .clone()
        .ok_or("当前没有待安装的更新")?;
    let config = get_config();
    let prefer_mirror = prefers_china_mirror(&config);
    let candidates = build_download_candidates(
        &release.direct_download_url,
        config.update_source,
        prefer_mirror,
    );
    let version = release.version.clone();
    let handle = app.clone();

    let installer_path = tauri::async_runtime::spawn_blocking(move || -> Result<PathBuf, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(300))
            .user_agent(format!("Winova/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("初始化下载客户端失败：{e}"))?;

        let dest = env::temp_dir().join(format!("Winova-{version}-x64-setup.exe"));
        let mut last_err = String::from("无可用下载源");

        for url in candidates {
            let mut resp = match client.get(&url).send() {
                Ok(r) if r.status().is_success() => r,
                Ok(r) => {
                    last_err = format!("{url} 返回 HTTP {}", r.status());
                    continue;
                }
                Err(e) => {
                    last_err = format!("{url} 连接失败：{e}");
                    continue;
                }
            };

            let total = resp.content_length();
            let mut file = std::fs::File::create(&dest)
                .map_err(|e| format!("创建临时安装包失败：{e}"))?;
            let mut downloaded = 0u64;
            let mut buf = [0u8; 32 * 1024];
            let mut header = [0u8; 2];
            let mut got_header = false;
            let mut ok_stream = true;

            loop {
                match resp.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !got_header && n >= 2 {
                            header.copy_from_slice(&buf[..2]);
                            got_header = true;
                            // Reject HTML error pages returned by a misbehaving mirror.
                            if &header != b"MZ" {
                                last_err = format!("{url} 返回内容不是有效的 Windows 安装程序");
                                ok_stream = false;
                                break;
                            }
                        }
                        if file.write_all(&buf[..n]).is_err() {
                            last_err = "写入磁盘失败".to_owned();
                            ok_stream = false;
                            break;
                        }
                        downloaded += n as u64;
                        let _ = handle.emit("update-progress", Progress { downloaded, total });
                    }
                    Err(e) => {
                        last_err = format!("下载中断：{e}");
                        ok_stream = false;
                        break;
                    }
                }
            }

            if ok_stream && got_header && downloaded > 65_536 {
                return Ok(dest);
            }
            let _ = std::fs::remove_file(&dest);
        }

        Err(format!("所有更新源均下载失败：{last_err}"))
    })
    .await
    .map_err(|e| e.to_string())??;

    // Launch the downloaded Winova Setup installer (triggers UAC elevation cleanly).
    launcher::open(&installer_path.to_string_lossy()).map_err(|e| e.to_string())?;
    Ok(())
}

/// The argument the dock starts this app with for a background update.
const UPDATE_ARG: &str = "--update";

/// Checks for a newer version in the background when enabled.
async fn update_in_background(app: AppHandle) {
    let config = get_config();
    if config.check_updates && config.auto_update {
        let _ = tauri::async_runtime::spawn_blocking(move || fetch_latest_release(&config)).await;
    }
    if app.get_webview_window("main").is_none() {
        app.exit(0);
    }
}

/// Applies Windows 11 native DWM rounded corners (`DWMWCP_ROUND`) so the
/// frameless Settings window gets a single crisp OS-level corner clip with no
/// CSS double-corner overlap and full DirectWrite subpixel font rendering.
fn apply_native_rounded_corners(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "dwmapi")]
        unsafe extern "system" {
            fn DwmSetWindowAttribute(
                hwnd: *mut core::ffi::c_void,
                dw_attribute: u32,
                pv_attribute: *const core::ffi::c_void,
                cb_attribute: u32,
            ) -> i32;
        }
        const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
        const DWMWCP_ROUND: u32 = 2;
        if let Ok(hwnd) = window.hwnd() {
            let pref = DWMWCP_ROUND;
            // SAFETY: Valid live HWND from Tauri window and valid u32 pointer.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd.0 as *mut core::ffi::c_void,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    (&raw const pref).cast(),
                    core::mem::size_of::<u32>() as u32,
                );
            }
        }
    }
}

/// Sizes the settings window to a fixed comfortable proportion of the active
/// monitor (`60% × 76%` of logical screen area) so it scales naturally across
/// 1080p, 2K, and 4K displays instead of feeling cramped on large monitors.
fn fit_adaptive_bounds(window: &tauri::WebviewWindow) {
    apply_native_rounded_corners(window);
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let scale = m.scale_factor().max(1.0);
        let log_w = m.size().width as f64 / scale;
        let log_h = m.size().height as f64 / scale;
        let target_w = (log_w * 0.60).clamp(840.0, 1360.0).round();
        let target_h = (log_h * 0.76).clamp(600.0, 940.0).round();
        let _ = window.set_size(tauri::LogicalSize::new(target_w, target_h));
        let _ = window.center();
    }
}

/// Reveals the pre-sized, already-painted Settings window from the frontend
/// after React commits its first frame, eliminating the white/black startup flash.
#[tauri::command]
fn reveal_window(window: tauri::WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

/// Opens the Settings window, or brings it forward if it is open.
fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let Some(config) = app.config().app.windows.first() else {
        return;
    };
    match WebviewWindowBuilder::from_config(app, config).and_then(|window| window.build()) {
        Ok(window) => {
            // Apply native DWM corners and adaptive size while still hidden so
            // the user never sees a white box shrink or flash black edges.
            fit_adaptive_bounds(&window);
            // Safety fallback in case the WebView takes unexpectedly long.
            let fallback = window.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(650));
                if fallback.is_visible().ok() == Some(false) {
                    let _ = fallback.show();
                    let _ = fallback.set_focus();
                }
            });
        }
        Err(error) => {
            eprintln!("winova-settings: {error}");
        }
    }
}

fn main() {
    muelle_config::migrate_legacy_folder();
    let background = env::args().any(|arg| arg == UPDATE_ARG);
    let initial_section = parse_section_arg(&env::args().collect::<Vec<_>>());
    // The Start menu entry opens this app: it also brings back a dock the user quit.
    if !background
        && !dock_link::is_running()
        && let Err(error) = dock_exe().and_then(|dock| Command::new(dock).spawn())
    {
        eprintln!("winova-settings: no se pudo abrir el dock: {error}");
    }
    let result = tauri::Builder::default()
        // First, so a second launch exits before doing anything else.
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            // The open window checks for updates itself; a background update
            // started meanwhile has nothing to do.
            if !args.iter().any(|arg| arg == UPDATE_ARG) {
                let section = parse_section_arg(&args);
                if let Some(id) = &section
                    && let Some(state) = app.try_state::<InitialSection>()
                    && let Ok(mut slot) = state.0.lock()
                {
                    *slot = Some(id.clone());
                }
                show_window(app);
                if let Some(id) = section {
                    let _ = app.emit("navigate-section", id);
                }
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(PendingUpdate::default())
        .manage(InitialSection(Mutex::new(initial_section)))
        .setup(move |app| {
            if background {
                tauri::async_runtime::spawn(update_in_background(app.handle().clone()));
            } else {
                show_window(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_initial_section,
            reveal_window,
            get_config,
            default_config,
            set_config,
            get_autostart,
            set_autostart,
            check_update,
            install_update,
            open_release_notes,
            open_local_drop,
            get_qr_info,
            scan_ble_devices,
            preview_ringtone,
            stop_ringtone,
            pick_audio_file,
            get_agent_hook_statuses,
            install_agent_hook,
            uninstall_agent_hook,
            list_paired_bt_devices,
            get_shell_mode,
            set_shell_mode,
            trigger_otp_helper,
            get_content_search_status,
            get_mcp_client_statuses,
            install_mcp_client,
            uninstall_mcp_client,
            extensions::list_installed_extensions,
            extensions::set_extension_enabled,
            extensions::set_extension_dev_watch,
            extensions::uninstall_extension,
            extensions::import_local_extension,
            extensions::save_extension_preview,
            extensions::pick_preview_background
        ])
        .run(tauri::generate_context!());
    if let Err(error) = result {
        eprintln!("winova-settings: {error}");
    }
}

#[cfg(test)]
mod updater_tests {
    use super::{build_download_candidates, is_newer_version, parse_semver};
    use muelle_config::UpdateSource;

    #[test]
    fn compares_semver_versions_correctly() {
        assert_eq!(parse_semver("v0.2.0"), Some((0, 2, 0)));
        assert!(is_newer_version("v0.2.0", "0.1.9"));
        assert!(is_newer_version("0.1.10", "0.1.9"));
        assert!(!is_newer_version("0.1.9", "0.1.9"));
        assert!(!is_newer_version("0.1.8", "0.1.9"));
    }

    #[test]
    fn orders_mirror_and_direct_download_candidates_by_source() {
        let direct = "https://github.com/koishi724/Winova/releases/download/v0.2.0/Winova-0.2.0-x64-setup.exe";
        let gh = build_download_candidates(direct, UpdateSource::Github, true);
        assert_eq!(gh, vec![direct.to_owned()]);

        let mirror = build_download_candidates(direct, UpdateSource::Mirror, false);
        assert!(mirror[0].starts_with("https://gh-proxy.com/"));
        assert_eq!(mirror.last().map(String::as_str), Some(direct));

        let auto_cn = build_download_candidates(direct, UpdateSource::Auto, true);
        assert!(auto_cn[0].starts_with("https://gh-proxy.com/"));
        assert_eq!(auto_cn.last().map(String::as_str), Some(direct));

        let auto_global = build_download_candidates(direct, UpdateSource::Auto, false);
        assert_eq!(auto_global[0], direct);
    }
}
