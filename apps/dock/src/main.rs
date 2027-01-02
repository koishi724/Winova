//! Winova: a macOS-style dock for Windows 11.
//!
//! Usage:
//! - `muelle`                     starts the dock (does nothing if already running)
//! - `muelle --quit`              closes the running dock
//! - `muelle --restore`           restores the Windows taskbar
//! - `muelle --open <ruta>`       opens a path with its registered handler
//! - `muelle --install-shell`     points the login shell at Winova (P3)
//! - `muelle --restore-shell`     puts the original shell value back
//! - `muelle --autostart on|off`  enables or disables startup with Windows
//! - `muelle --guard <pid>`       internal watchdog process
//! - `muelle --usage-worker`      internal one-shot quota reader
//! - `muelle --shell-worker`      internal one-shot shell action

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent_hooks;
mod agent_watch;
mod app;
mod ask_dialog;
mod assets;
mod backdrop;
mod control_center;
mod control_layout;
mod desktop;
mod desktop_shell;
mod drop;
mod effects;
mod ext_runtime;
mod file_manager;
mod file_shelf;
mod flight;
mod glass;
mod gfx;
mod guard;
mod hotkeys;
mod hud;
mod icon_probe;
mod island;
mod launchpad;
mod layered;
mod media;
mod menu;
mod menu_prefs;
mod menu_settings;
mod menubar;
mod multi_window_view;
mod network_panel;
mod notification_banner;
mod notification_panel;
mod panel_clock;
mod perf;
mod qr_popup;
mod scene;
mod screen_time;
mod search_nl;
mod search_panel;
mod shell_work;
mod sidecars;
mod strings;
mod symbols;
mod thumbnails;
mod top_scrim;
mod trace;
mod trash;
mod type_scale;
mod usage;
mod wallpaper;
mod widgets;
mod window_frame;

use std::env;

use anyhow::{Context, Result, bail};
use muelle_shell::{autostart, boot_guard, file_assoc, notifications, shadow, shell_startup, taskbar};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetConsoleWindow},
            Threading::CreateMutexW,
            WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        UI::Shell::ShellExecuteW,
        UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW, SW_SHOWNORMAL},
    },
    core::{HSTRING, w},
};

/// `%LOCALAPPDATA%\Winova\crash.log`, one line per panic, appended. The hook
/// runs even with `panic = "abort"`, so the file exists by the time the shell
/// disappears — which is the only moment it matters.
fn install_crash_log() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;

        let Some(dir) = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from) else {
            return;
        };
        let dir = dir.join("Winova");
        let _ = std::fs::create_dir_all(&dir);
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
        {
            let _ = writeln!(file, "{stamp} {info}");
        }
    }));
}

fn main() -> Result<()> {
    // The shell is built with `panic = "abort"`, so a panic in any worker
    // takes the whole desktop with it and leaves nothing behind. Record the
    // message and the place first: a crash log is the difference between a
    // five-minute fix and an afternoon of guessing.
    install_crash_log();
    trace::line(format_args!("--- arranque, args={:?} ---", std::env::args().skip(1).collect::<Vec<_>>()));
    let args: Vec<String> = env::args().skip(1).collect();
    // A GUI-subsystem binary has no console of its own, so every `println!`
    // went nowhere — including the ones the recovery commands print. Borrow the
    // console that launched us when there is one.
    if !args.is_empty() {
        // SAFETY: no handles are involved; a process without a parent console
        // simply fails the call.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] => run_dock(),
        ["--quit"] => {
            app::request_quit();
            Ok(())
        }
        ["--restore"] => {
            app::request_quit();
            taskbar::give_back();
            Ok(())
        }
        ["--island-hook", rest @ ..] => {
            let Some(event) = winova_island_ipc::parse_cli_hook_args(rest) else {
                bail!("usage: winova --island-hook <tool> <running|waiting|done|clear> [title] [subtitle]");
            };
            let _ = winova_island_ipc::send_event(&event);
            Ok(())
        }
        ["--hook-status"] => {
            let list = agent_hooks::statuses();
            println!("{}", serde_json::to_string(&list)?);
            Ok(())
        }
        ["--hook-install", tool] => {
            let exe = env::current_exe().context("no se pudo localizar winova.exe")?;
            agent_hooks::install_for(tool, &exe)?;
            println!("{}", serde_json::to_string(&agent_hooks::statuses())?);
            Ok(())
        }
        ["--hook-uninstall", tool] => {
            agent_hooks::uninstall_for(tool)?;
            println!("{}", serde_json::to_string(&agent_hooks::statuses())?);
            Ok(())
        }
        // The `start` replacement: resolves the association from the registry
        // and starts the handler without going through Explorer.
        ["--open", path] => {
            // A package handler is activated through COM, and this branch owns
            // the thread, so the apartment is taken here and given back below.
            // SAFETY: first COM call on this thread.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let pid = muelle_shell::open::open(std::path::Path::new(path));
            if com.is_ok() {
                // SAFETY: matches the initialization above.
                unsafe { CoUninitialize() };
            }
            println!("abierto: {path} (pid {})", pid?);
            Ok(())
        }
        // Starts a package by AUMID: the activation that still works with no
        // Explorer, used by search results and the launcher.
        ["--activate", aumid] | ["--activate", aumid, ""] => {
            // SAFETY: first COM call on this thread.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let pid = muelle_shell::open::activate_app(aumid, "");
            if com.is_ok() {
                // SAFETY: matches the initialization above.
                unsafe { CoUninitialize() };
            }
            println!("activado: {aumid} (pid {})", pid?);
            Ok(())
        }
        ["--activate", aumid, arguments] => {
            // SAFETY: first COM call on this thread.
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let pid = muelle_shell::open::activate_app(aumid, arguments);
            if com.is_ok() {
                // SAFETY: matches the initialization above.
                unsafe { CoUninitialize() };
            }
            println!("activado: {aumid} (pid {})", pid?);
            Ok(())
        }
        // P3: make Winova the login shell. The watchdog puts `explorer.exe`
        // back if this process ever dies or stops answering.
        ["--install-shell"] => {
            let exe = env::current_exe().context("no se pudo localizar winova.exe")?;
            let exe = exe.to_string_lossy();
            let report = shell_startup::install(&shell_startup::quote(&exe))?;
            // Three entries, three different failures covered:
            // `Shell` starts the dock instead of Explorer, `Run` starts it even
            // if the shell value gets dropped, and `--guard-shell` restores
            // Explorer when neither produced a window.
            autostart::set(Some(&exe))?;
            autostart::set_shell_guard(Some(&exe))?;
            println!(
                "shell: máquina={:?} usuario={:?} copia={} guardián={}",
                report.machine,
                report.user,
                report.backup.display(),
                autostart::shell_guard_enabled()
            );
            Ok(())
        }
        ["--restore-shell"] => {
            let restored = shell_startup::restore()?;
            if restored {
                autostart::set_shell_guard(None)?;
            }
            // The folder association belongs to the same hand-over: one command
            // must be able to put the machine back the way it was.
            let assoc = file_assoc::restore().unwrap_or(false);
            let ifeo = file_assoc::restore_ifeo().unwrap_or(false);
            let shellhost = file_assoc::restore_shellhost().unwrap_or(false);
            println!(
                "shell restaurado: {restored} (asociación: {assoc}, ifeo: {ifeo}, shellhost: {shellhost})"
            );
            Ok(())
        }
        ["--install-assoc"] => {
            let exe = file_manager::exe().context("winova-fileman.exe no está junto a winova.exe")?;
            let exe = exe.to_string_lossy().to_string();
            let original = file_assoc::install(&exe)?;
            println!(
                "asociación: {} (antes: {:?} / {:?})",
                file_assoc::command_for(&exe),
                original.folder,
                original.directory
            );
            Ok(())
        }
        ["--restore-assoc"] => {
            println!("asociación restaurada: {}", file_assoc::restore()?);
            Ok(())
        }
        // Optional, and only meaningful once Explorer should stop appearing:
        // while this is armed nothing on the machine can start `explorer.exe`,
        // including "show in folder" and the system's own repair paths.
        ["--install-ifeo"] => {
            let exe = env::current_exe().context("no se pudo localizar winova.exe")?;
            let fileman = file_manager::exe().context("winova-fileman.exe no está junto a winova.exe")?;
            let fileman = fileman.to_string_lossy().to_string();
            // The watcher goes into the `Run` key *before* the hook is armed.
            // With `explorer.exe` hooked there is no repair path that starts a
            // desktop: a dock that dies takes the screen with it and nothing
            // else knows it is missing.
            if !autostart::shell_guard_enabled() {
                autostart::set_shell_guard(Some(&exe.to_string_lossy()))?;
                println!("guardián: registrado en Run");
            }
            match file_assoc::install_ifeo(&fileman) {
                Ok(original) => {
                    report(&format!(
                        "Gancho de Explorer armado.

Ahora: {}
Antes: {:?}

Para deshacerlo: winova.exe --restore-ifeo",
                        file_assoc::ifeo_command_for(&fileman),
                        original.debugger
                    ));
                    Ok(())
                }
                Err(file_assoc::Error::Denied { .. }) => {
                    // A raw "access denied" leaves the user with a half-armed
                    // machine and no idea what to do. Ask for elevation once.
                    if elevate("--install-ifeo") {
                        println!("ifeo: se pidió elevación para armarlo");
                        Ok(())
                    } else {
                        report("Hacen falta permisos de administrador para armar el gancho de Explorer.");
                        bail!("hacen falta permisos de administrador para armar el gancho")
                    }
                }
                Err(error) => Err(error.into()),
            }
        }
        ["--restore-ifeo"] => match file_assoc::restore_ifeo() {
            Ok(restored) => {
                report(&format!(
                    "Gancho de Explorer retirado: {restored}.

Explorer vuelve a arrancar con normalidad."
                ));
                Ok(())
            }
            Err(file_assoc::Error::Denied { .. }) => {
                // Undoing the hook must work from a machine that cannot start
                // Explorer, so it asks for elevation instead of failing.
                if elevate("--restore-ifeo") {
                    println!("ifeo: se pidió elevación para retirarlo");
                    Ok(())
                } else {
                    report("Hacen falta permisos de administrador para retirar el gancho de Explorer.");
                    bail!("hacen falta permisos de administrador para retirar el gancho")
                }
            }
            Err(error) => Err(error.into()),
        },
        ["--ifeo-status"] => {
            let exe = file_manager::exe().context("winova-fileman.exe no está junto a winova.exe")?;
            println!(
                "debugger={:?}\nnuestro={}",
                file_assoc::ifeo_current(),
                file_assoc::ifeo_is_ours(&exe.to_string_lossy())
            );
            Ok(())
        }
        ["--shadow", "on"] => {
            shadow::set(true).map_err(anyhow::Error::msg)?;
            println!("sombra: activada (registro: {})", shadow::log_path().display());
            Ok(())
        }
        ["--shadow", "off"] => {
            shadow::set(false).map_err(anyhow::Error::msg)?;
            println!("sombra: desactivada");
            Ok(())
        }
        ["--shadow", "status"] => {
            let log = shadow::log_path();
            let lines = std::fs::read_to_string(&log)
                .map(|text| text.lines().filter(|line| !line.is_empty()).count())
                .unwrap_or(0);
            println!("sombra={} registro={} líneas={lines}", shadow::enabled(), log.display());
            Ok(())
        }
        ["--assoc-status"] => {
            let exe = file_manager::exe().context("winova-fileman.exe no está junto a winova.exe")?;
            let original = file_assoc::current();
            println!(
                "folder={:?}\ndirectory={:?}\nnuestro={}",
                original.folder,
                original.directory,
                file_assoc::is_ours(&exe.to_string_lossy())
            );
            Ok(())
        }
        ["--shell-status"] => {
            let exe = env::current_exe().context("no se pudo localizar winova.exe")?;
            let ours = shell_startup::is_ours(&shell_startup::quote(&exe.to_string_lossy()));
            let original = shell_startup::original();
            println!(
                "shell: nuestro={ours} guardián={} copia={} (existe={}) arranques_fallidos={} sombra={} original=máquina:{:?} usuario:{:?}",
                autostart::shell_guard_enabled(),
                shell_startup::backup_path().display(),
                shell_startup::backup_path().exists(),
                boot_guard::load().attempts,
                shadow::enabled(),
                original.machine,
                original.user
            );
            Ok(())
        }
        ["--autostart", "on"] => {
            let exe = env::current_exe().context("no se pudo localizar muelle.exe")?;
            Ok(autostart::set(Some(&exe.to_string_lossy()))?)
        }
        ["--autostart", "off"] => Ok(autostart::set(None)?),
        [guard::FLAG, pid] => guard::run(pid.parse().context("pid no válido")?),
        [guard::SHELL_FLAG] => guard::run_shell_guard(),
        // P4 diagnostics: what the listener sees, without opening a window.
        ["--notify-probe"] => {
            println!("acceso: {:?}", notifications::access());
            let rows = notifications::list();
            println!("total: {}", rows.len());
            for row in rows {
                println!("  [{}] {} | {} | {}", row.id, row.app, row.title, row.body);
            }
            Ok(())
        }
        ["--notify-request"] => {
            println!("acceso: {:?}", notifications::request_access());
            Ok(())
        }
        ["--notify-clear"] => {
            for row in notifications::list() {
                notifications::remove(row.id);
            }
            println!("restantes: {}", notifications::list().len());
            Ok(())
        }
        ["--icon-probe", count] => icon_probe::run(count.parse().context("cuenta no válida")?),
        // Development aid: print the rows the shell hands back for the desktop
        // background menu, so the groups can be keyed on real ids and verbs.
        ["--menu-dump"] => {
            let _com = win_context_menu::init_com().context("COM")?;
            let rows = desktop_shell::dump_rows().context("menú del escritorio")?;
            for row in rows {
                println!("{row}");
            }
            Ok(())
        }
        ["--desktop-preview", seconds] => {
            run_desktop_preview(seconds.parse().context("segundos no válidos")?)
        }
        ["--usage-worker"] => usage::worker_main(),
        [shell_work::FLAG] => shell_work::worker_main(),
        // Extension CLI (`docs/extensions.md` §10–11)
        ["--ext-install", path] => {
            let ext = winova_ext::registry::install_from_path(
                std::path::Path::new(path),
                env!("CARGO_PKG_VERSION"),
            )?;
            println!("已安装本地扩展：{} v{} ({})", ext.manifest.name, ext.manifest.version, ext.manifest.id);
            println!(
                "  声明权限：{}",
                if ext.manifest.permissions.is_empty() {
                    "(无)".to_owned()
                } else {
                    ext.manifest.permissions.join(", ")
                }
            );
            println!("  提示：此扩展来自本地路径，未经扫描审核；扩展运行于独立进程，崩溃不会影响桌面。");
            let enabled = muelle_config::load(&muelle_config::default_path())
                .ok()
                .flatten()
                .is_some_and(|c| c.extensions_enabled);
            if !enabled {
                println!("  当前扩展系统处于默认关闭状态，运行 `winova.exe --ext-enable` 即可启用。");
            } else {
                muelle_shell::dock_link::notify_config_changed();
            }
            Ok(())
        }
        ["--ext-remove", id] => {
            let removed = winova_ext::registry::remove(id, false)?;
            println!("移除扩展 {id}: {removed}");
            if removed {
                muelle_shell::dock_link::notify_config_changed();
            }
            Ok(())
        }
        ["--ext-list"] => {
            let enabled = muelle_config::load(&muelle_config::default_path())
                .ok()
                .flatten()
                .is_some_and(|c| c.extensions_enabled);
            println!("扩展系统状态：{}", if enabled { "已启用" } else { "已关闭（运行 winova.exe --ext-enable 开启）" });
            let list = winova_ext::registry::list(env!("CARGO_PKG_VERSION"));
            if list.is_empty() {
                println!("未安装任何扩展。");
            } else {
                for ext in list {
                    let surfs = ext
                        .manifest
                        .surfaces
                        .iter()
                        .map(|s| format!("{}:{:?}", s.id, s.kind))
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!(
                        "  {} v{}  [{}]  surfaces=[{}]  perms=[{}]",
                        ext.manifest.id,
                        ext.manifest.version,
                        ext.manifest.name,
                        surfs,
                        ext.manifest.permissions.join(",")
                    );
                }
            }
            Ok(())
        }
        ["--ext-scan", dir] => {
            let report = winova_ext::scanner::scan_directory(
                std::path::Path::new(dir),
                env!("CARGO_PKG_VERSION"),
            )?;
            print!("{}", report.format_text());
            if !report.passed() {
                bail!("静态扫描未通过");
            }
            Ok(())
        }
        ["--ext-log", id] => {
            match winova_ext::registry::read_log(id) {
                Some(text) => print!("{text}"),
                None => println!("暂无扩展 {id} 的运行日志。"),
            }
            Ok(())
        }
        ["--ext-dev", dir] => {
            winova_ext::host::run_dev_harness(std::path::Path::new(dir), env!("CARGO_PKG_VERSION"), 0)
        }
        ["--ext-dev", dir, secs] => {
            let seconds: u64 = secs.parse().context("秒数无效")?;
            winova_ext::host::run_dev_harness(std::path::Path::new(dir), env!("CARGO_PKG_VERSION"), seconds)
        }
        ["--ext-enable"] | ["--ext-disable"] => {
            let enable = args[0] == "--ext-enable";
            let path = muelle_config::default_path();
            let mut cfg = muelle_config::load(&path).ok().flatten().unwrap_or_default();
            cfg.extensions_enabled = enable;
            muelle_config::save(&path, &cfg)?;
            muelle_shell::dock_link::notify_config_changed();
            println!("扩展系统已{}", if enable { "启用" } else { "关闭" });
            Ok(())
        }
        ["--ext-keygen", out_dir] => {
            let dir = std::path::Path::new(out_dir);
            std::fs::create_dir_all(dir)?;
            let (priv_b64, pub_b64) = winova_ext::trust::generate_keypair_b64()?;
            let priv_path = dir.join("winova-ext-signing.key");
            let pub_path = dir.join("winova-ext-signing.pub");
            std::fs::write(&priv_path, format!("{priv_b64}\n"))?;
            std::fs::write(&pub_path, format!("{pub_b64}\n"))?;
            println!("已生成 Ed25519 扩展认证密钥对：");
            println!("  私钥（仅维护者本地保管，切勿上传仓库）: {}", priv_path.display());
            println!("  公钥（内嵌于 Winova 验签）: {}", pub_path.display());
            println!("  公钥 Base64: {pub_b64}");
            Ok(())
        }
        ["--ext-sign", target, key_file] => {
            let target_path = std::path::Path::new(target);
            let priv_b64 = std::fs::read_to_string(key_file)
                .with_context(|| format!("读取私钥失败：{key_file}"))?;
            let ext = winova_ext::registry::load_from_dir(target_path, env!("CARGO_PKG_VERSION"))?;
            let sha256 = winova_ext::trust::compute_package_sha256(target_path)?;
            let sig = winova_ext::trust::sign_certified(
                &priv_b64,
                &ext.manifest.id,
                &ext.manifest.version,
                &sha256,
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "id": ext.manifest.id,
                    "version": ext.manifest.version,
                    "abi": ext.manifest.abi,
                    "min_shell": ext.manifest.min_shell,
                    "sha256": sha256,
                    "permissions": ext.manifest.permissions,
                    "trust": {
                        "certified": {
                            "signature": sig,
                            "signed_at": chrono::Local::now().format("%Y-%m-%d").to_string(),
                        }
                    }
                }))?
            );
            Ok(())
        }
        ["--ext-verify", target, sig_b64, pub_file] => {
            let target_path = std::path::Path::new(target);
            let pub_b64 = std::fs::read_to_string(pub_file)
                .with_context(|| format!("读取公钥失败：{pub_file}"))?;
            let ext = winova_ext::registry::load_from_dir(target_path, env!("CARGO_PKG_VERSION"))?;
            let sha256 = winova_ext::trust::compute_package_sha256(target_path)?;
            let ok = winova_ext::trust::verify_certified(
                &pub_b64,
                &ext.manifest.id,
                &ext.manifest.version,
                &sha256,
                sig_b64,
            );
            println!(
                "验签结果 [{} v{} sha256={}]: {}",
                ext.manifest.id,
                ext.manifest.version,
                &sha256[..12],
                if ok { "通过（已认证）" } else { "失败（签名无效或版本/内容已变更）" }
            );
            if !ok {
                bail!("Ed25519 验签失败");
            }
            Ok(())
        }
        _ => bail!(
            "uso: muelle [--quit | --restore | --open <ruta> | --install-shell | --restore-shell | --ext-install <path> | --ext-list | --ext-scan <dir> | --ext-dev <dir> | --ext-enable | --ext-disable]"
        ),
    }
}

/// Re-runs this binary with `arguments`, asking Windows for elevation.
///
/// The hook lives in `HKLM`, so the shell that cannot write it must raise the
/// prompt rather than leaving a half-armed machine behind. `true` means the
/// elevated copy was started; it reports its own result in its own console.
fn elevate(arguments: &str) -> bool {
    let Ok(exe) = env::current_exe() else {
        return false;
    };
    let exe = HSTRING::from(exe.to_string_lossy().as_ref());
    let arguments = HSTRING::from(arguments);
    // SAFETY: both strings outlive the call; the shell owns the new process.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            &exe,
            &arguments,
            None,
            SW_SHOWNORMAL,
        )
    };
    // The documented contract: a return value above 32 is a handle, anything
    // else is an error code.
    result.0 as usize > 32
}

/// Tells the user what happened, in the way they can actually see it.
///
/// The elevated copy that arms the hook is started with `ShellExecuteW`, so it
/// has no console attached and its `println!` goes nowhere. A message box is
/// crude, but "nothing appeared to happen" is worse when the change is one that
/// changes how every program opens folders.
fn report(body: &str) {
    println!("{body}");
    // SAFETY: read-only query for this process's console window.
    if unsafe { GetConsoleWindow() } != HWND::default() {
        return;
    }
    let body = HSTRING::from(body);
    let title = HSTRING::from("Winova");
    // SAFETY: both strings outlive the call; the box blocks until dismissed,
    // which is what a one-shot setup step wants.
    unsafe {
        MessageBoxW(
            None,
            &body,
            &title,
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

fn run_dock() -> Result<()> {
    // SAFETY: The static name is valid; the handle is released when the process exits.
    let _single = unsafe { CreateMutexW(None, false, w!("Local\\Winova.Dock"))? };
    // SAFETY: Reads the thread's last error immediately after the call.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        eprintln!("muelle: ya hay un dock en marcha");
        return Ok(());
    }

    // Only the instance that owns the mutex counts as a start attempt: a second
    // launch that bails out immediately must not look like a crashed boot.
    boot_guard::note_start();
    // The attempt is only a failure if this process dies before the window is
    // up; twenty seconds of uptime is the line.
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(20));
        boot_guard::note_healthy();
    });

    // Both watchers go up before anything that can fail. As the login shell
    // there is no Explorer to fall back on, and the shell watchdog is the only
    // thing that can hand the desktop back; spawning it after the compositor
    // setup left a window in which a failure here was a black screen with
    // nothing left to recover with. Neither call needs the UI thread, and the
    // shell watchdog is single-instance, so arriving early is harmless.
    // Start the watchdog first so it can restore the taskbar if anything fails later.
    guard::spawn()?;
    // The immersive shell runtime is NOT started here: with no `Progman` around
    // it creates one of its own, and a desktop owned by it has no `WorkerW` for
    // the wallpaper host. It goes up from the frame loop, after our desktop
    // host exists.
    // A second, independent watcher that outlives this process. It is what
    // restarts a crashed dock, and it has to be spawned by something other than
    // the dock it is watching.
    guard::spawn_shell_guard()?;
    // SAFETY: Sets DPI awareness and initializes the dispatcher before creating windows.
    let _queue = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        // The compositor requires a dispatcher queue on its thread; this also
        // initializes COM, which icon extraction requires.
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };

    // Moves an older `Run` autostart to the faster logon task, off the UI thread.
    std::thread::spawn(autostart::migrate_legacy);
    // Self-heal per-user `IShellWindows` COM registration for `winova_shellhost.dll`
    // (handles multi-account UAC installs where the installer ran under another user's HKCU).
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let dll = dir.join("winova_shellhost.dll");
        match file_assoc::ensure_shellhost(&dll) {
            Ok(true) => trace::line(format_args!(
                "shellhost: registered {}",
                dll.display()
            )),
            Ok(false) => {}
            Err(error) => trace::line(format_args!("shellhost: register skipped: {error}")),
        }
    }
    let result = app::run();
    crate::ext_runtime::stop_all();
    sidecars::stop_all();
    // Never leave the native desktop icon list hidden behind our layer.
    muelle_shell::explorer_icons::show();
    // With the desktop host gone, the immersive runtime grabs the freed
    // `Progman` class within a second, and Explorer could then never build its
    // own desktop. Drop it before the watcher starts Explorer.
    muelle_shell::shellapp::release_desktop();
    taskbar::give_back_on_exit();
    if result.is_ok() && app::was_intentional_quit() {
        // An explicit quit (--quit / menu Quit / WM_ENDSESSION) clears the
        // crash-recovery clipboard snapshot and writes the quit marker so the
        // watcher stays down. External kills (`WM_CLOSE` from Task Manager)
        // skip this so `--guard-shell` restarts Winova cleanly.
        muelle_shell::clipboard::discard_recovery();
        boot_guard::note_quit();
    }
    result
}

/// Development aid: shows the desktop icon layer above Explorer's desktop for
/// a few seconds so it can be screenshotted without stopping Explorer.
fn run_desktop_preview(seconds: u32) -> Result<()> {
    // SAFETY: Same initialization order as the dock: DPI, dispatcher/COM, OLE.
    // The dispatcher controller must stay alive for the whole preview: the
    // composition APIs require it on the calling thread.
    let _queue = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })?
    };
    // SAFETY: OLE on the UI thread, balanced by process exit.
    unsafe {
        windows::Win32::System::Ole::OleInitialize(None)?;
    }
    let gfx = gfx::Gfx::new()?;
    desktop::preview(&gfx, seconds.saturating_mul(1)).context("vista previa del escritorio")
}
