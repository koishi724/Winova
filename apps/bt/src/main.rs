//! Winova native zero-app Bluetooth phone interop sidecar (`winova-bt.exe`).
//!
//! Runs strictly on-demand under `winova.exe`'s Job Object (`0 MB / 0 processes`
//! when `config.bt_sync.enabled == false`). Bridges standard Windows Bluetooth
//! profiles (HFP `0x111F`, MAP `0x1132`/`0x1133`, PBAP `0x112F`, and iOS BLE
//! ANCS `7905F431`) to `\\.\pipe\WinovaIsland` and receives call Answer/Reject
//! control back over `\\.\pipe\WinovaBtControl`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ancs;
mod companion_slot;
mod discovery;
mod hfp;
mod map;
mod obex;
mod pbap;
mod rfcomm;

use std::env;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;
use winova_island_ipc::{BtControlCommand, BtControlServer, IslandEvent, send_event};

use crate::ancs::AncsController;
use crate::companion_slot::{CompanionGattSlot, NoopCompanionSlot};
use crate::hfp::HfpController;
use crate::pbap::ContactBook;

#[derive(Debug, Default)]
struct CliArgs {
    list_devices: bool,
    device_addr: Option<u64>,
    hfp: bool,
    map: bool,
    pbap: bool,
    ancs: bool,
    sms_auto_copy: bool,
}

fn parse_args(args: &[String]) -> Result<CliArgs> {
    let mut out = CliArgs::default();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--list-devices" => out.list_devices = true,
            "--device" => {
                let raw = args.get(i + 1).context("--device requires a Bluetooth address")?;
                let addr = discovery::parse_bt_address(raw)
                    .with_context(|| format!("invalid Bluetooth address: {raw}"))?;
                out.device_addr = Some(addr);
                i += 1;
            }
            "--hfp" => out.hfp = true,
            "--map" => out.map = true,
            "--pbap" => out.pbap = true,
            "--ancs" => out.ancs = true,
            "--sms-auto-copy" => out.sms_auto_copy = true,
            other => bail!("unknown argument: {other}"),
        }
        i += 1;
    }
    Ok(out)
}

fn main() -> Result<()> {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let cli = parse_args(&raw_args)?;

    // Initialize COM MTA for WinRT Bluetooth & GATT APIs across worker threads.
    // SAFETY: Balanced by `CoUninitialize` before exit when `S_OK` / `S_FALSE`.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let res = run_with_cli(cli);
    if com.is_ok() {
        // SAFETY: Matches `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
    res
}

struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    /// Acquires a per-session named mutex so two `winova-bt.exe` daemons can
    /// never fight over the same phone's HFP/MAP RFCOMM channel.
    fn try_acquire() -> Option<Self> {
        // SAFETY: Valid NUL-terminated UTF-16 mutex name.
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\WinovaBtSingleInstance")) }.ok()?;
        // SAFETY: Reading last error immediately after `CreateMutexW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return None;
        }
        Some(Self(handle))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        // SAFETY: Valid mutex handle owned by this guard.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn run_with_cli(cli: CliArgs) -> Result<()> {
    if cli.list_devices {
        let devices = discovery::list_paired_devices();
        println!("{}", serde_json::to_string(&devices)?);
        return Ok(());
    }

    let Some(bt_addr) = cli.device_addr.filter(|&a| a != 0) else {
        bail!("usage: winova-bt --list-devices | --device <MAC_HEX> [--hfp] [--map] [--pbap] [--ancs] [--sms-auto-copy]");
    };

    let Some(_instance_guard) = SingleInstanceGuard::try_acquire() else {
        hfp::bt_log("winova-bt: another daemon instance is already running, exiting cleanly");
        return Ok(());
    };

    let stop = Arc::new(AtomicBool::new(false));
    let contacts = Arc::new(RwLock::new(ContactBook::default()));
    let hfp_ctrl = HfpController::new();
    let ancs_ctrl = AncsController::new();
    // Reserved future BLE pure-text clipboard companion slot (0 CPU/connections today).
    let _companion: Box<dyn CompanionGattSlot> = Box::new(NoopCompanionSlot);

    // Reverse control pipe from Dynamic Island -> active HFP / ANCS session.
    let hfp_c = hfp_ctrl.clone();
    let ancs_c = ancs_ctrl.clone();
    let _ctrl_server = BtControlServer::start(move |cmd| {
        hfp::bt_log(&format!("ctrl: received {cmd:?}"));
        match cmd {
            BtControlCommand::AnswerCall => {
                if !hfp_c.answer() {
                    let _ = ancs_c.answer_call();
                }
            }
            BtControlCommand::RejectCall => {
                if !hfp_c.reject() {
                    let _ = ancs_c.reject_call();
                }
            }
            BtControlCommand::DismissNotification { uid } => {
                let _ = ancs_c.dismiss_notification(uid);
            }
        }
    })
    .context("failed to start WinovaBtControl pipe")?;

    let emit: Arc<dyn Fn(IslandEvent) + Send + Sync> = Arc::new(|ev| {
        let _ = send_event(&ev);
    });

    let mut handles = Vec::new();

    if cli.pbap {
        let stop_f = Arc::clone(&stop);
        let book = Arc::clone(&contacts);
        if let Ok(h) = thread::Builder::new()
            .name("winova-bt-pbap".into())
            .spawn(move || run_pbap_sync_loop(bt_addr, book, stop_f))
        {
            handles.push(h);
        }
    }

    if cli.hfp {
        let stop_f = Arc::clone(&stop);
        let book = Arc::clone(&contacts);
        let ctrl = hfp_ctrl.clone();
        let on_ev = Arc::clone(&emit);
        if let Ok(h) = thread::Builder::new()
            .name("winova-bt-hfp".into())
            .spawn(move || {
                run_reconnecting("hfp", &stop_f, || {
                    hfp::run_hfp_session(
                        bt_addr,
                        Arc::clone(&book),
                        ctrl.clone(),
                        Arc::clone(&stop_f),
                        Arc::clone(&on_ev),
                    )
                });
            })
        {
            handles.push(h);
        }
    }

    if cli.map {
        let stop_f = Arc::clone(&stop);
        let book = Arc::clone(&contacts);
        let on_ev = Arc::clone(&emit);
        let auto_copy = cli.sms_auto_copy;
        if let Ok(h) = thread::Builder::new()
            .name("winova-bt-map".into())
            .spawn(move || {
                run_reconnecting("map", &stop_f, || {
                    map::run_map_session(
                        bt_addr,
                        Arc::clone(&book),
                        auto_copy,
                        Arc::clone(&stop_f),
                        Arc::clone(&on_ev),
                    )
                });
            })
        {
            handles.push(h);
        }
    }

    if cli.ancs {
        let stop_f = Arc::clone(&stop);
        let ctrl = ancs_ctrl.clone();
        let on_ev = Arc::clone(&emit);
        let auto_copy = cli.sms_auto_copy;
        if let Ok(h) = thread::Builder::new()
            .name("winova-bt-ancs".into())
            .spawn(move || {
                run_reconnecting("ancs", &stop_f, || {
                    ancs::run_ancs_session(
                        bt_addr,
                        auto_copy,
                        ctrl.clone(),
                        Arc::clone(&stop_f),
                        Arc::clone(&on_ev),
                    )
                });
            })
        {
            handles.push(h);
        }
    }

    // Idle cleanly until terminated by `winova.exe`'s Job Object or workers exit.
    if handles.is_empty() {
        while !stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_secs(5));
        }
    } else {
        for h in handles {
            let _ = h.join();
        }
    }
    Ok(())
}

/// Loads the phonebook into memory once (retrying with backoff until first
/// success, then staying silent to avoid unnecessary Bluetooth traffic).
fn run_pbap_sync_loop(bt_addr: u64, contacts: Arc<RwLock<ContactBook>>, stop: Arc<AtomicBool>) {
    let mut backoff_secs = 2u64;
    while !stop.load(Ordering::Acquire) {
        match pbap::ContactBook::fetch_from_device(bt_addr) {
            Ok(book) if !book.is_empty() => {
                if let Ok(mut guard) = contacts.write() {
                    *guard = book;
                }
                return;
            }
            Ok(_) => return,
            Err(err) => {
                eprintln!("winova-bt[pbap]: {err:#}");
                sleep_interruptible(&stop, Duration::from_secs(backoff_secs));
                backoff_secs = (backoff_secs * 2).min(60);
            }
        }
    }
}

/// Runs a Bluetooth profile session in a clean exponential-backoff reconnect
/// loop (0% CPU while connected; gentle backoff when phone is out of range).
fn run_reconnecting(
    label: &str,
    stop: &AtomicBool,
    mut run_once: impl FnMut() -> Result<()>,
) {
    let mut backoff_secs = 2u64;
    while !stop.load(Ordering::Acquire) {
        let started = std::time::Instant::now();
        match run_once() {
            Ok(()) => {
                backoff_secs = 2;
            }
            Err(err) => {
                eprintln!("winova-bt[{label}]: {err:#}");
                if started.elapsed() > Duration::from_secs(20) {
                    backoff_secs = 2;
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }
        sleep_interruptible(stop, Duration::from_secs(backoff_secs));
        backoff_secs = (backoff_secs * 2).min(30);
    }
}

fn sleep_interruptible(stop: &AtomicBool, total: Duration) {
    let step = Duration::from_millis(250);
    let mut waited = Duration::ZERO;
    while waited < total && !stop.load(Ordering::Acquire) {
        let chunk = step.min(total - waited);
        thread::sleep(chunk);
        waited += chunk;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_device_and_profile_flags() {
        let args: Vec<String> = [
            "--device",
            "02:11:22:33:44:55",
            "--hfp",
            "--map",
            "--pbap",
            "--ancs",
            "--sms-auto-copy",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let cli = parse_args(&args).unwrap();
        assert_eq!(cli.device_addr, Some(0x0211_2233_4455));
        assert!(cli.hfp && cli.map && cli.pbap && cli.ancs && cli.sms_auto_copy);
    }
}
