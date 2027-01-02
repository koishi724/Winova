//! The apps a launcher can start: Start Menu shortcuts, registered desktop
//! programs, and packaged apps listed in `shell:AppsFolder`.
//!
//! This only lists names and identities. Icons are resolved later, away from
//! the UI thread, through `icon_cache`.

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    fs,
    mem::size_of,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::HWND,
        Storage::EnhancedStorage::PKEY_Link_TargetParsingPath,
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_AppsFolder, IEnumIDList, IShellFolder, IShellItem, IShellItem2,
            KF_FLAG_DEFAULT, SHBindToObject, SHCONTF_FOLDERS, SHCONTF_INCLUDEHIDDEN,
            SHCONTF_NONFOLDERS, SHCreateItemWithParent, SHGetKnownFolderIDList,
            SHGetKnownFolderPath, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY,
            SIGDN_PARENTRELATIVEPARSING,
        },
    },
    core::{GUID, Interface, PWSTR},
};

/// One launchable app. `id` is either a file path or
/// `shell:AppsFolder\<AppUserModelID>`, both accepted by the shell and by the
/// icon cache.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
struct AppList {
    apps: Vec<AppEntry>,
}

/// An app the user removed from the grid with the right-click menu. The name
/// is kept so the launcher can say what is hidden without rescanning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenApp {
    pub id: String,
    pub name: String,
}

static HIDDEN_CACHE: Mutex<Option<Vec<HiddenApp>>> = Mutex::new(None);

fn hidden_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("hidden-apps.json"),
    )
}

fn read_hidden() -> Vec<HiddenApp> {
    if let Ok(guard) = HIDDEN_CACHE.lock()
        && let Some(list) = guard.as_ref()
    {
        return list.clone();
    }
    let loaded = hidden_path()
        .and_then(|path| fs::read(&path).ok())
        .and_then(|bytes| serde_json::from_slice::<Vec<HiddenApp>>(&bytes).ok())
        .unwrap_or_default();
    if let Ok(mut guard) = HIDDEN_CACHE.lock() {
        *guard = Some(loaded.clone());
    }
    loaded
}

fn write_hidden(list: &[HiddenApp]) {
    if let Ok(mut guard) = HIDDEN_CACHE.lock() {
        *guard = Some(list.to_vec());
    }
    let Some(path) = hidden_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match serde_json::to_vec(list) {
        Ok(bytes) => {
            let _ = fs::write(&path, bytes);
        }
        Err(error) => eprintln!("muelle: apps: hidden list: {error}"),
    }
}

fn visible(list: Vec<AppEntry>) -> Vec<AppEntry> {
    let entries = read_hidden();
    if entries.is_empty() {
        return list;
    }
    let hidden: HashSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    let names: HashSet<String> = entries
        .iter()
        .filter_map(|entry| {
            let path = Path::new(&entry.id);
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
                .then(|| entry.name.to_lowercase())
        })
        .collect();
    list.into_iter()
        .filter(|app| {
            !hidden.contains(app.id.as_str()) && !names.contains(&app.name.to_lowercase())
        })
        .collect()
}

/// The last successful scan, shared by every caller.
///
/// Walking the Start Menu, the uninstall registry and `shell:AppsFolder` is
/// the slowest thing a launcher asks for — hundreds of milliseconds cold, and
/// exactly the pause between pressing the key and seeing the grid. It is done
/// once and then answered from memory.
static CACHE: Mutex<Option<Vec<AppEntry>>> = Mutex::new(None);
/// One scan at a time. Without it, a UI thread that asks while the warm-up
/// thread is still walking the registry would walk it a second time.
static SCAN: Mutex<()> = Mutex::new(());
/// Whether this session has scanned. The list may be in `CACHE` before that,
/// read from the last session.
static SCANNED: AtomicBool = AtomicBool::new(false);
static WARMED: AtomicBool = AtomicBool::new(false);
/// Bumped every time `CACHE` is replaced.
///
/// A window that keeps its own copy of the list — the search panel does, so it
/// never walks the catalog while the user is typing — compares this against
/// what it held and only re-reads when the catalog actually moved. Without it,
/// an app installed later would stay invisible until the panel was restarted.
static VERSION: AtomicU64 = AtomicU64::new(0);

/// The revision of the cached app list. Cheap to read from any thread.
#[must_use]
pub fn apps_version() -> u64 {
    VERSION.load(Ordering::Acquire)
}

/// Launchable apps from the Start menu, uninstall registrations, and
/// `shell:AppsFolder`, with system tools placed after everyday apps.
///
/// Answers from memory when it can, and from the last session's list on disk
/// before that, so a launcher draws its first page without waiting for the
/// shell. Only a machine that has never run this code waits for a scan.
///
/// Requires COM to be initialized on the calling thread when a scan happens.
#[must_use]
pub fn installed_apps() -> Vec<AppEntry> {
    visible(raw_installed_apps())
}

/// The apps the user hid from the launcher, in the order they were hidden.
#[must_use]
pub fn hidden_apps() -> Vec<HiddenApp> {
    read_hidden()
}

/// Hides `app` from the launcher, or brings it back.
pub fn set_app_hidden(app: &AppEntry, hidden: bool) {
    let mut list = read_hidden();
    list.retain(|entry| entry.id != app.id);
    if hidden {
        list.push(HiddenApp {
            id: app.id.clone(),
            name: app.name.clone(),
        });
    }
    write_hidden(&list);
}

/// Brings every hidden app back at once.
pub fn restore_hidden_apps() {
    write_hidden(&[]);
}

fn raw_installed_apps() -> Vec<AppEntry> {
    if let Some(list) = cached() {
        return list;
    }
    if let Some(list) = read_disk_cache() {
        store(&list);
        // Correct the list in the background; the launcher is already up.
        warm_installed_apps();
        return list;
    }
    let _scan = SCAN.lock();
    scan_once()
}

fn cached() -> Option<Vec<AppEntry>> {
    CACHE
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().cloned())
}

fn store(list: &[AppEntry]) {
    if let Ok(mut slot) = CACHE.lock() {
        *slot = Some(list.to_vec());
    }
    VERSION.fetch_add(1, Ordering::Release);
}

/// Forgets the cached list, so the next [`installed_apps`] rescans.
pub fn forget_installed_apps() {
    if let Ok(mut slot) = CACHE.lock() {
        *slot = None;
    }
    SCANNED.store(false, Ordering::Release);
    // The warm-up thread ran at most once in a session; a program that was
    // installed since then needs it to be able to run again.
    WARMED.store(false, Ordering::Release);
    crate::names::forget_localized_names();
}

/// Rescans now, on the calling thread, and returns the new list.
///
/// A program installed or removed while the shell is running changes nothing
/// in the cached list, and the launcher draws from that list — which is why an
/// app installed today only appeared after a restart. This is the blocking
/// form, for a worker thread that answers to a "something was installed"
/// notification; the UI thread keeps reading the old list until it arrives.
///
/// Requires no COM on the calling thread: the apartment is opened and closed
/// here.
pub fn refresh_installed_apps() -> Vec<AppEntry> {
    // Keep the previous in-memory `CACHE` alive while scanning so the UI
    // thread never stalls on `SCAN` or falls back to stale disk data.
    crate::names::forget_localized_names();
    // SAFETY: the apartment belongs to this thread and is torn down before the
    // shell interfaces it hands out are dropped.
    let initialized = unsafe {
        windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        )
    }
    .is_ok();
    let list = {
        let _scan = SCAN.lock();
        let started = Instant::now();
        let list = scan_installed_apps();
        store(&list);
        write_disk_cache(&list);
        SCANNED.store(true, Ordering::Release);
        if probe() {
            eprintln!("muelle: apps: {} in {:?}", list.len(), started.elapsed());
        }
        list
    };
    if initialized {
        // SAFETY: matches the initialization above.
        unsafe { windows::Win32::System::Com::CoUninitialize() };
    }
    visible(list)
}

/// Rescans on a worker thread, so a stale on-disk list is corrected without
/// anyone waiting for it.
pub fn warm_installed_apps() {
    if SCANNED.load(Ordering::Acquire) || WARMED.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("muelle-apps".to_owned())
        .spawn(|| {
            // SAFETY: The apartment belongs to this thread and is torn down
            // here, after the shell interfaces are gone.
            let initialized = unsafe {
                windows::Win32::System::Com::CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
                )
            }
            .is_ok();
            {
                let _scan = SCAN.lock();
                scan_once();
            }
            if initialized {
                // SAFETY: matches the initialization above.
                unsafe { windows::Win32::System::Com::CoUninitialize() };
            }
        });
    if let Err(error) = spawned {
        eprintln!("muelle: apps: could not warm the app list: {error}");
    }
}

/// What the shell calls each app, keyed by the lowercase executable behind it.
///
/// For a program installed outside a package the shell's id *is* its path
/// (`shell:AppsFolder\D:\…\cloudmusic.exe`), which is exactly the key the
/// dock and the mixer already hold. The names here are the shell's own —
/// localized by the same manifest and the same `.lnk` the Start menu shows —
/// so an app that ships an English `FileDescription` still reads as
/// “网易云音乐”, not “NetEase Cloud Music”.
///
/// Answers only from the list already in memory or on disk: this is called
/// while drawing, and a scan there would stall the frame. An empty map means
/// nothing has read the list yet, and the caller should try again later.
#[must_use]
pub fn names_by_executable() -> HashMap<String, String> {
    const PREFIX: &str = "shell:AppsFolder\\";
    let list = match cached().or_else(read_disk_cache) {
        Some(list) => list,
        None => return HashMap::new(),
    };
    list.into_iter()
        .filter_map(|app| {
            let exe = app.id.strip_prefix(PREFIX)?.to_ascii_lowercase();
            exe.ends_with(".exe").then_some((exe, app.name))
        })
        .collect()
}

/// Scans, stores and writes the list. The caller holds `SCAN`.
fn scan_once() -> Vec<AppEntry> {    if SCANNED.load(Ordering::Acquire)
        && let Some(list) = cached()
    {
        return list;
    }
    let started = Instant::now();
    let list = scan_installed_apps();
    store(&list);
    write_disk_cache(&list);
    SCANNED.store(true, Ordering::Release);
    if probe() {
        eprintln!(
            "muelle: apps: {} in {:?}",
            list.len(),
            started.elapsed()
        );
    }
    list
}

fn probe() -> bool {
    std::env::var_os("WINOVA_PAD_PROBE").is_some()
}

fn cache_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("Winova")
            .join("apps.json"),
    )
}

fn read_disk_cache() -> Option<Vec<AppEntry>> {
    let path = cache_path()?;
    let bytes = fs::read(path).ok()?;
    let file: AppList = serde_json::from_slice(&bytes).ok()?;
    (!file.apps.is_empty()).then_some(file.apps)
}

fn write_disk_cache(apps: &[AppEntry]) {
    let Some(path) = cache_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(&AppList {
        apps: apps.to_vec(),
    }) {
        let _ = fs::write(path, bytes);
    }
}

fn scan_installed_apps() -> Vec<AppEntry> {
    let started = Instant::now();
    let mut apps = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_names = HashSet::new();
    let mut seen_keys = HashSet::new();
    let mut seen_exes = HashSet::new();
    // `shell:AppsFolder` is the authoritative list. It already carries every
    // Start Menu shortcut, every packaged app and the system tools — each once,
    // under its localized name, pointing at the shell item that launches it.
    // Walking the Start Menu tree on top of it does not add anything the shell
    // lacks; it adds the *English* shortcut file next to the shell's Chinese
    // entry, which is where "Task Manager" beside "任务管理器" came from.
    collect_packaged(&mut apps, &mut seen_ids, &mut seen_names, &mut seen_keys, &mut seen_exes);
    let shell = started.elapsed();
    // A desktop program with no shortcut of its own exists only as an uninstall
    // entry. Those are added last, and only when they point at a real program
    // the shell did not already list — see `collect_registered_programs`.
    collect_registered_programs(&mut apps, &mut seen_ids, &mut seen_names, &mut seen_keys, &seen_exes);
    if probe() {
        eprintln!(
            "muelle: apps: shell {shell:?}, registry {:?}, {} found",
            started.elapsed() - shell,
            apps.len()
        );
    }
    apps.sort_by(|a, b| {
        is_system_tool(&a.name)
            .cmp(&is_system_tool(&b.name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    apps
}

/// What two entries for the same program have in common when one of them
/// carries a version the other does not: "WorkBuddy 5.11.3" and "WorkBuddy",
/// "OBS Studio (64bit)" and "OBS Studio", "Microsoft Visual Studio Code (User)"
/// and "Visual Studio Code".
///
/// Only used to *recognise* a twin, never to rename: the year in
/// "Adobe After Effects 2024" is part of the product, and stripping it would
/// turn two different releases into one. That is why a bare four-digit tail is
/// kept while a dotted one is dropped.
fn compare_key(name: &str) -> String {
    let mut text = name.trim().to_lowercase();
    // Trailing bracketed qualifier: "(64bit)", "(User)", "(x64)", "(64-位)".
    if text.ends_with(')')
        && let Some(open) = text.rfind('(')
    {
        text.truncate(open);
    }
    // Trailing version: "5.11.3", "1.0.26111211", "7.6.10.0-x64". A dot is
    // required, so "2024" survives.
    let words: Vec<&str> = text.split_whitespace().collect();
    if let Some(last) = words.last() {
        let digits = last.trim_start_matches('v');
        let head = digits.split(['-', '+']).next().unwrap_or(digits);
        if head.contains('.') && head.chars().all(|c| c.is_ascii_digit() || c == '.') {
            text = words[..words.len() - 1].join(" ");
        }
    }
    let text = text.trim();
    text.strip_prefix("microsoft ").unwrap_or(text).trim().to_owned()
}

/// Names and targets that promise maintenance rather than an app: an
/// uninstaller, an updater, a repair tool, or a readme.
///
/// Deliberately conservative: a wrong guess here removes a program the user
/// wanted, and the only way back is the right-click menu. An entry whose
/// `DisplayIcon` points at its own uninstaller is handled in
/// `collect_registered_programs` instead — see the comment there.
fn is_junk(name: &str, path: &Path) -> bool {
    junk_name(name) || installer_target(path) || orphan_plugin(name, path)
}

/// Flow Launcher / Start Menu style junk-shortcut filter that is stricter about
/// *targets* and *affixes* while never eating real apps such as 腾讯文档 / WPS.
///
/// - Target extension is a document / help / link type (`.url`, `.chm`, `.hlp`,
///   `.txt`, `.html`, `.htm`, `.pdf`, `.md`, `.rtf`).
/// - Target is a typical uninstaller (`unins000.exe`, `uninstall.exe`,
///   `uninst.exe`, or `msiexec.exe` invoked with `/x`).
/// - Name starts or ends with an explicit noise affix (CJK affixes match without
///   whitespace; Latin affixes require a word boundary so "Helper" != "Help").
#[must_use]
pub fn is_junk_shortcut(name: &str, target_path: Option<&str>) -> bool {
    if let Some(raw) = target_path {
        let trimmed = raw.trim();
        // Strip any trailing command-line arguments from `.exe ...` strings.
        let exe_part = executable_from_command(trimmed);
        let path_part = exe_part.as_deref().unwrap_or_else(|| trimmed.trim_matches('"'));
        if let Some(ext) = Path::new(path_part)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
        {
            if matches!(
                ext.as_str(),
                "url" | "chm" | "hlp" | "txt" | "html" | "htm" | "pdf" | "md" | "rtf"
            ) {
                return true;
            }
        }
        let file_name = Path::new(path_part)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if file_name.starts_with("unins") || matches!(file_name.as_str(), "uninst.exe" | "remove.exe")
        {
            return true;
        }
        if file_name == "msiexec.exe" {
            let lower_full = trimmed.to_ascii_lowercase();
            if lower_full.split_whitespace().any(|tok| tok == "/x" || tok.starts_with("/x{")) {
                return true;
            }
        }
    }

    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    const CJK_PREFIX: &[&str] = &["卸载", "自述", "许可证"];
    const ASCII_PREFIX: &[&str] = &[
        "uninstall",
        "help",
        "readme",
        "release notes",
        "changelog",
        "license",
    ];
    const CJK_SUFFIX: &[&str] = &["帮助", "官网", "主页", "卸载"];
    const ASCII_SUFFIX: &[&str] = &[
        "help",
        "readme",
        "documentation",
        "website",
        "manual",
        "uninstall",
    ];
    for p in CJK_PREFIX {
        if lower.starts_with(p) {
            return true;
        }
    }
    for s in CJK_SUFFIX {
        if lower.ends_with(s) {
            return true;
        }
    }
    for p in ASCII_PREFIX {
        if prefix_word(&lower, p) {
            return true;
        }
    }
    for s in ASCII_SUFFIX {
        if suffix_word(&lower, s) {
            return true;
        }
    }
    false
}

fn prefix_word(text: &str, prefix: &str) -> bool {
    if text == prefix {
        return true;
    }
    text.strip_prefix(prefix)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| !c.is_alphanumeric())
}

fn suffix_word(text: &str, suffix: &str) -> bool {
    if text == suffix {
        return true;
    }
    text.strip_suffix(suffix)
        .and_then(|head| head.chars().next_back())
        .is_some_and(|c| !c.is_alphanumeric())
}

/// Launcher query helper: full pinyin, pinyin initials, and fuzzy matching.
#[must_use]
pub fn match_app_query(name: &str, query: &str) -> bool {
    crate::search::score(name, query).is_some()
}

fn junk_name(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    const CJK: [&str; 6] = ["卸载", "解除安装", "修复", "安装程序", "更新程序", "移除"];
    if CJK.iter().any(|word| lower.contains(word)) {
        return true;
    }
    const TOKENS: [&str; 17] = [
        "uninstall",
        "uninstaller",
        "unins",
        "unwise",
        "desinstalar",
        "remove",
        "repair",
        "updater",
        "setup",
        "installer",
        "readme",
        "manual",
        "documentation",
        "changelog",
        "credits",
        "eula",
        "sample",
    ];
    let tokens: Vec<&str> = lower
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '_'))
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.iter().any(|token| TOKENS.contains(token)) {
        return true;
    }
    // "Un-install ShaperBox 3" splits into `un` + `install`, and neither is on
    // the list above. Squash the separators before looking for the word.
    let squashed = lower.replace(['-', '_', ' '], "");
    if squashed.contains("uninstall") || squashed.contains("unins") {
        return true;
    }
    // Only a trailing `reference` on a longer name: "Skin format reference" is
    // a document, "SoundID Reference" is a program.
    tokens.len() >= 3 && tokens.last() == Some(&"reference")
}

/// `setup.exe`, `winsdksetup.exe`, `Uninstall.exe` …
fn installer_target(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
        return false;
    };
    let stem = stem.trim().to_lowercase();
    if stem.ends_with("setup") || stem.ends_with("installer") || stem.ends_with("updater") {
        return true;
    }
    matches!(stem.as_str(), "setup" | "install" | "update" | "repair")
        || stem
            .strip_prefix("install")
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit() || c == '_' || c == '-' || c == ' '))
}

/// An add-on registered only by its uninstaller: "Neat Video for Premiere"
/// has no shortcut of its own, just the uninstall entry the plugin installer
/// left behind.
fn orphan_plugin(name: &str, path: &Path) -> bool {
    uninstaller_target(path) && name.to_lowercase().contains(" for ")
}

/// `unins000.exe`, `uninstall.exe`, `uninstallRGSCRedistributable.exe` …
fn uninstaller_target(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
        return false;
    };
    let stem = stem.trim().to_lowercase();
    stem.starts_with("unins") || stem.starts_with("unwise") || stem == "remove"
}

/// Windows' own tools: administration, accessibility, and the management
/// snap-ins. The launcher folds them into one folder the first time it runs and
/// otherwise sorts them after the user's apps, so the first page is what the
/// user actually launches.
///
/// Matching is exact or a `name (` suffix, so "Task Manager" matches while
/// "Task Manager Pro" — a third-party app that shares the prefix — would not.
pub fn is_system_tool(name: &str) -> bool {
    let name = name.trim().to_lowercase();
    [
        // Administration.
        "administrative tools",
        "windows tools",
        "component services",
        "computer management",
        "control panel",
        "event viewer",
        "registry editor",
        "services",
        "task manager",
        "task scheduler",
        "performance monitor",
        "resource monitor",
        "system information",
        "system configuration",
        "disk cleanup",
        "defragment and optimize drives",
        "dfrgui",
        "print management",
        "security configuration management",
        "local security policy",
        "advanced security windows defender firewall",
        "windows defender firewall with advanced security",
        "iscsi initiator",
        "odbc data sources",
        "recoverydrive",
        "memory diagnostics tool",
        "steps recorder",
        "character map",
        "run",
        // Accessibility.
        "on-screen keyboard",
        "magnify",
        "narrator",
        "voiceaccess",
        "livecaptions",
        // Servers and development kits.
        "internet information services (iis)管理器",
        "iis manager",
        "iis client manager",
        "application verifier",
        "windows app cert kit",
        // Chinese names, matched the same way.
        "管理工具",
        "系统工具",
        "组件服务",
        "计算机管理",
        "控制面板",
        "事件查看器",
        "注册表编辑器",
        "服务",
        "任务管理器",
        "任务计划程序",
        "性能监视器",
        "资源监视器",
        "系统信息",
        "系统配置",
        "磁盘清理",
        "碎片整理和优化驱动器",
        "打印管理",
        "安全配置管理",
        "本地安全策略",
        "高级安全 windows defender 防火墙",
        "iscsi 发起程序",
        "odbc 数据源",
        "恢复驱动器",
        "内存诊断",
        "步骤记录器",
        "字符映射表",
        "运行",
        "屏幕键盘",
        "放大镜",
        "讲述人",
        "语音访问",
        "实时字幕",
    ]
    .iter()
    .any(|tool| name == *tool || name.starts_with(&format!("{tool} (")))
}

/// Some desktop programs have no Start menu shortcut. Include registered
/// uninstall entries only when they point to a real executable, and filter
/// updates, components, and nested add-ons rather than filling the launcher
/// with maintenance entries.
///
/// This is the *fallback* source, and it is noisy by nature: `DisplayName`
/// carries versions, and `DisplayIcon` is very often the uninstaller. It runs
/// after `collect_packaged`, so anything the shell already lists is dropped
/// here — by target executable first, then by name with the version removed.
fn collect_registered_programs(
    apps: &mut Vec<AppEntry>,
    seen_ids: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
    seen_keys: &mut HashSet<String>,
    seen_exes: &HashSet<String>,
) {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::{HSTRING, PCWSTR, PWSTR, w};

    const UNINSTALL: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall");
    let roots = [
        (HKEY_CURRENT_USER, KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, KEY_WOW64_32KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
    ];

    let mut str_buffer = vec![0u16; 16_384];
    let mut read_string = |key: HKEY, name: PCWSTR| -> Option<String> {
        let mut bytes = (str_buffer.len() * size_of::<u16>()) as u32;
        // SAFETY: The registry writes only within the sized UTF-16 buffer.
        unsafe {
            RegGetValueW(
                key,
                None,
                name,
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(str_buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        let length = (bytes as usize / size_of::<u16>()).min(str_buffer.len());
        let end = str_buffer[..length]
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(length);
        let value = String::from_utf16_lossy(&str_buffer[..end])
            .trim()
            .to_owned();
        (!value.is_empty()).then_some(value)
    };
    let read_dword = |key: HKEY, name: PCWSTR| -> Option<u32> {
        let mut value = 0u32;
        let mut bytes = size_of::<u32>() as u32;
        // SAFETY: `value` is the exact size requested by this DWORD query.
        unsafe {
            RegGetValueW(
                key,
                None,
                name,
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut value).cast()),
                Some(&mut bytes),
            )
        }
        .ok()
        .ok()?;
        Some(value)
    };

    for (hive, view) in roots {
        let mut root = HKEY::default();
        // SAFETY: Read-only opens of the standard uninstall registry views.
        if unsafe { RegOpenKeyExW(hive, UNINSTALL, None, KEY_READ | view, &mut root) }.is_err() {
            continue;
        }
        let mut index = 0;
        loop {
            let mut key_name = [0u16; 512];
            let mut length = key_name.len() as u32;
            // SAFETY: `key_name` and `length` describe a writable registry name buffer.
            if unsafe {
                RegEnumKeyExW(
                    root,
                    index,
                    Some(PWSTR(key_name.as_mut_ptr())),
                    &mut length,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .is_err()
            {
                break;
            }
            index += 1;
            let key_name = String::from_utf16_lossy(&key_name[..length as usize]);
            let mut entry = HKEY::default();
            // SAFETY: Read-only open under the already selected registry view.
            if unsafe { RegOpenKeyExW(root, &HSTRING::from(key_name), None, KEY_READ, &mut entry) }
                .is_err()
            {
                continue;
            }
            let display_name = read_string(entry, w!("DisplayName"));
            let hidden = read_dword(entry, w!("SystemComponent")).unwrap_or_default() != 0
                || read_dword(entry, w!("NoDisplay")).unwrap_or_default() != 0
                || read_string(entry, w!("ParentKeyName")).is_some();
            let display_icon = read_string(entry, w!("DisplayIcon"));
            let install_location = read_string(entry, w!("InstallLocation"));
            let uninstall_string = read_string(entry, w!("UninstallString"));
            // SAFETY: Balances the open above.
            unsafe {
                let _ = RegCloseKey(entry);
            }
            if hidden {
                continue;
            }
            let Some(name) = display_name else {
                continue;
            };
            let Some(id) = display_icon
                .as_deref()
                .and_then(executable_from_display_icon)
            else {
                continue;
            };
            // Drop uninstalled registry residue whose target executable,
            // InstallLocation folder, or non-system uninstaller exe is gone.
            if is_dead_executable(Path::new(&id)) {
                continue;
            }
            if let Some(loc) = install_location.as_deref().map(str::trim)
                && !loc.is_empty()
            {
                let loc_path = Path::new(loc.trim_matches('"'));
                if loc_path.is_absolute() && !loc_path.is_dir() {
                    continue;
                }
            }
            if let Some(uninst) = uninstall_string.as_deref()
                && uninstaller_is_missing(uninst)
            {
                continue;
            }
            // The shell already lists this exact program under the name the
            // user sees in Explorer. Adding it again only produces the twin
            // with a version glued on.
            let identity = id.to_lowercase();
            if seen_exes.contains(&identity) {
                continue;
            }
            // `DisplayIcon` pointing at the uninstaller means the entry cannot
            // start the program at all — clicking it would offer to remove it.
            // Plenty of programs really do register only this, and leaving them
            // out costs one icon; keeping them costs a wrong click.
            if uninstaller_target(Path::new(&id)) || installer_target(Path::new(&id)) {
                continue;
            }
            // Windows' own staging and registration paths: MSI product icons,
            // Package Cache copies, Runtime installers. Never the program.
            let lower_id = identity.as_str();
            if lower_id.contains("\\package cache\\")
                || lower_id.contains("\\windows\\installer\\")
                || lower_id.ends_with("\\arpicon.exe")
                || lower_id.contains("\\arpproducticon.exe")
            {
                continue;
            }
            if seen_names.contains(&name.to_lowercase()) {
                continue;
            }
            if seen_keys.contains(&compare_key(&name)) {
                continue;
            }
            if is_junk(&name, Path::new(&id)) || is_junk_shortcut(&name, Some(&id)) {
                continue;
            }
            if seen_ids.insert(identity) {
                seen_names.insert(name.to_lowercase());
                seen_keys.insert(compare_key(&name));
                apps.push(AppEntry { id, name });
            }
        }
        // SAFETY: Balances the root open above.
        unsafe {
            let _ = RegCloseKey(root);
        }
    }
}

fn executable_from_display_icon(display_icon: &str) -> Option<String> {
    let value = display_icon.trim();
    let path = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split('"').next()?
    } else {
        // Search ASCII ".exe" directly on UTF-8 bytes so Unicode characters
        // whose lowercase changes byte length (e.g. 'İ') can never panic.
        let pos = value
            .as_bytes()
            .windows(4)
            .position(|w| w.eq_ignore_ascii_case(b".exe"))?;
        value.get(..pos + 4)?
    };
    let path = Path::new(path.trim());
    if !path.is_file() || !path.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    Some(path.to_string_lossy().into_owned())
}

fn collect_packaged(
    apps: &mut Vec<AppEntry>,
    seen_ids: &mut HashSet<String>,
    seen_names: &mut HashSet<String>,
    seen_keys: &mut HashSet<String>,
    seen_exes: &mut HashSet<String>,
) {
    // SAFETY: Every pointer returned by the shell allocator is released with
    // CoTaskMemFree, and every COM interface is owned by this scope.
    unsafe {
        let Ok(root) = SHGetKnownFolderIDList(&FOLDERID_AppsFolder, 0, None) else {
            return;
        };
        let folder: Option<IShellFolder> =
            SHBindToObject(None, root, None::<&windows::Win32::System::Com::IBindCtx>).ok();
        CoTaskMemFree(Some(root.cast()));
        let Some(folder) = folder else {
            return;
        };
        // Same resolved `.exe` launched by two shortcuts: keep one entry with
        // the shortest clean display name ("WeChat" vs "WeChat (Shortcut)").
        let mut exe_pos: HashMap<String, usize> = HashMap::new();
        let mut enum_ids: Option<IEnumIDList> = None;
        if folder
            .EnumObjects(
                HWND::default(),
                (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32,
                &raw mut enum_ids,
            )
            .is_err()
        {
            return;
        }
        let Some(enum_ids) = enum_ids else {
            return;
        };
        loop {
            let mut child: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST =
                std::ptr::null_mut();
            let fetched = enum_ids.Next(std::slice::from_mut(&mut child), None);
            if fetched.is_err() || child.is_null() {
                if !child.is_null() {
                    CoTaskMemFree(Some(child.cast()));
                }
                break;
            }
            let result = packaged_item(&folder, child);
            CoTaskMemFree(Some(child.cast()));
            let Some((id, name, exe)) = result else {
                continue;
            };
            let key = name.to_lowercase();
            if name.is_empty()
                || junk_name(&name)
                || is_junk_shortcut(&name, exe.as_deref())
                || seen_names.contains(&key)
            {
                continue;
            }
            if let Some(exe_key) = exe.as_deref().map(str::to_lowercase) {
                if let Some(&pos) = exe_pos.get(&exe_key) {
                    if name.chars().count() < apps[pos].name.chars().count() {
                        seen_names.remove(&apps[pos].name.to_lowercase());
                        seen_names.insert(key.clone());
                        apps[pos].name = name;
                    }
                    continue;
                }
            }
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            if let Some(exe_key) = exe.as_deref().map(str::to_lowercase) {
                exe_pos.insert(exe_key, apps.len());
            }
            seen_names.insert(key);
            seen_keys.insert(compare_key(&name));
            if let Some(exe) = exe {
                seen_exes.insert(exe);
            }
            apps.push(AppEntry { id, name });
        }
    }
}

unsafe fn packaged_item(
    folder: &IShellFolder,
    child: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST,
) -> Option<(String, String, Option<String>)> {
    // SAFETY: `child` belongs to `folder`'s enumeration and is alive for the call.
    unsafe {
        let item: IShellItem = SHCreateItemWithParent(None, folder, child).ok()?;
        let name = take_string(item.GetDisplayName(SIGDN_NORMALDISPLAY).ok()?)?;
        let aumid = take_string(item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING).ok()?)?;
        if name.trim().is_empty() || aumid.trim().is_empty() {
            return None;
        }
        let absolute = item
            .GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)
            .ok()
            .and_then(|raw| take_string(raw));
        // A launcher starts programs. The Start Menu also holds shortcuts that
        // open a manual or a changelog (`Rar.txt`, `WhatsNew.txt`); in the grid
        // they read as apps that do not open.
        if absolute.as_deref().is_some_and(is_document) {
            return None;
        }
        // What the entry would start, so the uninstall-registry fallback can
        // tell whether it is about to add the same program a second time.
        // Missing is fine: packaged apps are started by AppUserModelID and have
        // no path of their own.
        let exe = absolute
            .as_deref()
            .and_then(target_executable)
            .or_else(|| {
                // A desktop program registered under an AppUserModelID reports that
                // id as its absolute path, so the executable above is missing. The
                // shell still records where the entry starts from, which is what
                // the uninstall check below needs.
                let rich: Option<IShellItem2> = item.cast().ok();
                let target = rich
                    .as_ref()
                    .and_then(|rich| take_string(rich.GetString(&PKEY_Link_TargetParsingPath).ok()?))?;
                resolve_known_folder_path(&target)
                    .and_then(|p| link_target_executable(&p.to_string_lossy()))
                    .or_else(|| link_target_executable(&target))
            })
            .or_else(|| {
                // Windows also spells desktop Start Menu AUMIDs as
                // `{KNOWN-FOLDER-GUID}\Subdir\App.exe`. Resolve the GUID to its
                // real filesystem path so uninstalled programs (e.g. DxO PureRAW)
                // are caught instead of lingering forever.
                resolve_known_folder_path(&aumid)
                    .and_then(|p| link_target_executable(&p.to_string_lossy()))
            });
        // An uninstalled program can leave its `shell:AppsFolder` registration
        // behind: either the target `.exe` is gone, OR a persistent stub
        // launcher's `state.ini`/`install.ini` points at a deleted `installDir`,
        // OR a Squirrel `Update.exe` has no `app-*` folder left.
        if exe.as_deref().is_some_and(|target| {
            let resolved = resolve_known_folder_path(target);
            let path = resolved.as_deref().unwrap_or_else(|| Path::new(target));
            is_dead_executable(path)
        }) {
            return None;
        }
        Some((
            format!("shell:AppsFolder\\{aumid}"),
            name.trim().to_owned(),
            exe,
        ))
    }
}

/// Parses a standard braced Windows GUID `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}`.
fn parse_guid(text: &str) -> Option<GUID> {
    let inner = text.strip_prefix('{')?.strip_suffix('}')?;
    let parts: Vec<&str> = inner.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    if parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let data1 = u32::from_str_radix(parts[0], 16).ok()?;
    let data2 = u16::from_str_radix(parts[1], 16).ok()?;
    let data3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut data4 = [0u8; 8];
    data4[0] = u8::from_str_radix(&parts[3][0..2], 16).ok()?;
    data4[1] = u8::from_str_radix(&parts[3][2..4], 16).ok()?;
    for i in 0..6 {
        data4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(GUID {
        data1,
        data2,
        data3,
        data4,
    })
}

/// Expands a shell known-folder path like
/// `{6D809377-6AF0-444B-8957-A3773F02200E}\DxO\DxO PureRAW 6\PureRAWv6.exe`
/// into a real filesystem path using `SHGetKnownFolderPath`.
fn resolve_known_folder_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || trimmed.len() < 40 {
        return None;
    }
    let (guid_str, rest) = trimmed.split_once('\\')?;
    let guid = parse_guid(guid_str)?;
    // SAFETY: `SHGetKnownFolderPath` allocates with the COM task allocator,
    // which we always free with `CoTaskMemFree`.
    unsafe {
        let ptr = SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None).ok()?;
        let base = take_string(ptr)?;
        Some(PathBuf::from(base).join(rest.trim_start_matches('\\')))
    }
}

/// Reads simple `key=value` entries from an INI manifest (ignoring `[section]`
/// headers and blank/comment lines).
fn read_ini_values(path: &Path) -> Option<(Option<String>, Option<String>)> {
    let content = fs::read_to_string(path).ok()?;
    let mut install_dir = None;
    let mut app_exe = None;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[')
        {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("installDir") {
            install_dir = Some(val.to_owned());
        } else if key.eq_ignore_ascii_case("appExecutable") {
            app_exe = Some(val.to_owned());
        }
    }
    if install_dir.is_none() && app_exe.is_none() {
        None
    } else {
        Some((install_dir, app_exe))
    }
}

/// Returns `true` when an executable entry clearly belongs to an uninstalled
/// application:
/// 1. The absolute target `.exe` does not exist on disk.
/// 2. A stub launcher (e.g. `Qoder CN Launcher.exe`) whose sibling `state.ini`
///    or `install.ini` points at a deleted `installDir` / `appExecutable`.
/// 3. A Squirrel/Electron `Update.exe` stub with no `app-*` subdir containing
///    an `.exe` and no other `.exe` in the same folder.
fn is_dead_executable(target: &Path) -> bool {
    if target.is_absolute() && !target.exists() {
        return true;
    }
    let Some(parent) = target.parent() else {
        return false;
    };

    // Launcher manifest check: prefer `state.ini`, fall back to `install.ini`.
    let manifest = ["state.ini", "install.ini"]
        .into_iter()
        .find_map(|name| read_ini_values(&parent.join(name)));
    if let Some((Some(install_dir), app_exe)) = manifest {
        let dir = Path::new(&install_dir);
        if dir.is_absolute() {
            if !dir.is_dir() {
                return true;
            }
            if let Some(rel) = app_exe
                && !rel.is_empty()
                && !dir.join(rel).exists()
            {
                return true;
            }
        }
    }

    // Squirrel / Electron `Update.exe` stub check.
    if target
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("update.exe"))
        && parent.is_dir()
        && let Ok(entries) = fs::read_dir(parent)
    {
        let mut found_app = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if path.is_file() && name.ends_with(".exe") && name != "update.exe" {
                found_app = true;
                break;
            }
            if path.is_dir()
                && name.starts_with("app-")
                && fs::read_dir(&path).is_ok_and(|sub| {
                    sub.flatten().any(|f| {
                        f.path()
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                    })
                })
            {
                found_app = true;
                break;
            }
        }
        if !found_app {
            return true;
        }
    }

    false
}

/// Returns `true` when an uninstall registry entry's `UninstallString` names a
/// specific absolute local `.exe` (not a system runner like `msiexec.exe`) that
/// no longer exists on disk.
fn uninstaller_is_missing(uninstall_string: &str) -> bool {
    let trimmed = uninstall_string.trim();
    let Some(exe) = executable_from_command(trimmed) else {
        return false;
    };
    let path = Path::new(&exe);
    if !path.is_absolute() {
        return false;
    }
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        file.as_str(),
        "msiexec.exe"
            | "rundll32.exe"
            | "cmd.exe"
            | "powershell.exe"
            | "pwsh.exe"
            | "wscript.exe"
            | "cscript.exe"
            | "wusa.exe"
    ) {
        return false;
    }
    !path.exists()
}

fn executable_from_command(cmd: &str) -> Option<String> {
    let value = cmd.trim();
    let path = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split('"').next()?
    } else {
        let pos = value
            .as_bytes()
            .windows(4)
            .position(|w| w.eq_ignore_ascii_case(b".exe"))?;
        value.get(..pos + 4)?
    };
    let trimmed = path.trim();
    Path::new(trimmed)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        .then(|| trimmed.to_owned())
}

/// The executable a recorded link target starts, when it is one.
///
/// `System.Link.TargetParsingPath` is usually the program itself, but a shell
/// folder or a packaged app can record something else — `::{CLSID}`, an
/// `http://` handler, nothing at all. Only a `.exe` is evidence that a file
/// should be on disk.
fn link_target_executable(target: &str) -> Option<String> {
    let target = target.trim();
    let path = Path::new(target);
    if !path.is_absolute() {
        return None;
    }
    path.extension()?
        .eq_ignore_ascii_case("exe")
        .then(|| target.to_lowercase())
}

/// Files a shell item opens rather than starts.
fn is_document(path: &str) -> bool {
    Path::new(path.trim())
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt" | "chm" | "pdf" | "rtf" | "htm" | "html" | "doc" | "docx"
            )
        })
}

/// The program a shell item path leads to. Shortcuts are resolved to the
/// executable they start; a bare executable is itself; anything else (a
/// packaged app, a script, a document) has no path to compare.
fn target_executable(path: &str) -> Option<String> {
    let path = path.trim();
    let file = Path::new(path);
    let extension = file.extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("lnk") {
        return crate::pins::link_target(file).map(|target| target.to_lowercase());
    }
    extension
        .eq_ignore_ascii_case("exe")
        .then(|| path.to_lowercase())
}

unsafe fn take_string(raw: PWSTR) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    // SAFETY: The shell allocated the string; it is copied before being freed
    // with the matching allocator.
    unsafe {
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0.cast::<c_void>()));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("winova-apps-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create scratch dir");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn junk_shortcuts_are_filtered_without_eating_real_apps() {
        assert!(is_junk_shortcut("卸载网易云音乐", None));
        assert!(is_junk_shortcut("Uninstall Foo", Some(r"C:\Foo\foo.exe")));
        assert!(is_junk_shortcut("README", None));
        assert!(is_junk_shortcut("Project Help", None));
        assert!(is_junk_shortcut("产品官网", Some(r"C:\Foo\app.exe")));
        assert!(is_junk_shortcut("Foo", Some(r"C:\Foo\https.url")));
        assert!(is_junk_shortcut("Bar", Some(r"C:\Bar\manual.chm")));
        assert!(is_junk_shortcut("Baz", Some(r"C:\Baz\unins000.exe")));
        assert!(is_junk_shortcut("Qux", Some(r"C:\Qux\uninst.exe")));
        assert!(is_junk_shortcut(
            "InstallShield MSI",
            Some(r"C:\Windows\System32\msiexec.exe /x{1234}")
        ));

        for keep in ["微信", "腾讯文档", "WPS Office", "Visual Studio Code", "Microsoft Word"] {
            assert!(
                !is_junk_shortcut(keep, Some(r"C:\Program Files\App\app.exe")),
                "must keep {keep}"
            );
        }
    }

    #[test]
    fn app_query_matches_pinyin_initials() {
        assert!(match_app_query("微信", "wx"));
        assert!(match_app_query("网易云音乐", "wyy"));
        assert!(match_app_query("Visual Studio Code", "vsc"));
        assert!(!match_app_query("微信", "zzzzqqqq"));
    }

    #[test]
    fn parse_guid_roundtrip() {
        let guid = parse_guid("{6D809377-6AF0-444B-8957-A3773F02200E}").expect("valid GUID");
        assert_eq!(guid.data1, 0x6D80_9377);
        assert_eq!(guid.data2, 0x6AF0);
        assert_eq!(guid.data3, 0x444B);
        assert_eq!(
            guid.data4,
            [0x89, 0x57, 0xA3, 0x77, 0x3F, 0x02, 0x20, 0x0E]
        );
        assert!(parse_guid("6D809377-6AF0-444B-8957-A3773F02200E").is_none());
        assert!(parse_guid("{not-a-guid}").is_none());
    }

    #[test]
    fn known_folder_guid_parser_resolves_program_files_and_system32() {
        let cmd =
            resolve_known_folder_path(r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\cmd.exe")
                .expect("should resolve System32");
        assert!(cmd.is_absolute());
        assert!(cmd.exists(), "expected cmd.exe at {}", cmd.display());

        let pf = resolve_known_folder_path(
            r"{6D809377-6AF0-444B-8957-A3773F02200E}\DxO\DxO PureRAW 6\PureRAWv6.exe",
        )
        .expect("should resolve ProgramFilesX64");
        assert!(pf.is_absolute());
        assert!(pf.to_string_lossy().to_ascii_lowercase().ends_with(r"dxo\dxo pureraw 6\purerawv6.exe"));
    }

    #[test]
    fn dead_stub_launcher_with_missing_install_dir_is_detected() {
        let scratch = Scratch::new("stub-launcher");
        let launcher_dir = scratch.0.join("launcher");
        fs::create_dir_all(&launcher_dir).unwrap();
        let launcher_exe = launcher_dir.join("Fake Launcher.exe");
        fs::write(&launcher_exe, b"stub").unwrap();

        let missing_dir = scratch.0.join("does-not-exist");
        fs::write(
            launcher_dir.join("state.ini"),
            format!(
                "[launcher]\ninstallDir={}\nappExecutable=app\\Main.exe\n",
                missing_dir.display()
            ),
        )
        .unwrap();
        assert!(is_dead_executable(&launcher_exe));

        // Now create the real target directory + executable: must be considered alive.
        let real_app = missing_dir.join("app").join("Main.exe");
        fs::create_dir_all(real_app.parent().unwrap()).unwrap();
        fs::write(&real_app, b"exe").unwrap();
        assert!(!is_dead_executable(&launcher_exe));
    }

    #[test]
    fn dead_squirrel_update_exe_without_app_dir_is_detected() {
        let scratch = Scratch::new("squirrel");
        let update_exe = scratch.0.join("Update.exe");
        fs::write(&update_exe, b"stub").unwrap();
        assert!(is_dead_executable(&update_exe));

        let app_dir = scratch.0.join("app-1.0.0");
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(app_dir.join("Demo.exe"), b"app").unwrap();
        assert!(!is_dead_executable(&update_exe));
    }

    #[test]
    fn missing_uninstaller_is_detected_except_system_runners() {
        assert!(!uninstaller_is_missing(r"MsiExec.exe /X{12345678-1234-1234-1234-1234567890AB}"));
        assert!(!uninstaller_is_missing(r"C:\Windows\System32\msiexec.exe /I{1234}"));
        assert!(uninstaller_is_missing(
            r#""G:\NonExistentFolder_WinovaTest\Uninstall Demo.exe" /currentuser"#
        ));
    }
}
