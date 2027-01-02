//! Install & uninstall execution engine for Winova Setup.

use std::{
    env, fs,
    io::{self, Cursor},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE},
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE,
                REG_CREATE_KEY_DISPOSITION, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
                RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
                RegQueryValueExW, RegSetValueExW,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::Shell::{
            FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, IFileOpenDialog, IShellLinkW, SIGDN_FILESYSPATH,
            ShellLink,
        },
    },
    core::{Interface, PCWSTR, PWSTR},
};
use zip::ZipArchive;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Winova";
const WINLOGON_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const IFEO_KEY: &str =
    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\explorer.exe";

/// Embedded zip archive packed during release build (or 22-byte empty zip in dev).
pub static PAYLOAD_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOptions {
    pub install_dir: String,
    pub takeover_shell: bool,
    pub takeover_fileman: bool,
    pub install_index: bool,
    pub disable_wsearch: bool,
    pub desktop_recovery_shortcut: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    pub percent: u8,
    pub step_id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub install_dir: String,
    pub version: String,
    pub wsearch_disabled: bool,
    pub wsearch_original: Option<String>,
    pub shell_taken_over: bool,
    pub fileman_taken_over: bool,
    pub index_installed: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallReport {
    pub install_dir: String,
    pub wsearch_restored: Option<String>,
    pub explorer_started: bool,
    pub warnings: Vec<String>,
}

pub fn default_install_dir() -> String {
    if let Some(existing) = read_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "InstallLocation")
        && !existing.trim().is_empty()
    {
        return existing;
    }
    let pf = env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_owned());
    PathBuf::from(pf).join("Winova").to_string_lossy().into_owned()
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

pub fn payload_file_count() -> usize {
    ZipArchive::new(Cursor::new(PAYLOAD_ZIP))
        .map(|z| z.len())
        .unwrap_or(0)
}

pub fn payload_total_uncompressed_bytes() -> u64 {
    let Ok(mut zip) = ZipArchive::new(Cursor::new(PAYLOAD_ZIP)) else {
        return 0;
    };
    let mut total = 0u64;
    for i in 0..zip.len() {
        if let Ok(entry) = zip.by_index(i) {
            total = total.saturating_add(entry.size());
        }
    }
    total
}

/// Parses `sc qc WSearch` stdout into a valid `sc config start=` token.
pub fn parse_sc_qc_start_type(stdout: &str) -> &'static str {
    for line in stdout.lines() {
        let upper = line.to_ascii_uppercase();
        if upper.contains("START_TYPE") {
            if upper.contains("DELAYED") {
                return "delayed-auto";
            }
            if upper.contains("AUTO_START") {
                return "auto";
            }
            if upper.contains("DEMAND_START") {
                return "demand";
            }
            if upper.contains("DISABLED") {
                return "disabled";
            }
        }
    }
    "delayed-auto"
}

pub fn sanitize_wsearch_start_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delayed-auto" => "delayed-auto",
        "auto" => "auto",
        "demand" => "demand",
        "disabled" => "disabled",
        _ => "delayed-auto",
    }
}

pub fn query_wsearch_start_type() -> &'static str {
    match run_hidden("sc.exe", &["qc", "WSearch"]) {
        Ok(out) => parse_sc_qc_start_type(&out),
        Err(_) => "delayed-auto",
    }
}

fn wsearch_backup_paths(install_dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        paths.push(PathBuf::from(local).join("Winova").join("wsearch-original.txt"));
    }
    paths.push(install_dir.join("wsearch-original.txt"));
    paths
}

fn read_saved_wsearch_start_type(install_dir: &Path) -> Option<String> {
    for path in wsearch_backup_paths(install_dir) {
        if let Ok(text) = fs::read_to_string(&path) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(sanitize_wsearch_start_type(trimmed).to_owned());
            }
        }
    }
    None
}

fn disable_wsearch_with_backup(install_dir: &Path) -> Result<String, String> {
    let original = read_saved_wsearch_start_type(install_dir)
        .unwrap_or_else(|| query_wsearch_start_type().to_owned());

    for path in wsearch_backup_paths(install_dir) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, format!("{original}\r\n"));
    }

    let _ = run_hidden("sc.exe", &["stop", "WSearch"]);
    run_hidden("sc.exe", &["config", "WSearch", "start=", "disabled"])
        .map_err(|e| format!("停用 WSearch 失败：{e}"))?;
    Ok(original)
}

fn restore_wsearch_from_backup(install_dir: &Path) -> Option<String> {
    let saved = read_saved_wsearch_start_type(install_dir)?;
    let start_type = sanitize_wsearch_start_type(&saved);
    let _ = run_hidden("sc.exe", &["config", "WSearch", "start=", start_type]);
    if matches!(start_type, "delayed-auto" | "auto") {
        let _ = run_hidden("sc.exe", &["start", "WSearch"]);
    }
    for path in wsearch_backup_paths(install_dir) {
        let _ = fs::remove_file(path);
    }
    Some(start_type.to_owned())
}

pub fn pick_folder(initial: &str) -> Option<String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Option<String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&windows::Win32::UI::Shell::FileOpenDialog, None, CLSCTX_INPROC_SERVER)
                    .ok()?;
            let opts = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .ok()?;
            let title = to_wide("选择 Winova 安装位置");
            let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
            if !initial.is_empty() && Path::new(initial).exists() {
                let w = to_wide(initial);
                if let Ok(item) = windows::Win32::UI::Shell::SHCreateItemFromParsingName::<
                    _,
                    _,
                    windows::Win32::UI::Shell::IShellItem,
                >(PCWSTR(w.as_ptr()), None)
                {
                    let _ = dialog.SetFolder(&item);
                }
            }
            if dialog.Show(None).is_err() {
                return None;
            }
            let item = dialog.GetResult().ok()?;
            let raw: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = raw.to_string().ok();
            CoTaskMemFree(Some(raw.0.cast()));
            path
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        result
    }
}

pub fn run_install<F>(options: &InstallOptions, mut emit: F) -> Result<InstallReport, String>
where
    F: FnMut(ProgressEvent),
{
    let install_dir = PathBuf::from(options.install_dir.trim());
    if install_dir.as_os_str().is_empty() {
        return Err("安装路径不能为空".to_owned());
    }
    if payload_file_count() == 0 {
        return Err("安装包内未包含程序载荷（请使用正式打包版本）".to_owned());
    }

    let mut warnings = Vec::new();
    let version = env!("CARGO_PKG_VERSION").to_owned();

    // Step 1: Stop any running Winova processes cleanly before overwriting files.
    emit(ProgressEvent {
        percent: 8,
        step_id: "prepare".to_owned(),
        label: "准备安装环境".to_owned(),
        detail: "检查并停止旧版 Winova 进程".to_owned(),
    });
    stop_winova_processes(&install_dir);
    // Keep desktop usable if upgrading from inside a running Winova session.
    let _ = start_explorer();

    // Step 2: Extract payload files into install_dir.
    emit(ProgressEvent {
        percent: 16,
        step_id: "extract".to_owned(),
        label: "解压核心程序".to_owned(),
        detail: format!("目标目录：{}", install_dir.display()),
    });
    fs::create_dir_all(&install_dir)
        .map_err(|e| format!("无法创建安装目录 {}: {e}", install_dir.display()))?;

    let mut archive = ZipArchive::new(Cursor::new(PAYLOAD_ZIP))
        .map_err(|e| format!("无法读取安装包载荷：{e}"))?;
    let total = archive.len().max(1);
    let mut total_bytes = 0u64;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩条目失败：{e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let target = install_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("创建目录 {} 失败：{e}", target.display()))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
        }
        let mut out = fs::File::create(&target)
            .map_err(|e| format!("写入文件 {} 失败：{e}", target.display()))?;
        let copied = io::copy(&mut entry, &mut out)
            .map_err(|e| format!("解压文件 {} 失败：{e}", target.display()))?;
        total_bytes = total_bytes.saturating_add(copied);

        let pct = 18 + (((i + 1) * 40) / total) as u8;
        emit(ProgressEvent {
            percent: pct.min(58),
            step_id: "extract".to_owned(),
            label: "解压核心程序".to_owned(),
            detail: rel.to_string_lossy().into_owned(),
        });
    }

    // Copy self as uninstaller so Settings -> Apps -> Winova opens this exact UI in --uninstall mode.
    let uninstaller = install_dir.join("winova-uninstall.exe");
    if let Ok(self_exe) = env::current_exe()
        && !same_path(&self_exe, &uninstaller)
        && let Err(e) = fs::copy(&self_exe, &uninstaller)
    {
        warnings.push(format!("写入卸载程序副本失败：{e}"));
    }

    // Step 3: Index service + optional WSearch disable.
    let mut index_installed = false;
    let mut wsearch_disabled = false;
    let mut wsearch_original = None;
    emit(ProgressEvent {
        percent: 64,
        step_id: "index".to_owned(),
        label: "配置全盘文件索引".to_owned(),
        detail: if options.install_index {
            "注册 Winova NTFS 极速索引任务".to_owned()
        } else {
            "已跳过 Winova 索引服务".to_owned()
        },
    });
    if options.install_index {
        let idx_exe = install_dir.join("winova-index.exe");
        if idx_exe.is_file() {
            match run_hidden_path(&idx_exe, &["--install"]) {
                Ok(_) => index_installed = true,
                Err(e) => warnings.push(format!("Winova 索引任务注册未成功（不影响桌面使用）：{e}")),
            }
        }
        if options.disable_wsearch {
            emit(ProgressEvent {
                percent: 72,
                step_id: "index".to_owned(),
                label: "切换系统索引服务".to_owned(),
                detail: "备份原状态并停用 Windows Search (WSearch)".to_owned(),
            });
            match disable_wsearch_with_backup(&install_dir) {
                Ok(orig) => {
                    wsearch_disabled = true;
                    wsearch_original = Some(orig);
                }
                Err(e) => warnings.push(e),
            }
        }
    }

    // Step 4: Shell takeover & Fileman takeover + COM ShellHost.
    let mut shell_taken_over = false;
    let mut fileman_taken_over = false;
    emit(ProgressEvent {
        percent: 80,
        step_id: "shell".to_owned(),
        label: "配置桌面外壳与寻访".to_owned(),
        detail: "写入登录外壳、文件夹关联与壳层宿主".to_owned(),
    });
    let dock_exe = install_dir.join("winova.exe");
    if options.takeover_shell && dock_exe.is_file() {
        match run_hidden_path(&dock_exe, &["--install-shell"]) {
            Ok(_) => shell_taken_over = true,
            Err(e) => warnings.push(format!("登录外壳接管写入失败：{e}")),
        }
    }
    if options.takeover_fileman && dock_exe.is_file() {
        let mut ok_any = false;
        match run_hidden_path(&dock_exe, &["--install-ifeo"]) {
            Ok(_) => ok_any = true,
            Err(e) => warnings.push(format!("Explorer IFEO 重定向未完全写入：{e}")),
        }
        match run_hidden_path(&dock_exe, &["--install-assoc"]) {
            Ok(_) => ok_any = true,
            Err(e) => warnings.push(format!("文件夹默认打开方式未写入：{e}")),
        }
        let dll = install_dir.join("winova_shellhost.dll");
        if dll.is_file() {
            if let Err(e) = muelle_shell::file_assoc::install_shellhost(&dll.to_string_lossy()) {
                warnings.push(format!("ShellHost COM 注册未写入：{e}"));
            } else {
                ok_any = true;
            }
        }
        fileman_taken_over = ok_any;
    }

    // Step 5: Shortcuts & Add/Remove Programs registration.
    emit(ProgressEvent {
        percent: 92,
        step_id: "shortcuts".to_owned(),
        label: "创建菜单与急救入口".to_owned(),
        detail: "注册系统卸载项与「恢复 Windows 外壳」快捷方式".to_owned(),
    });
    register_uninstall_entry(&install_dir, &version, (total_bytes / 1024).max(1024) as u32);
    create_shortcuts(&install_dir, options.desktop_recovery_shortcut, &mut warnings);

    emit(ProgressEvent {
        percent: 100,
        step_id: "done".to_owned(),
        label: "安装完成".to_owned(),
        detail: "Winova 已准备就绪".to_owned(),
    });

    Ok(InstallReport {
        install_dir: install_dir.to_string_lossy().into_owned(),
        version,
        wsearch_disabled,
        wsearch_original,
        shell_taken_over,
        fileman_taken_over,
        index_installed,
        warnings,
    })
}

pub fn run_uninstall<F>(install_dir_str: &str, mut emit: F) -> Result<UninstallReport, String>
where
    F: FnMut(ProgressEvent),
{
    let install_dir = PathBuf::from(install_dir_str.trim());
    let mut warnings = Vec::new();

    emit(ProgressEvent {
        percent: 15,
        step_id: "restore-shell".to_owned(),
        label: "还原 Windows 登录外壳".to_owned(),
        detail: "恢复 Winlogon Shell、IFEO 与文件夹关联".to_owned(),
    });
    let dock_exe = install_dir.join("winova.exe");
    if dock_exe.is_file() {
        let _ = run_hidden_path(&dock_exe, &["--restore-shell"]);
    }
    fallback_registry_restore();

    emit(ProgressEvent {
        percent: 40,
        step_id: "stop-index".to_owned(),
        label: "移除 Winova 索引并还原系统索引".to_owned(),
        detail: "卸载计划任务并恢复 Windows Search (WSearch)".to_owned(),
    });
    let idx_exe = install_dir.join("winova-index.exe");
    if idx_exe.is_file() {
        let _ = run_hidden_path(&idx_exe, &["--uninstall"]);
    }
    let wsearch_restored = restore_wsearch_from_backup(&install_dir);

    emit(ProgressEvent {
        percent: 62,
        step_id: "stop-procs".to_owned(),
        label: "停止 Winova 进程".to_owned(),
        detail: "结束常驻组件并释放文件占用".to_owned(),
    });
    stop_winova_processes(&install_dir);

    emit(ProgressEvent {
        percent: 78,
        step_id: "explorer".to_owned(),
        label: "拉回 Windows 原生桌面".to_owned(),
        detail: "启动 explorer.exe".to_owned(),
    });
    let explorer_started = start_explorer().is_ok();

    emit(ProgressEvent {
        percent: 92,
        step_id: "cleanup".to_owned(),
        label: "清理快捷方式与程序目录".to_owned(),
        detail: format!("清理 {}", install_dir.display()),
    });
    remove_shortcuts();
    delete_reg_tree(HKEY_LOCAL_MACHINE, UNINSTALL_KEY);
    cleanup_install_dir_files(&install_dir, &mut warnings);

    emit(ProgressEvent {
        percent: 100,
        step_id: "done".to_owned(),
        label: "卸载完成".to_owned(),
        detail: "已恢复原生 Windows 桌面环境".to_owned(),
    });

    Ok(UninstallReport {
        install_dir: install_dir.to_string_lossy().into_owned(),
        wsearch_restored,
        explorer_started,
        warnings,
    })
}

pub fn schedule_self_cleanup_if_inside(install_dir: &str) {
    let dir = PathBuf::from(install_dir);
    if !dir.exists() {
        return;
    }
    let script = format!(
        "ping 127.0.0.1 -n 3 >nul & rmdir /s /q \"{}\"",
        dir.display()
    );
    let _ = Command::new("cmd.exe")
        .args(["/C", &script])
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn();
}

pub fn reboot_now() -> Result<(), String> {
    run_hidden("shutdown.exe", &["/r", "/t", "0"])
        .map(|_| ())
        .map_err(|e| format!("无法触发重启：{e}"))
}

fn stop_winova_processes(install_dir: &Path) {
    let dock_exe = install_dir.join("winova.exe");
    if dock_exe.is_file() {
        let _ = run_hidden_path(&dock_exe, &["--restore-shell"]);
    }
    let _ = run_hidden("schtasks.exe", &["/End", "/TN", "Winova Index"]);
    for proc_name in [
        "winova.exe",
        "winova-fileman.exe",
        "winova-settings.exe",
        "winova-index.exe",
        "winova-drop.exe",
        "winova-bt.exe",
        "winova-ai.exe",
        "winova-content.exe",
        "winova-mcp.exe",
    ] {
        let _ = run_hidden("taskkill.exe", &["/F", "/IM", proc_name]);
    }
    std::thread::sleep(std::time::Duration::from_millis(350));
}

fn fallback_registry_restore() {
    if let Some(val) = read_reg_sz(HKEY_CURRENT_USER, WINLOGON_KEY, "Shell")
        && val.to_ascii_lowercase().contains("winova.exe")
    {
        let _ = write_reg_sz(HKEY_CURRENT_USER, WINLOGON_KEY, "Shell", "explorer.exe");
    }
    delete_reg_value(HKEY_CURRENT_USER, RUN_KEY, "Winova");
    delete_reg_value(HKEY_CURRENT_USER, RUN_KEY, "WinovaGuard");

    if let Some(val) = read_reg_sz(HKEY_LOCAL_MACHINE, IFEO_KEY, "Debugger")
        && val.to_ascii_lowercase().contains("winova-fileman.exe")
    {
        delete_reg_value(HKEY_LOCAL_MACHINE, IFEO_KEY, "Debugger");
    }
    for sub in [
        r"Software\Classes\Folder\shell\open\command",
        r"Software\Classes\Directory\shell\open\command",
    ] {
        if let Some(val) = read_reg_sz(HKEY_CURRENT_USER, sub, "")
            && val.to_ascii_lowercase().contains("winova-fileman.exe")
        {
            delete_reg_tree(HKEY_CURRENT_USER, sub);
        }
    }
    let _ = muelle_shell::file_assoc::restore_shellhost();
}

fn start_explorer() -> io::Result<()> {
    let windir = env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let explorer = PathBuf::from(windir).join("explorer.exe");
    Command::new(explorer)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()?;
    Ok(())
}

fn register_uninstall_entry(install_dir: &Path, version: &str, estimated_kb: u32) {
    let dir = install_dir.to_string_lossy();
    let icon = format!("{dir}\\winova.exe,0");
    let uninst = format!("\"{dir}\\winova-uninstall.exe\" --uninstall");
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "DisplayName", "Winova");
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "DisplayVersion", version);
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "Publisher", "Winova");
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "InstallLocation", &dir);
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "DisplayIcon", &icon);
    let _ = write_reg_sz(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "UninstallString", &uninst);
    let _ = write_reg_dword(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "NoModify", 1);
    let _ = write_reg_dword(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "NoRepair", 1);
    let _ = write_reg_dword(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, "EstimatedSize", estimated_kb);
}

fn start_menu_dir() -> PathBuf {
    let base = env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_owned());
    PathBuf::from(base)
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Winova")
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    let profile = env::var("USERPROFILE").ok()?;
    Some(PathBuf::from(profile).join("Desktop").join("恢复 Windows 外壳.lnk"))
}

fn create_shortcuts(install_dir: &Path, create_desktop: bool, warnings: &mut Vec<String>) {
    let sm_dir = start_menu_dir();
    let _ = fs::create_dir_all(&sm_dir);

    let windir = env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let shell32 = format!("{windir}\\System32\\shell32.dll");

    let items: Vec<(PathBuf, PathBuf, &str, Option<(&str, i32)>)> = vec![
        (
            sm_dir.join("Winova 设置.lnk"),
            install_dir.join("winova-settings.exe"),
            "",
            None,
        ),
        (
            sm_dir.join("恢复 Windows 外壳（急救）.lnk"),
            install_dir.join("restore-shell.cmd"),
            "",
            Some((&shell32, 38)),
        ),
        (
            sm_dir.join("卸载 Winova（自动还原系统）.lnk"),
            install_dir.join("winova-uninstall.exe"),
            "--uninstall",
            None,
        ),
    ];

    for (lnk, target, args, icon) in items {
        if let Err(e) = create_shortcut(&lnk, &target, args, install_dir, icon) {
            warnings.push(format!("创建快捷方式 {} 失败：{e}", lnk.display()));
        }
    }
    if create_desktop
        && let Some(desk) = desktop_shortcut_path()
        && let Err(e) = create_shortcut(
            &desk,
            &install_dir.join("restore-shell.cmd"),
            "",
            install_dir,
            Some((&shell32, 38)),
        )
    {
        warnings.push(format!("创建桌面急救快捷方式失败：{e}"));
    }
}

fn remove_shortcuts() {
    let _ = fs::remove_dir_all(start_menu_dir());
    if let Some(desk) = desktop_shortcut_path() {
        let _ = fs::remove_file(desk);
    }
}

fn cleanup_install_dir_files(install_dir: &Path, warnings: &mut Vec<String>) {
    let self_exe = env::current_exe().ok();
    let Ok(entries) = fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if let Some(ref me) = self_exe
            && same_path(&path, me)
        {
            continue;
        }
        let res = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = res {
            warnings.push(format!("待退出后清理 {} ({e})", path.display()));
        }
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target: &Path,
    args: &str,
    work_dir: &Path,
    icon: Option<(&str, i32)>,
) -> Result<(), String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<(), String> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| e.to_string())?;
            let w_target = to_wide(&target.to_string_lossy());
            link.SetPath(PCWSTR(w_target.as_ptr()))
                .map_err(|e| e.to_string())?;
            if !args.is_empty() {
                let w_args = to_wide(args);
                link.SetArguments(PCWSTR(w_args.as_ptr()))
                    .map_err(|e| e.to_string())?;
            }
            let w_work = to_wide(&work_dir.to_string_lossy());
            link.SetWorkingDirectory(PCWSTR(w_work.as_ptr()))
                .map_err(|e| e.to_string())?;
            if let Some((icon_path, idx)) = icon {
                let w_icon = to_wide(icon_path);
                let _ = link.SetIconLocation(PCWSTR(w_icon.as_ptr()), idx);
            }
            let persist: IPersistFile = link.cast().map_err(|e| e.to_string())?;
            let w_lnk = to_wide(&lnk_path.to_string_lossy());
            persist
                .Save(PCWSTR(w_lnk.as_ptr()), true)
                .map_err(|e| e.to_string())?;
            Ok(())
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        res
    }
}

fn run_hidden(program: &str, args: &[&str]) -> Result<String, String> {
    run_hidden_path(Path::new(program), args)
}

fn run_hidden_path(program: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("{} 启动失败：{e}", program.display()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let msg = if !stderr.trim().is_empty() {
            stderr.trim().to_owned()
        } else if !stdout.trim().is_empty() {
            stdout.trim().to_owned()
        } else {
            format!("退出码 {:?}", out.status.code())
        };
        Err(msg)
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_reg_sz(root: HKEY, key: &str, name: &str) -> Option<String> {
    unsafe {
        let w_key = to_wide(key);
        let mut handle = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(w_key.as_ptr()), None, KEY_QUERY_VALUE, &mut handle)
            != ERROR_SUCCESS
        {
            return None;
        }
        let w_name = to_wide(name);
        let v_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(w_name.as_ptr())
        };
        let mut size = 0u32;
        if RegQueryValueExW(handle, v_name, None, None, None, Some(&mut size)) != ERROR_SUCCESS
            || size < 2
        {
            let _ = RegCloseKey(handle);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let ok = RegQueryValueExW(
            handle,
            v_name,
            None,
            None,
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        ) == ERROR_SUCCESS;
        let _ = RegCloseKey(handle);
        if !ok {
            return None;
        }
        buf.truncate(size as usize);
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .take_while(|&u| u != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

fn write_reg_sz(root: HKEY, key: &str, name: &str, value: &str) -> Result<(), String> {
    unsafe {
        let w_key = to_wide(key);
        let mut handle = HKEY::default();
        let mut disp = REG_CREATE_KEY_DISPOSITION::default();
        let status = RegCreateKeyExW(
            root,
            PCWSTR(w_key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            Some(&mut disp),
        );
        if status != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({key}) => {status:?}"));
        }
        let w_name = to_wide(name);
        let v_name = if name.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(w_name.as_ptr())
        };
        let units = to_wide(value);
        let bytes = std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2);
        let status = RegSetValueExW(handle, v_name, None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(handle);
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("RegSetValueExW({name}) => {status:?}"))
        }
    }
}

fn write_reg_dword(root: HKEY, key: &str, name: &str, value: u32) -> Result<(), String> {
    unsafe {
        let w_key = to_wide(key);
        let mut handle = HKEY::default();
        let mut disp = REG_CREATE_KEY_DISPOSITION::default();
        let status = RegCreateKeyExW(
            root,
            PCWSTR(w_key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            Some(&mut disp),
        );
        if status != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({key}) => {status:?}"));
        }
        let w_name = to_wide(name);
        let bytes = value.to_le_bytes();
        let status = RegSetValueExW(handle, PCWSTR(w_name.as_ptr()), None, REG_DWORD, Some(&bytes));
        let _ = RegCloseKey(handle);
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("RegSetValueExW({name}) => {status:?}"))
        }
    }
}

fn delete_reg_value(root: HKEY, key: &str, name: &str) {
    unsafe {
        let w_key = to_wide(key);
        let mut handle = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(w_key.as_ptr()), None, KEY_SET_VALUE, &mut handle)
            != ERROR_SUCCESS
        {
            return;
        }
        let w_name = to_wide(name);
        let _ = RegDeleteValueW(handle, PCWSTR(w_name.as_ptr()));
        let _ = RegCloseKey(handle);
    }
}

fn delete_reg_tree(root: HKEY, key: &str) {
    unsafe {
        let w_key = to_wide(key);
        let status = RegDeleteTreeW(root, PCWSTR(w_key.as_ptr()));
        let _ = status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND;
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_sc_qc_start_type, sanitize_wsearch_start_type};

    #[test]
    fn parses_windows_search_start_types() {
        let delayed = "SERVICE_NAME: WSearch\n        START_TYPE         : 2   AUTO_START  (DELAYED)\n";
        assert_eq!(parse_sc_qc_start_type(delayed), "delayed-auto");

        let auto = "SERVICE_NAME: WSearch\n        START_TYPE         : 2   AUTO_START\n";
        assert_eq!(parse_sc_qc_start_type(auto), "auto");

        let demand = "SERVICE_NAME: WSearch\n        START_TYPE         : 3   DEMAND_START\n";
        assert_eq!(parse_sc_qc_start_type(demand), "demand");

        let disabled = "SERVICE_NAME: WSearch\n        START_TYPE         : 4   DISABLED\n";
        assert_eq!(parse_sc_qc_start_type(disabled), "disabled");
    }

    #[test]
    fn sanitizes_unknown_backup_values_to_delayed_auto() {
        assert_eq!(sanitize_wsearch_start_type("auto\r\n"), "auto");
        assert_eq!(sanitize_wsearch_start_type("disabled"), "disabled");
        assert_eq!(sanitize_wsearch_start_type("garbage"), "delayed-auto");
    }
}
