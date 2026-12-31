//! Winova Setup: single-file self-extracting installer & uninstaller.
//!
//! Modes:
//! - (default)              install wizard
//! - `--uninstall`          uninstall & full system restore wizard
//! - `--preview`            non-destructive UI preview (install screen)
//! - `--preview-uninstall`  non-destructive UI preview (uninstall screen)
//! - `--preview-progress`   non-destructive UI preview (progress screen)
//! - `--preview-done`       non-destructive UI preview (complete screen)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod engine;

use std::{env, sync::Mutex};

use engine::{InstallOptions, InstallReport, ProgressEvent, UninstallReport};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindowBuilder};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct BootstrapState {
    mode: String,
    preview: bool,
    version: String,
    default_dir: String,
    elevated: bool,
    payload_files: usize,
    payload_mb: f64,
    wsearch_current: String,
}

struct LaunchMode {
    mode: String,
    preview: bool,
    self_cleanup_dir: Mutex<Option<String>>,
}

fn parse_launch_mode() -> (String, bool) {
    let args: Vec<String> = env::args().skip(1).collect();
    for arg in &args {
        match arg.as_str() {
            "--uninstall" => return ("uninstall".to_owned(), false),
            "--preview" => return ("install".to_owned(), true),
            "--preview-uninstall" => return ("uninstall".to_owned(), true),
            "--preview-progress" => return ("progress".to_owned(), true),
            "--preview-done" => return ("done".to_owned(), true),
            _ => {}
        }
    }
    ("install".to_owned(), false)
}

#[tauri::command]
fn get_bootstrap(state: State<'_, LaunchMode>) -> BootstrapState {
    let bytes = engine::payload_total_uncompressed_bytes();
    BootstrapState {
        mode: state.mode.clone(),
        preview: state.preview,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        default_dir: engine::default_install_dir(),
        elevated: engine::is_elevated(),
        payload_files: engine::payload_file_count(),
        payload_mb: (bytes as f64) / (1024.0 * 1024.0),
        wsearch_current: engine::query_wsearch_start_type().to_owned(),
    }
}

#[tauri::command]
fn browse_install_dir(current: String) -> Option<String> {
    engine::pick_folder(&current)
}

#[tauri::command]
async fn start_install(
    app: AppHandle,
    state: State<'_, LaunchMode>,
    options: InstallOptions,
) -> Result<InstallReport, String> {
    if state.preview {
        return Err("当前处于预览模式，不执行真实写入".to_owned());
    }
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        engine::run_install(&options, |ev: ProgressEvent| {
            let _ = handle.emit("setup-progress", ev);
        })
    })
    .await
    .map_err(|e| format!("安装线程异常：{e}"))?
}

#[tauri::command]
async fn start_uninstall(
    app: AppHandle,
    state: State<'_, LaunchMode>,
    install_dir: String,
) -> Result<UninstallReport, String> {
    if state.preview {
        return Err("当前处于预览模式，不执行真实卸载".to_owned());
    }
    let handle = app.clone();
    let dir_for_cleanup = install_dir.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        engine::run_uninstall(&install_dir, |ev: ProgressEvent| {
            let _ = handle.emit("setup-progress", ev);
        })
    })
    .await
    .map_err(|e| format!("卸载线程异常：{e}"))??;
    if let Ok(mut slot) = state.self_cleanup_dir.lock() {
        *slot = Some(dir_for_cleanup);
    }
    Ok(report)
}

#[tauri::command]
fn reboot_computer(state: State<'_, LaunchMode>) -> Result<(), String> {
    if state.preview {
        return Ok(());
    }
    engine::reboot_now()
}

#[tauri::command]
fn finish_and_exit(app: AppHandle, state: State<'_, LaunchMode>) {
    if let Ok(slot) = state.self_cleanup_dir.lock()
        && let Some(ref dir) = *slot
    {
        engine::schedule_self_cleanup_if_inside(dir);
    }
    app.exit(0);
}

fn main() {
    let (mode, preview) = parse_launch_mode();
    let launch = LaunchMode {
        mode,
        preview,
        self_cleanup_dir: Mutex::new(None),
    };

    let app = tauri::Builder::default()
        .manage(launch)
        .invoke_handler(tauri::generate_handler![
            get_bootstrap,
            browse_install_dir,
            start_install,
            start_uninstall,
            reboot_computer,
            finish_and_exit,
        ])
        .setup(|app| {
            if let Some(config) = app.config().app.windows.first().cloned() {
                let win = WebviewWindowBuilder::from_config(app, &config)?.build()?;
                let _ = win.show();
                let _ = win.set_focus();
            }
            Ok(())
        })
        .build(tauri::generate_context!());

    match app {
        Ok(app) => app.run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event
                && let Some(state) = app_handle.try_state::<LaunchMode>()
                && let Ok(slot) = state.self_cleanup_dir.lock()
                && let Some(ref dir) = *slot
            {
                engine::schedule_self_cleanup_if_inside(dir);
            }
        }),
        Err(error) => eprintln!("winova-installer: {error}"),
    }
}
