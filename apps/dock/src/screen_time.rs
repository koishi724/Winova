//! Event-driven application usage ("Screen Time") tracker.
//!
//! Strictly zero polling: elapsed seconds are accounted on `EVENT_SYSTEM_FOREGROUND`
//! / `HSHELL_WINDOWACTIVATED` switches, paused on `WTS_SESSION_LOCK` /
//! `PBT_APMSUSPEND`, and flushed to `%LOCALAPPDATA%\Winova\screen-time.json`
//! when enough delta accumulates or when paused/exiting.

use std::{
    collections::BTreeMap,
    fs,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use serde::{Deserialize, Serialize};
use windows::Win32::{
    Foundation::{CloseHandle, HWND},
    System::{
        SystemInformation::GetTickCount,
        Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetClassNameW, GetWindowTextW, GetWindowThreadProcessId},
    },
};
use windows::core::PWSTR;

const KEEP_DAYS: i64 = 7;
const FLUSH_SECS: u64 = 60;
/// Five minutes without keyboard/mouse input ends the active grace window.
const IDLE_LIMIT_SECS: u64 = 300;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct DayBucket {
    total_secs: u64,
    /// Time with the desktop / shell surfaces in front: counts toward
    /// `total_secs` and `hours`, never toward the Top Apps leaderboard.
    #[serde(default)]
    desktop_secs: u64,
    #[serde(default)]
    hours: Vec<u32>, // 24 entries when initialized
    #[serde(default)]
    apps: BTreeMap<String, AppRecord>,
}

impl DayBucket {
    fn ensure_hours(&mut self) {
        if self.hours.len() != 24 {
            self.hours.resize(24, 0);
        }
    }

    fn add_desktop_only(&mut self, hour: usize, secs: u64) {
        if secs == 0 {
            return;
        }
        self.ensure_hours();
        self.desktop_secs = self.desktop_secs.saturating_add(secs);
        self.total_secs = self.total_secs.saturating_add(secs);
        if let Some(slot) = self.hours.get_mut(hour.min(23)) {
            *slot = slot.saturating_add(secs.min(u32::MAX as u64) as u32);
        }
    }

    fn add(&mut self, hour: usize, app_key: &str, name: &str, exe: &str, secs: u64) {
        if secs == 0 {
            return;
        }
        self.ensure_hours();
        self.total_secs = self.total_secs.saturating_add(secs);
        if let Some(slot) = self.hours.get_mut(hour.min(23)) {
            *slot = slot.saturating_add(secs.min(u32::MAX as u64) as u32);
        }
        let rec = self.apps.entry(app_key.to_string()).or_insert_with(|| AppRecord {
            name: name.to_string(),
            exe: exe.to_string(),
            seconds: 0,
        });
        if !name.is_empty() && rec.name.is_empty() {
            rec.name = name.to_string();
        }
        if !exe.is_empty() && rec.exe.is_empty() {
            rec.exe = exe.to_string();
        }
        rec.seconds = rec.seconds.saturating_add(secs);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct AppRecord {
    name: String,
    #[serde(default)]
    exe: String,
    seconds: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    days: BTreeMap<String, DayBucket>,
}

struct ActiveSession {
    app_key: String,
    display_name: String,
    exe_path: String,
    started_at: Instant,
    started_date: String,
    started_hour: usize,
    is_desktop: bool,
    /// Latched once the 5-minute idle grace window has been harvested, so an
    /// unattended machine never accrues more seconds until real input returns.
    idle_latched: bool,
}

struct Tracker {
    store: Store,
    active: Option<ActiveSession>,
    paused: bool,
    dirty_secs: u64,
}

#[derive(Clone, Debug)]
pub struct AppUsageEntry {
    pub app_key: String,
    pub display_name: String,
    pub exe_path: String,
    pub seconds: u64,
}

#[derive(Clone, Debug)]
pub struct ScreenTimeSnapshot {
    pub today_secs: u64,
    pub yesterday_secs: u64,
    pub hourly_secs: [u32; 24],
    pub apps: Vec<AppUsageEntry>,
}

impl Default for ScreenTimeSnapshot {
    fn default() -> Self {
        Self {
            today_secs: 0,
            yesterday_secs: 0,
            hourly_secs: [0; 24],
            apps: Vec::new(),
        }
    }
}

static TRACKER: OnceLock<Mutex<Tracker>> = OnceLock::new();

fn tracker() -> &'static Mutex<Tracker> {
    TRACKER.get_or_init(|| {
        Mutex::new(Tracker {
            store: load_store(),
            active: None,
            paused: false,
            dirty_secs: 0,
        })
    })
}

fn state_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("screen-time.json"),
    )
}

fn load_store() -> Store {
    let mut store = state_path()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice::<Store>(&b).ok())
        .unwrap_or_default();
    normalize_store(&mut store);
    store
}

fn normalize_store(store: &mut Store) {
    // Prune any previously recorded system hosts / installers / gibberish exes,
    // while keeping the desktop-screen time in `desktop_secs` and `total_secs`.
    for bucket in store.days.values_mut() {
        bucket.apps.retain(|key, rec| {
            let exe = if rec.exe.is_empty() { key.as_str() } else { rec.exe.as_str() };
            !should_skip_app(&exe.to_lowercase(), "", &rec.name)
        });
        bucket.total_secs = bucket.desktop_secs.saturating_add(
            bucket.apps.values().map(|a| a.seconds).sum::<u64>(),
        );
        bucket.ensure_hours();
    }
}

fn idle_secs() -> u64 {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a valid writable LASTINPUTINFO with cbSize populated.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return 0;
    }
    // SAFETY: monotonic millisecond tick; wrapping_sub handles the 49-day wrap.
    let now = unsafe { GetTickCount() };
    u64::from(now.wrapping_sub(info.dwTime)) / 1000
}

/// Pure idle-aware accrual for one flush/snapshot tick.
///
/// * Active (`idle <= 300` or fullscreen media): accrues wall time since the
///   last tick; if returning from a latched idle stop, starts from the last
///   real input instant so the unattended gap is never credited.
/// * Crossing into idle (`idle > 300`): credits at most
///   `raw_elapsed - (idle - 300)` once (the active span plus the 5-minute grace)
///   and latches.
/// * Already latched: accrues nothing until real input resumes.
fn harvest_session(active: &mut ActiveSession, now: Instant, idle: u64, fullscreen: bool) -> u64 {
    if fullscreen || idle <= IDLE_LIMIT_SECS {
        if active.idle_latched {
            let last_input = now.checked_sub(Duration::from_secs(idle)).unwrap_or(now);
            active.started_at = active.started_at.max(last_input);
            active.idle_latched = false;
        }
        let secs = now.duration_since(active.started_at).as_secs();
        active.started_at = now;
        return secs;
    }
    if active.idle_latched {
        active.started_at = now;
        return 0;
    }
    let raw_elapsed = now.duration_since(active.started_at).as_secs();
    let credit = raw_elapsed.saturating_sub(idle.saturating_sub(IDLE_LIMIT_SECS));
    active.idle_latched = true;
    active.started_at = now;
    credit
}

fn is_desktop_window_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "WinovaDesktop"
            | "WinovaDesktopHit"
            | "WinovaWidget"
            | "WinovaWindow"
            | "WinovaLaunchpad"
            | "WinovaMenuBar"
            | "WinovaSearch"
            | "WinovaWallpaper"
    )
}

fn is_lock_screen_exe(exe_lower: &str) -> bool {
    let file = exe_lower.rsplit(['\\', '/']).next().unwrap_or(exe_lower);
    matches!(file, "lockapp.exe" | "logonui.exe")
}

fn save_store(store: &Store) {
    let Some(path) = state_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec_pretty(store) {
        if fs::write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn date_key(date: NaiveDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year(), date.month(), date.day())
}

fn today_and_hour() -> (String, usize) {
    let now = Local::now();
    (date_key(now.date_naive()), now.hour() as usize)
}

fn prune_days(store: &mut Store, today: NaiveDate) {
    let min_date = today - chrono::Duration::days(KEEP_DAYS - 1);
    let min_key = date_key(min_date);
    store.days.retain(|k, _| k.as_str() >= min_key.as_str());
}

/// Curated allowlist of Windows inbox utilities that live under `System32` /
/// `WindowsApps` yet ARE genuine user-facing apps worth tracking.
fn is_inbox_user_app(file: &str) -> bool {
    matches!(
        file,
        "notepad.exe"
            | "mspaint.exe"
            | "calc.exe"
            | "calculatorapp.exe"
            | "windowsterminal.exe"
            | "wt.exe"
            | "pwsh.exe"
            | "powershell.exe"
            | "cmd.exe"
            | "snippingtool.exe"
            | "screenclippinghost.exe"
            | "taskmgr.exe"
            | "winova-fileman.exe"
    )
}

/// Returns true if an exe stem looks like a random hash / temp installer name
/// (e.g. `unins000`, `is-4f8a2`, `7zs91ab`, `a9f3e201`, pure digits).
fn looks_like_gibberish(stem: &str) -> bool {
    let s = stem.trim();
    if s.len() < 2 {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("is-") || lower.starts_with("tmp") || lower.starts_with("unins") {
        return true;
    }
    let chars: Vec<char> = s.chars().collect();
    // Pure digits or hex-like 8+ char hash strings
    if chars.iter().all(|c| c.is_ascii_digit()) {
        return true;
    }
    if chars.len() >= 8 && chars.iter().all(|c| c.is_ascii_hexdigit() || *c == '-' || *c == '_') {
        let digits = chars.iter().filter(|c| c.is_ascii_digit()).count();
        if digits >= 3 {
            return true;
        }
    }
    // High ratio of digits/symbols in a short opaque binary name
    let alnum = chars.iter().filter(|c| c.is_alphanumeric()).count();
    let digits = chars.iter().filter(|c| c.is_ascii_digit()).count();
    if alnum == 0 || (digits * 2 > chars.len() && chars.len() >= 5) {
        return true;
    }
    false
}

fn should_skip_app(exe_lower: &str, class: &str, _title: &str) -> bool {
    if exe_lower.is_empty() {
        return true;
    }
    if matches!(
        class,
        "Progman"
            | "WorkerW"
            | "WinovaDesktop"
            | "WinovaWallpaper"
            | "Shell_TrayWnd"
            | "#32770"
            | "MsiDialogCloseClass"
            | "MsiDialogNoCloseClass"
            | "InnoSetupLdrWindow"
            | "TWizardForm"
    ) {
        return true;
    }
    let file = Path::new(exe_lower)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(exe_lower);
    let stem = Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file);

    if is_inbox_user_app(file) {
        return false;
    }

    // Block temp / installer / system infrastructure directories.
    if exe_lower.contains("\\appdata\\local\\temp\\")
        || exe_lower.contains("\\windows\\temp\\")
        || exe_lower.contains("\\windows\\installer\\")
        || exe_lower.contains("\\windows\\system32\\")
        || exe_lower.contains("\\windows\\syswow64\\")
        || exe_lower.contains("\\windows\\winsxs\\")
        || exe_lower.contains("\\windows\\systemapps\\")
        || exe_lower.contains("\\windows\\immersivecontrolpanel\\")
        || exe_lower.contains("\\$recycle.bin\\")
    {
        return true;
    }

    // Block exact shell/background hosts and helpers.
    if matches!(
        file,
        "winova.exe"
            | "winova-index.exe"
            | "winova-shellhost.exe"
            | "explorer.exe"
            | "lockapp.exe"
            | "logonui.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "startmenuexperiencehost.exe"
            | "shellexperiencehost.exe"
            | "shellhost.exe"
            | "applicationframehost.exe"
            | "textinputhost.exe"
            | "systemsettings.exe"
            | "pickerhost.exe"
            | "openwith.exe"
            | "consent.exe"
            | "msiexec.exe"
            | "dllhost.exe"
            | "rundll32.exe"
            | "svchost.exe"
            | "conhost.exe"
            | "dwm.exe"
            | "ctfmon.exe"
            | "sihost.exe"
            | "taskhostw.exe"
            | "runtimebroker.exe"
            | "msedgewebview2.exe"
            | "webview2.exe"
            | "wallpaper32.exe"
            | "wallpaper64.exe"
            | "wallpaperui.exe"
            | "i-menu.exe"
    ) {
        return true;
    }

    // Block installers, uninstallers, updaters, crash reporters, background services.
    for noise in [
        "setup",
        "install",
        "unins",
        "update",
        "updater",
        "upgrade",
        "crash",
        "helper",
        "daemon",
        "service",
        "broker",
        "webview",
        "vcredist",
        "dxsetup",
        "bootstrap",
        "elevate",
        "patcher",
    ] {
        if stem.contains(noise) {
            return true;
        }
    }

    // Skip gibberish / hash / auto-extracted exe names unless explicitly known.
    if curated_name(stem).is_none() && looks_like_gibberish(stem) {
        return true;
    }

    false
}

fn curated_name(stem_lower: &str) -> Option<&'static str> {
    Some(match stem_lower {
        "msedge" => "Microsoft Edge",
        "chrome" => "Google Chrome",
        "firefox" => "Firefox",
        "arc" => "Arc",
        "brave" => "Brave",
        "code" => "VS Code",
        "cursor" => "Cursor",
        "windsurf" => "Windsurf",
        "antigravity" => "Antigravity",
        "workbuddy" => "WorkBuddy",
        "devenv" => "Visual Studio",
        "idea64" => "IntelliJ IDEA",
        "pycharm64" => "PyCharm",
        "webstorm64" => "WebStorm",
        "rustrover64" => "RustRover",
        "clion64" => "CLion",
        "windowsterminal" | "wt" => "Terminal",
        "pwsh" | "powershell" => "PowerShell",
        "cmd" => "命令提示符",
        "qq" => "QQ",
        "wechat" | "weixin" => "微信",
        "feishu" | "lark" => "飞书",
        "dingtalk" => "钉钉",
        "discord" => "Discord",
        "telegram" => "Telegram",
        "steam" => "Steam",
        "vtube studio" | "vtubestudio" => "VTube Studio",
        "winova-fileman" => "寻访",
        "obsidian" => "Obsidian",
        "notion" => "Notion",
        "figma" => "Figma",
        "photoshop" => "Photoshop",
        "illustrator" => "Illustrator",
        "afterfx" => "After Effects",
        "adobe premiere pro" => "Premiere Pro",
        "blender" => "Blender",
        "ableton live" => "Ableton Live",
        "fl64" | "fl" => "FL Studio",
        "spotify" => "Spotify",
        "cloudmusic" => "网易云音乐",
        "qqmusic" => "QQ音乐",
        "bilibili" => "哔哩哔哩",
        "potplayermini64" | "potplayermini" => "PotPlayer",
        "vlc" => "VLC",
        "clash-verge" => "Clash Verge",
        "jianyingpro" => "剪映",
        "wps" => "WPS Office",
        "winword" => "Word",
        "excel" => "Excel",
        "powerpnt" => "PowerPoint",
        "notepad" => "记事本",
        "mspaint" => "画图",
        "calc" | "calculatorapp" => "计算器",
        "snippingtool" => "截图工具",
        "taskmgr" => "任务管理器",
        _ => return None,
    })
}

fn friendly_name(exe_path: &str, title: &str) -> String {
    let stem = Path::new(exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if !stem.is_empty() {
        let lower = stem.to_ascii_lowercase();
        if let Some(pretty) = curated_name(&lower) {
            return pretty.to_string();
        }
        if lower.starts_with("ableton live") {
            return "Ableton Live".to_string();
        }
        return title_case(stem);
    }
    let trimmed = title.trim();
    if trimmed.is_empty() {
        "未知应用".to_string()
    } else {
        trimmed.chars().take(24).collect()
    }
}

fn title_case(stem: &str) -> String {
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => stem.to_string(),
    }
}

fn window_exe_and_title(hwnd: HWND) -> Option<(String, String, String)> {
    if hwnd.0.is_null() {
        return None;
    }
    let mut cls_buf = [0u16; 128];
    let cls_len = unsafe { GetClassNameW(hwnd, &mut cls_buf) };
    let class = if cls_len > 0 {
        String::from_utf16_lossy(&cls_buf[..cls_len as usize])
    } else {
        String::new()
    };
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    let mut exe_path = String::new();
    unsafe {
        if let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            let mut buf = [0u16; 512];
            let mut size = buf.len() as u32;
            if QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok()
                && size > 0
            {
                exe_path = String::from_utf16_lossy(&buf[..size as usize]);
            }
            let _ = CloseHandle(proc_h);
        }
    }
    let mut title_buf = [0u16; 256];
    let title_len = unsafe { GetWindowTextW(hwnd, &mut title_buf) };
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
    } else {
        String::new()
    };
    Some((exe_path, class, title))
}

fn flush_active(t: &mut Tracker, force_save: bool) {
    let now_instant = Instant::now();
    let (now_date, now_hour) = today_and_hour();
    let idle = idle_secs();
    let fullscreen = crate::app::is_fullscreen_active();
    if let Some(mut active) = t.active.take() {
        let elapsed = if t.paused {
            active.started_at = now_instant;
            active.idle_latched = false;
            0
        } else {
            harvest_session(&mut active, now_instant, idle, fullscreen)
        };
        if elapsed > 0 && elapsed < 12 * 3600 {
            let bucket = t.store.days.entry(active.started_date.clone()).or_default();
            if active.is_desktop {
                bucket.add_desktop_only(active.started_hour, elapsed);
            } else {
                bucket.add(
                    active.started_hour,
                    &active.app_key,
                    &active.display_name,
                    &active.exe_path,
                    elapsed,
                );
            }
            t.dirty_secs = t.dirty_secs.saturating_add(elapsed);
        }
        if !t.paused {
            active.started_date = now_date;
            active.started_hour = now_hour;
            t.active = Some(active);
        }
    }
    if force_save || t.dirty_secs >= FLUSH_SECS {
        let today = Local::now().date_naive();
        prune_days(&mut t.store, today);
        save_store(&t.store);
        t.dirty_secs = 0;
    }
}

/// Called from `EVENT_SYSTEM_FOREGROUND` / `HSHELL_WINDOWACTIVATED`.
pub fn on_foreground(hwnd: HWND) {
    let Some((exe_path, class, title)) = window_exe_and_title(hwnd) else {
        return;
    };
    let exe_lower = exe_path.to_lowercase();
    let desktop_class = is_desktop_window_class(&class);
    let lock_screen = is_lock_screen_exe(&exe_lower);
    let skip = should_skip_app(&exe_lower, &class, &title);
    let Ok(mut t) = tracker().lock() else {
        return;
    };
    flush_active(&mut t, false);
    if t.paused || lock_screen {
        t.active = None;
        return;
    }
    if desktop_class {
        let (date, hour) = today_and_hour();
        t.active = Some(ActiveSession {
            app_key: "desktop".to_string(),
            display_name: "桌面".to_string(),
            exe_path: exe_lower,
            started_at: Instant::now(),
            started_date: date,
            started_hour: hour,
            is_desktop: true,
            idle_latched: false,
        });
        return;
    }
    if skip || exe_lower.is_empty() {
        // Background / installer / utility noise windows are ignored entirely
        // rather than polluting either the leaderboard or total usage time.
        t.active = None;
        return;
    }
    let name = friendly_name(&exe_path, &title);
    let (date, hour) = today_and_hour();
    t.active = Some(ActiveSession {
        app_key: exe_lower,
        display_name: name,
        exe_path,
        started_at: Instant::now(),
        started_date: date,
        started_hour: hour,
        is_desktop: false,
        idle_latched: false,
    });
}

/// Called on session lock, sleep/suspend, or shutdown.
pub fn on_session_pause() {
    let Ok(mut t) = tracker().lock() else {
        return;
    };
    t.paused = true;
    flush_active(&mut t, true);
    t.active = None;
}

/// Called on session unlock or resume from sleep.
pub fn on_session_resume() {
    let Ok(mut t) = tracker().lock() else {
        return;
    };
    t.paused = false;
}

/// Forces a synchronous flush to disk (called on shutdown).
pub fn flush_now() {
    let Ok(mut t) = tracker().lock() else {
        return;
    };
    flush_active(&mut t, true);
}

/// Returns today's screen-time summary, including live elapsed time for the
/// currently focused app.
pub fn snapshot() -> ScreenTimeSnapshot {
    let Ok(mut t) = tracker().lock() else {
        return ScreenTimeSnapshot::default();
    };
    flush_active(&mut t, false);
    let today = Local::now().date_naive();
    let yesterday = today - chrono::Duration::days(1);
    let today_key = date_key(today);
    let yesterday_key = date_key(yesterday);

    let yesterday_secs = t.store.days.get(&yesterday_key).map_or(0, |d| d.total_secs);
    let Some(bucket) = t.store.days.get(&today_key) else {
        return ScreenTimeSnapshot {
            yesterday_secs,
            ..Default::default()
        };
    };
    let mut hourly_secs = [0u32; 24];
    for (i, v) in bucket.hours.iter().take(24).enumerate() {
        hourly_secs[i] = *v;
    }
    let mut apps: Vec<AppUsageEntry> = bucket
        .apps
        .iter()
        .map(|(k, v)| AppUsageEntry {
            app_key: k.clone(),
            display_name: v.name.clone(),
            exe_path: v.exe.clone(),
            seconds: v.seconds,
        })
        .collect();
    apps.sort_by(|a, b| b.seconds.cmp(&a.seconds));
    ScreenTimeSnapshot {
        today_secs: bucket.total_secs,
        yesterday_secs,
        hourly_secs,
        apps,
    }
}

/// Formats seconds cleanly in Chinese (`3小时 42分`, `28分钟`, `<1分钟`).
pub fn format_duration(secs: u64) -> String {
    if secs < 60 {
        return "<1分钟".to_string();
    }
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    if hours > 0 {
        if mins == 0 {
            format!("{hours}小时")
        } else {
            format!("{hours}小时 {mins}分")
        }
    } else {
        format!("{mins}分钟")
    }
}

/// Short compact duration for app rows (`1h 18m`, `24m`, `1m`).
pub fn format_short(secs: u64) -> String {
    if secs < 60 {
        return "<1m".to_string();
    }
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    if hours > 0 {
        if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        }
    } else {
        format!("{mins}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_accumulates_and_sorts() {
        let mut day = DayBucket::default();
        day.add(9, "a.exe", "App A", "a.exe", 120);
        day.add(10, "b.exe", "App B", "b.exe", 3600);
        day.add(9, "a.exe", "App A", "a.exe", 60);
        assert_eq!(day.total_secs, 3780);
        assert_eq!(day.hours[9], 180);
        assert_eq!(day.hours[10], 3600);
        assert_eq!(day.apps["a.exe"].seconds, 180);
    }

    #[test]
    fn prune_keeps_last_seven_days() {
        let mut store = Store::default();
        let today = NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        store.days.insert("2026-12-20".into(), DayBucket::default());
        store.days.insert("2026-12-21".into(), DayBucket::default());
        store.days.insert("2026-12-27".into(), DayBucket::default());
        prune_days(&mut store, today);
        assert!(!store.days.contains_key("2026-12-20"));
        assert!(store.days.contains_key("2026-12-21"));
        assert!(store.days.contains_key("2026-12-27"));
    }

    #[test]
    fn filters_installers_system_hosts_and_gibberish() {
        assert!(should_skip_app(r"c:\windows\system32\applicationframehost.exe", "", ""));
        assert!(should_skip_app(r"c:\users\a\appdata\local\temp\is-4f8a2.tmp\setup.exe", "", ""));
        assert!(should_skip_app(r"c:\program files\foo\unins000.exe", "", ""));
        assert!(should_skip_app(r"d:\downloads\a9f3e201.exe", "", ""));
        assert!(should_skip_app(r"c:\program files\foo\foo_updater.exe", "", ""));
        assert!(!should_skip_app(r"d:\program files\tencent\qqnt\qq.exe", "", ""));
        assert!(!should_skip_app(r"c:\users\a\appdata\local\programs\antigravity\antigravity.exe", "", ""));
        assert!(!should_skip_app(r"c:\program files\workbuddy\workbuddy.exe", "", ""));
        assert!(!should_skip_app(r"c:\program files (x86)\microsoft\edge\application\msedge.exe", "", ""));
        assert!(!should_skip_app(r"c:\workspace\winova\target\release\winova-fileman.exe", "", ""));
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(30), "<1分钟");
        assert_eq!(format_duration(1200), "20分钟");
        assert_eq!(format_duration(7200), "2小时");
        assert_eq!(format_duration(3600 + 25 * 60), "1小时 25分");
        assert_eq!(format_short(3600 + 18 * 60), "1h 18m");
        assert_eq!(format_short(3600), "1h");
    }

    fn test_session(base: Instant, is_desktop: bool) -> ActiveSession {
        ActiveSession {
            app_key: if is_desktop { "desktop" } else { "app.exe" }.to_string(),
            display_name: if is_desktop { "桌面" } else { "App" }.to_string(),
            exe_path: String::new(),
            started_at: base,
            started_date: "2027-01-02".to_string(),
            started_hour: 9,
            is_desktop,
            idle_latched: false,
        }
    }

    #[test]
    fn desktop_session_counts_total_and_hours_not_leaderboard() {
        let mut day = DayBucket::default();
        day.add_desktop_only(9, 420);
        day.add(10, "app.exe", "App", "app.exe", 300);
        assert_eq!(day.desktop_secs, 420);
        assert_eq!(day.total_secs, 720);
        assert_eq!(day.hours[9], 420);
        assert_eq!(day.hours[10], 300);
        assert!(!day.apps.contains_key("desktop"));
        assert_eq!(day.apps.len(), 1, "only the real app enters apps / Top Apps");

        let base = Instant::now();
        let mut active = test_session(base, true);
        let mut store = Store::default();
        let credited = harvest_session(&mut active, base + Duration::from_secs(50), 10, false);
        let bucket = store.days.entry(active.started_date.clone()).or_default();
        if active.is_desktop {
            bucket.add_desktop_only(active.started_hour, credited);
        }
        assert_eq!(bucket.total_secs, 50);
        assert_eq!(bucket.hours[9], 50);
        assert!(bucket.apps.is_empty(), "desktop live session never enters apps");
    }

    #[test]
    fn idle_beyond_five_minutes_truncates_and_stays_paused() {
        let base = Instant::now();
        let mut active = test_session(base, false);
        let c1 = harvest_session(&mut active, base + Duration::from_secs(1000), 400, false);
        assert_eq!(c1, 900);
        assert_eq!(
            harvest_session(&mut active, base + Duration::from_secs(1600), 1000, false),
            0
        );
        assert_eq!(
            harvest_session(&mut active, base + Duration::from_secs(2200), 1600, false),
            0
        );
        assert_eq!(
            harvest_session(&mut active, base + Duration::from_secs(3060), 60, false),
            60
        );
        let mut fs_active = test_session(base, false);
        assert_eq!(
            harvest_session(&mut fs_active, base + Duration::from_secs(1200), 1200, true),
            1200
        );
    }

    #[test]
    fn load_store_normalization_preserves_desktop_secs() {
        let mut store = Store::default();
        let mut bucket = DayBucket {
            total_secs: 9999,
            desktop_secs: 800,
            ..Default::default()
        };
        bucket.ensure_hours();
        bucket.add(9, r"c:\apps\qq\qq.exe", "QQ", r"c:\apps\qq\qq.exe", 120);
        bucket.apps.insert(
            "setup.exe".into(),
            AppRecord { name: "Installer".into(), exe: "setup.exe".into(), seconds: 500 },
        );
        store.days.insert("2027-01-02".into(), bucket);

        normalize_store(&mut store);
        let out = &store.days["2027-01-02"];
        assert_eq!(out.desktop_secs, 800, "desktop_secs survives normalization");
        assert!(!out.apps.contains_key("setup.exe"), "installer noise pruned");
        assert_eq!(out.total_secs, 800 + 120, "total = desktop_secs + remaining app secs");

        let legacy: DayBucket = serde_json::from_str(r#"{"total_secs":123}"#).unwrap();
        assert_eq!(legacy.desktop_secs, 0);
        assert_eq!(legacy.total_secs, 123);
    }
}
